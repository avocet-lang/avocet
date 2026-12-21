# RFC-0019 — 구조적 값 비교

- **상태:** Draft
- **작성일:** 2026-12-21
- **관련 구성 요소:** HIR 타입 검사, Value Layout, MIR, Cranelift, MLIR/LLVM, WASM
- **관련 작업:** LANG-6, [RFC-0008](0008-generic-map-value-storage.md), [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md)

## 요약

복합 타입의 `==`와 `!=`를 backend별 helper에 흩어 두지 않고 concrete type에서 공통 `ValueEqPlan`으로 구체화하는 설계를 제안한다. 비교는 타입 의미에 맞게 값과 활성 구조를 관찰하며 heap 주소만으로 구조적 동등성을 판정하지 않는다. 수치 타입 scalar 비교의 기준 의미론은 RFC-0022가 정하고, 본 RFC는 그 계약을 복합 값에 재귀 적용하는 방법과 향후 비교 속성 표현을 정한다.

## 동기

현재 HIR는 scalar 및 일부 Optional/Result/List 비교를 허용하고 Cranelift helper는 일부 구조 타입을 직접 처리한다. 레코드, tuple, enum, Map의 지원 범위와 모든 backend에 공통인 equality 계약은 명세에 표로 고정되어 있지 않다. 이를 backend별로 확장하면 비교 가능한 타입이나 NaN, 중첩 값, 소유권 처리 결과가 달라질 수 있다.

## 제안 설계

### 공통 비교 계획

타입 검사와 단형화 뒤 각 비교를 다음 개념적 plan으로 구체화한다.

| Plan | 비교 동작 |
| --- | --- |
| `ScalarEq` | 타입 고유의 primitive 비교. 수치 scalar는 RFC-0022를 따른다. |
| `SequenceEq` | 길이를 비교한 뒤 순서대로 원소를 비교하고 첫 불일치에서 종료 |
| `RecordEq` / `TupleEq` | 선언된 필드 순서대로 각 field plan 적용 |
| `VariantEq` | tag가 다르면 false, 같으면 활성 payload만 비교 |
| `MapEq` | 크기 비교 후 한 쪽의 각 key와 대응 value 비교; 순회 순서는 결과에 영향 없음 |
| `IdentityEq` | 해당 타입의 공개 계약이 명시한 identity 비교 |
| `Unsupported` | 명확한 compile-time 진단 |

`!=`는 같은 타입 비교 결과 `==`의 논리 부정이다. 복합 plan은 필드의 소유권을 복제하거나 이동하지 않는다. List와 Map은 순회/lookup helper를 통해 비교한다. 동일 객체, 같은 메모리 주소 또는 COW 공유 저장소라는 사실만으로 구조 비교를 생략해서는 안 된다. 그런 단축은 해당 타입의 의미론적 동등성이 증명된 경우에만 허용한다. 깊은 중첩에서 native call stack이 값 깊이에 비례하지 않도록 생성 helper 또는 명시적 traversal 전략을 사용한다.

### Scalar 계약 및 재귀 적용

수치 타입의 `==`, `!=`, `<`, `<=`, `>`, `>=`는 [RFC-0022의 비교 계약](0022-unified-numeric-operations-and-arithmetic-semantics.md#부동소수점-연산과-특수값)을 기준으로 한다. 특히 IEEE 동등성에서 NaN은 자신을 포함한 모든 값과 같지 않고, 양의 0과 음의 0은 같다. NaN의 payload와 부호는 backend 공통 비교 계약에 포함하지 않는다.

각 structural plan은 활성 구성 요소마다 그 구성 요소 타입의 비교 plan을 재귀 적용한다. 따라서 Optional, Result, List, 향후 지원될 tuple, record, enum 및 Map 안에 부동소수점 NaN이 있으면 해당 경로의 동등 비교는 false다. 같은 저장소를 공유하는 두 구조 값도 예외가 아니며, `!=`는 true다. 반대로 `+0.0`과 `-0.0`을 대응 위치에 둔 구조 값은 그 위치의 비교에서 같게 취급된다. tag, 길이 또는 다른 필드가 다르면 일반 구조 규칙에 따라 false다.

### 타입별 비교 속성

향후 형식 검증과 최적화를 위해 각 concrete type의 비교 plan은 동등 관계 및 순서 관계의 속성을 명시적으로 보유할 수 있어야 한다. 개념적으로는 다음 정보를 담으며, 분석되지 않았거나 증명되지 않은 속성은 `Unknown`이다.

| 속성 | 예시 값 |
| --- | --- |
| 동등 비교 반사성 | `Always`, `ExceptNaN`, `Never`, `Unknown` |
| 대칭성 | `Proven`, `Unknown` |
| 추이성 | `Proven`, `Unknown` |
| 순서 관계 | `Total`, `Partial`, `UnorderedForSomeValues`, `None`, `Unknown` |

정수 및 bool의 equality는 반사적·대칭적·추이적이다. IEEE float equality는 대칭적이고 추이적이지만 NaN 값에 대해서 반사적이지 않다. float 순서는 NaN과 비교할 때 unordered이며 전체 순서가 아니다. 구조 비교의 속성은 각 활성 field/element 비교의 속성으로부터 안전하게 합성해야 한다. 예를 들어 float를 포함할 수 있는 구조 타입은 일반적으로 반사성을 보장하지 않는다. `IdentityEq`의 속성은 그 별도 identity 계약에서 가져온다.

최적화는 필요한 속성을 해당 타입과 값 범위에 대해 증명했을 때만 허용한다. 특히 reflexivity를 증명하지 않은 타입에서 `x == x`를 true로 접거나 alias/address equality로 비교를 생략해서는 안 된다. 이 메타데이터는 설계 확장점이며 형식 검증기의 전체 구현을 요구하지 않는다.

### 타입 검사와 backend 일관성

지원 여부는 concrete type에 대한 plan 생성 시 결정한다. generic body에서 타입이 미확정이면 generic constraint/monomorphization 정책과 결합해 오류를 낸다. JIT, Debug, 실제 LLVM Release, WASM은 같은 plan semantics를 따라야 한다. 구현 불가 target은 정확한 진단을 내고 조용히 다른 backend 결과로 대체하지 않는다.

## 호환성

현재 지원되는 scalar 및 composite 비교 결과를 유지한다. 새 복합 타입 비교는 합의된 지원표 및 명세 갱신 뒤에 source contract가 된다. `==`/`!=`가 없는 타입은 backend별로 달라지는 결과 대신 compile-time diagnostic을 유지한다. `Id` 및 pointer의 명시적 identity 비교는 각 타입의 별도 공개 계약을 따른다. 이는 structural payload 비교를 주소 비교로 건너뛰는 근거가 되지 않는다.

## 대안

- **Backend별 직접 구현:** 빠른 확장 경로지만 의미와 지원 범위가 갈라질 수 있다.
- **모든 composite를 runtime reflection으로 비교:** 새 타입에 유연하지만 동적 type metadata와 indirect dispatch 비용을 요구한다.
- **사용자 derive/attribute만 허용:** opt-in과 사용자 정의 의미를 제공하지만 현재 Attribute 문법/범위가 정의되어 있지 않고 기본 equality 일관성 문제를 해결하지 않는다.
- **컨테이너 주소/identity 비교:** 저렴하지만 NaN 및 value 기반 동등성 계약을 깨뜨릴 수 있다. 별도 identity 연산으로만 제공할 수 있다.

## 미해결 질문

- Map structural equality를 기본 제공할지, 비교 성능 및 키 타입 제약은 무엇인가?
- Generic `T == T`는 `Eq` 같은 constraint가 필요한가, 구체화 시점 검사로 충분한가?
- Record/enum/tuple equality를 기본 제공할 것인가, `derive(Eq)` 등 opt-in Attribute를 요구할 것인가? Attribute 기반 opt-in 후보는 [RFC-0020](0020-language-attributes.md)과 조정한다.
- Identity 타입의 정식 identity key는 무엇이며 pool 이동/해제 및 generation 재사용을 어떻게 반영하는가?
- Closure/function equality는 지원하지 않을 것인가, 함수 주소 identity를 별도로 제공할 것인가?
- 사용자 callback이 없는 비교의 부작용 순서, field 비교 순서 및 early exit를 공개 계약에 어느 정도 노출할 것인가?
- 깊은 중첩에서 허용 깊이, stack 안전성 및 성능 기준을 어떻게 검증할 것인가?
- JIT/Debug/LLVM/WASM target별 지원 범위와 LANG-6 완료 조건은 무엇인가?

## 검증

검증은 scalar 경계, NaN 및 signed zero, string 내용, 빈/다른 길이 list, 첫·중간·마지막 원소 불일치, tuple/record field, 다른 enum tag와 활성 payload, nested Optional/Result, Map 삽입 순서가 다른 동등 값과 불일치 값, Id/pointer identity, unsupported types를 포함한다. NaN을 담은 값은 자기 자신 또는 COW alias와 비교해도 false이고, 그 반대 `!=`는 true여야 한다. 지원 조합에서 `==`와 `!=`의 보수 관계를 확인하고 Cranelift JIT/Debug, 실제 LLVM Release 및 지원 WASM 실행을 비교한다. Map/List 및 깊이별 비교 성능은 별도 workload로 측정한다.

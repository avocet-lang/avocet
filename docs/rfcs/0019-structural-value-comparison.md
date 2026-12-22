# RFC-0019 — 구조적 값 비교

- **상태:** Accepted
- **작성일:** 2026-12-21
- **최종 검토:** 2026-12-22
- **관련 구성 요소:** HIR 타입 검사·단형화, Value Layout, MIR, Pool/Id 런타임, Cranelift, MLIR/LLVM, WASM
- **관련 작업:** LANG-6, [RFC-0008](0008-generic-map-value-storage.md), [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md), [RFC-0023](0023-pool-id-identity-stability-and-generation-exhaustion.md), [ADR-0021](../adr/0021-structural-value-equality.md)

## 요약

복합 타입의 `==`와 `!=`를 backend별 helper에 흩어 두지 않고, concrete type마다 공통 `ValueEqPlan`으로 구체화한다. Record, Tuple, Enum, Optional, Result, List 및 Map은 모든 구성 요소에 유효한 비교 plan이 있을 때 기본 구조적 비교를 제공한다. 비교는 값과 활성 구조를 관찰하며, heap 주소·COW 공유·저장 용량 또는 Map의 삽입/순회 순서만으로 동등성을 판정하지 않는다.

수치 scalar의 기준 의미론은 [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md)가 정한다. 본 RFC는 그 IEEE equality를 모든 활성 복합 구성 요소에 재귀 적용하고, generic 단형화, identity, 평가 순서, 최적화 및 target별 지원의 공통 계약을 정한다.

## 동기

현재 HIR는 scalar 및 일부 Optional/Result/List 비교를 허용하고 Cranelift helper는 일부 구조 타입을 직접 처리한다. Record, Tuple, Enum, Map의 지원 범위와 모든 backend에 공통인 equality 계약은 명세에 표로 고정되어 있지 않다. 이를 backend별로 확장하면 비교 가능한 타입, NaN, 중첩 값, 소유권 처리 결과가 달라질 수 있다.

## 제안 설계

### 공통 비교 계획과 비교 가능성

타입 검사와 단형화 뒤 각 `==`/`!=`를 다음 개념적 plan으로 구체화한다. `Unsupported`는 runtime 결과가 아니라 비교 연산자 위치의 compile-time diagnostic이다.

| Plan | 적용 및 비교 동작 |
| --- | --- |
| `ScalarEq` | 타입 고유의 primitive 비교. 수치 scalar는 RFC-0022를 따른다. |
| `SequenceEq` | List: 길이를 비교한 뒤 index 순서로 원소를 비교하고 첫 불일치에서 종료한다. |
| `RecordEq` / `TupleEq` | 선언된 field 또는 구성 요소 순서로 각 child plan을 적용한다. |
| `VariantEq` | Enum, Optional, Result: tag가 다르면 false, 같으면 활성 payload만 비교한다. 비활성 payload와 그 저장 바이트는 관찰하지 않는다. |
| `MapEq` | 크기를 비교한 뒤 한 Map의 각 key로 다른 Map을 lookup하고 대응 value plan을 적용한다. |
| `IdentityEq` | 공개 identity 계약을 가진 타입의 논리적 handle identity를 비교한다. |
| `Unsupported` | Function/Closure 등 지원하지 않는 타입의 명시적 compile-time diagnostic이다. |

Record, Tuple, Optional, Result, List 및 Map은 모든 직접 구성 요소 타입에 plan이 있을 때만 비교 가능하다. Enum은 **모든** variant의 payload를 검사해 plan을 만들며, 실행 시에는 활성 payload만 비교한다. 따라서 도달하지 않는 variant라도 비교 불가능한 payload가 있으면 enum 전체의 비교는 허용하지 않는다. `derive(Eq)` 같은 opt-in Attribute나 사용자 정의 비교는 요구하지 않으며, [RFC-0020](0020-language-attributes.md)에 새 Attribute를 추가하지 않는다. 복합 타입의 순서 비교(`<`, `<=`, `>`, `>=`)는 이번 범위가 아니다.

`!=`는 같은 plan으로 계산한 `==` 결과의 논리 부정이다. plan 실행은 입력값을 변경하거나 field/원소의 소유권을 복제·이동하지 않으며, 불필요한 COW 분리를 만들지 않는다.

### Map 구조적 비교

Map은 기본 `==`와 `!=`를 제공한다. 두 Map은 크기가 같고, 한쪽의 모든 key가 다른 쪽에 존재하며, 각 대응 value가 재귀적으로 같을 때만 같다. 삽입 순서, 내부 순회 순서, 저장소 주소 및 capacity는 결과에 영향을 주지 않는다.

`MapEq`는 한 Map을 직접 순회하고 다른 Map을 비교 전용 borrowed lookup으로 조회한다. lookup은 key 부재와 `Optional` value의 `none`을 별도의 found 상태로 구분하며, owned value 생성, clone, 참조 카운트 변경 또는 COW 분리를 하지 않는다. 키 정렬, 임시 키 list 생성, Map 복제는 하지 않는다. 크기가 다르면 O(1)에 종료하고, 같은 크기의 일반 hash lookup 구현은 평균 선형 시간을 목표로 한다. 실제 비용에는 key/value 비교, 순회 및 hash 충돌 비용이 포함된다. 첫 누락 key 또는 value 불일치에서 종료할 수 있다. Map 내부 비교의 순서는 언어 계약으로 지정하지 않는다.

현재 Map 키 타입 제약(`i64`, `bool`, `str`)과 그 equality/hash 동작을 유지한다. Map value 타입에는 유효한 `ValueEqPlan`이 반드시 있어야 한다. 향후 키 타입을 넓히려면 equality가 hash와 일관됨(`a == b`이면 같은 hash)을 보장하는 `HashKey` 성격의 별도 계약과 key 동치 관계를 먼저 정해야 한다. IEEE float equality는 NaN에 대해 반사적이지 않으므로 이 계약만으로 Map key 후보가 되지 않는다.

### Generic과 단형화

0.1.4에서는 generic body가 `T == T` 등 비교를 요구한다는 사실을 HIR에 보존한다. 새 generic constraint 문법은 도입하지 않는다. 각 호출의 단형화 시점에 실제 `T`의 plan을 생성하며, 생성할 수 없으면 그 구체화된 비교 요구에 compile-time diagnostic을 낸다. 따라서 함수 정의 자체에 임의의 `Eq` 표기를 요구하지 않으며, 지원 불가 Function/Closure를 인자로 한 구체화도 조용히 runtime으로 넘기지 않는다.

이 요구는 미래의 개념을 미리 한 제약 문법으로 합치지 않는다. 설계는 `PartialEq`, 반사적 `Eq`, `PartialOrd`, `Ord`, hash-key용 `HashKey` 성격을 별도로 표현할 수 있어야 한다. IEEE float equality는 `PartialEq` 성격일 수 있으나 반사적인 동치 관계인 `Eq`로 취급하지 않는다.

### Scalar 계약과 비교 속성

수치 비교는 [RFC-0022의 IEEE 계약](0022-unified-numeric-operations-and-arithmetic-semantics.md#부동소수점-연산과-특수값)을 따른다. NaN은 자신을 포함한 모든 값과 같지 않고, `+0.0 == -0.0`이다. 따라서 NaN을 포함한 활성 field, element 또는 Map value가 있는 복합 값도 자기 자신, alias 또는 COW 공유값과 비교해 false이며 `!=`는 true다. NaN payload와 부호는 backend 공통 계약에 포함하지 않는다.

각 concrete plan은 비교 속성의 증명 상태와 관계의 수학적 속성을 분리하여 표현할 수 있어야 한다. 모든 속성의 증명 상태는 `Proven`, `Disproven`, `Conditional`, `Unknown` 중 하나다. `ExceptNaN`은 별도 상태가 아니라 `Conditional`의 조건으로 표현한다. 0.1.4에서 범용 형식 증명기나 완전한 순서 속성 분석기를 구현할 필요는 없다.

| 구분 | 표현할 정보 |
| --- | --- |
| equality | 반사성·대칭성·추이성 및 hash 일관성 각각의 증명 상태 |
| 순서 지원 | 비교 연산이 없는지, 부분적으로만 정의되는지, 정의된 도메인이 무엇인지 |
| 순서 속성 | 반사성·반대칭성·추이성·전체성 각각의 증명 상태 |

IEEE float equality의 반사성은 `Conditional(NaN이 아님)`이며 `Eq`가 아니다. float의 `<`, `<=`, `>`, `>=`는 NaN을 포함한 전체 값 영역에서 무조건적인 부분 순서나 전체 순서로 취급하지 않는다. 구조 plan의 속성은 모든 가능한 활성 구성 요소의 속성에서 안전하게 합성한다. Identity plan의 속성은 아래 identity 계약에서 가져온다. 이 정보는 최적화의 전제일 뿐, 증명되지 않은 속성을 가정하는 허가는 아니다.

### Identity, Pool/Id, Pointer

구조적 값 비교와 identity 비교는 구분한다. `Id<T>`의 `IdentityEq`는 pool identity word와 `(generation << 32) | slot index` word, 즉 두 64-bit word에 저장된 논리적 handle identity를 비교한다. Pool의 물리적 메모리 이동과 Map/List 등의 내부 재배치는 identity를 바꾸지 않는다. Identity equality는 handle들이 같은 논리 identity를 나타내는지만 답하며, Pool에 대해 현재 접근 가능한지, 제거되어 stale한지, 혹은 해당 Pool에서 `get` 가능한지는 별도의 객체 접근 유효성 검사 계약이다.

Pool 복사와 COW 분기의 identity 공유, 복사 이전 Id의 유효성 및 복사 뒤 독립적으로 발급한 Id의 분기 간 충돌 제한은 [ADR-0004](../adr/0004-pool-identity.md)의 기존 계약을 따른다. `IdentityEq`는 그 충돌을 전역적으로 구별하려 하지 않는다. generation 순환에 따른 identity 재사용 방지와 slot retirement는 [RFC-0023](0023-pool-id-identity-stability-and-generation-exhaustion.md)의 범위다. Function과 Closure value에는 `==`/`!=`를 제공하지 않으며, 일반 함수 주소 identity 연산도 이번 범위에서 제외한다. raw pointer 비교는 이 RFC가 아니라 별도 FFI/pointer 계약을 따른다.

RFC-0023은 ABI 확장 없이 slot retirement를 정한다. 두 RFC의 identity 검증은 같은 두 word equality, stale Id 접근 validity 분리, 단일 Pool 상태 경로의 generation 비순환 및 COW 분기의 기존 충돌 제한을 함께 확인한다.

### 평가 순서, 관찰 가능성 및 깊이

이항 비교는 좌측 피연산자를 먼저, 우측 피연산자를 다음에 각각 한 번 평가한다. 각 피연산자의 평가 시점에 정해진 값은 이후 피연산자 평가가 MVS/COW 분기를 일으켜도 바뀌지 않으며, 기존 소유권 계약에 따라 비교가 그 값을 관찰한다. 어느 피연산자 평가가 trap이면 이후 피연산자 및 비교를 실행하지 않는다. 내부 비교의 기본 순서는 List index 순서, Record 선언 순서, Tuple 구성 요소 순서, Enum/Optional/Result의 활성 payload 순서다. Map 내부 순서는 지정하지 않는다. 모든 plan은 첫 불일치에서 조기 종료할 수 있다.

관찰 가능한 평가 효과와 trap을 보존하면 내부 비교 순서 변경, 벡터화 및 비교 융합을 허용한다. 단, 피연산자 평가 효과나 trap을 보존하지 못하는 `x == x`의 true 상수 접기는 금지한다. 주소 동일성, alias 또는 COW 저장소 공유만으로 구조 비교를 생략할 수 없다. 반사성과 저장소 안정성이 해당 값 범위에서 증명된 경우에만 주소 기반 단축을 허용한다.

정적 타입 깊이와 runtime 값 깊이는 구분한다. 정적 복합 타입은 구체화한 비교 코드 또는 helper를 사용한다. 재귀 타입을 지원하는 경우 plan 생성은 concrete type identity별 in-progress/cache 표식을 써서 무한 전개하지 않고, 재귀 edge는 이미 생성 중인 plan을 참조한다. runtime 재귀 값을 지원하는 경우 비교는 명시적 work stack/traversal 등으로 구현하여 native call stack이 값 깊이에 비례해 증가하지 않아야 한다. 언어 의미론에 임의의 최대 비교 깊이를 두지 않는다.

### Backend 계약과 최적화

Cranelift JIT, Cranelift Debug/AOT 및 **실제 LLVM Release**는 합의한 native 구조 비교 지원표를 충족해야 한다. Release fallback 정책은 유지하지만, fallback 실행은 LLVM 구현 완료의 증거가 아니다. WASM은 해당 target에서 지원하는 자료형의 같은 plan 의미론을 구현한다. 예를 들어 WASM Map equality처럼 target이 아직 지원하지 않는 기능은 별도 작업으로 관리하고 정확한 compile-time target diagnostic을 내야 하며, 다른 backend의 결과로 대체하지 않는다.

Padding, 비활성 payload 및 indirect storage의 물리 주소는 구조 equality의 근거로 사용하지 않는다. NaN과 signed zero는 RFC-0022의 IEEE equality 계약으로 처리한다. `memcmp` 또는 비트 단위 비교는 의미론적 equality와 결과가 일치함을 증명한 경우에만 허용한다. List/Map 비교 helper는 빌린 읽기만 수행하며 COW/소유권/할당 계약을 보존한다.

| 실행 경로 | 완료 시 요구 사항 |
| --- | --- |
| Cranelift JIT | 지원하는 모든 plan의 값·진단·평가 순서·COW 무변경을 검증한다. |
| Debug/AOT | JIT와 같은 행렬을 실행하고 결과를 비교한다. |
| Release (실제 LLVM) | 비교 함수를 실제 LLVM이 생성했음을 선택 로그로 입증하고 JIT/Debug와 비교한다. fallback은 별도 보고한다. |
| WASM | target이 지원하는 타입만 같은 의미로 실행한다. 미지원 Map equality 등은 정확한 진단과 별도 작업으로 관리한다. |

## 호환성 및 범위 제외

현재 지원되는 scalar 및 Optional/Result/List 비교 결과는 유지하고, 새 기본 복합 비교는 명세 지원표를 갱신한 뒤 공개 계약이 된다. `==`/`!=`가 없는 타입은 backend별 runtime 결과 대신 compile-time diagnostic을 유지한다.

이번 RFC는 사용자 정의 비교, derive Attribute, 새 generic constraint 문법, 복합 타입 순서 비교, 일반 함수 identity 연산 및 raw pointer 비교 계약을 도입하지 않는다.

## 대안

- **Backend별 직접 구현:** 빠른 확장 경로지만 의미와 지원 범위가 갈라질 수 있다.
- **모든 composite를 runtime reflection으로 비교:** 새 타입에 유연하지만 동적 type metadata와 indirect dispatch 비용을 요구한다.
- **사용자 derive/Attribute만 허용:** opt-in과 사용자 정의 의미를 제공하지만 기본 equality 일관성을 해결하지 않고 이번 Attribute 범위를 넓힌다.
- **컨테이너 주소/identity 비교:** 저렴하지만 NaN과 value 기반 동등성 계약을 깨뜨린다. identity 계약이 명시된 타입에만 별도로 적용할 수 있다.

## 승인 전 조건

RFC-0023이 Pool/Id generation 순환 충돌을 해결하고 공개 계약 변경을 승인했다. Pool/Id와 독립적인 구조 비교 구현은 병행할 수 있다.

## LANG-6 구현 완료 조건

RFC 승인 후 LANG-6을 완료로 바꾸려면 다음을 모두 충족한다.

- 모든 지원 scalar·복합 타입과 중첩 조합의 정상·경계·실패 회귀를 추가한다. List의 첫/중간/마지막 불일치, 빈 값, Record/Tuple 순서, 모든 Enum variant의 비교 가능성, 활성·비활성 payload를 포함한다.
- NaN, signed zero, padding과 비활성 payload의 비관찰성, 같은 객체/주소와 COW alias, 주소 단축과 `memcmp` 최적화의 안전 조건을 검증한다. 지원 조합에서 `==`와 `!=`의 보수 관계를 검증한다.
- Map의 서로 다른 삽입 순서, key 누락과 `Optional` value의 `none`, value 불일치, borrowed lookup의 무복제·무참조카운트변경·무COW 분리 및 크기 불일치의 즉시 종료를 검증한다.
- generic 구체화에서 비교 불가능한 Function/Closure 또는 이를 포함한 복합 타입의 정확한 diagnostic을 검증한다.
- 같은/서로 다른 두 word의 Pool·Slot·Generation handle identity 비교, Pool 내부 재배치 후 identity 유지, slot 해제·재사용, stale Id 비교와 접근 유효성 검사 분리, generation 소진 및 Pool identity 재사용 충돌 방지를 검증한다. ADR-0004의 COW identity 공유와 복사 뒤 분기 간 충돌 제한도 같은 행렬에서 확인한다.
- 평가 순서·한 번 평가·trap 보존과 비교가 입력을 바꾸지 않고 불필요한 COW 분리, clone, move 또는 allocation을 만들지 않는 Strict Allocation Audit를 수행한다. 현행 audit는 종료 시 회수되지 않은 runtime 객체를 검출하므로, 무할당·무clone/drop·무RC 변경·무COW 분리까지 주장하는 사례에는 allocation/clone/drop/RC/COW 계측을 추가한 별도 테스트를 둔다.
- 정적 중첩과 지원되는 runtime 재귀 값의 깊이별 회귀, 메모리 안전성 및 성능을 측정한다. 기존 비교 workload는 프로젝트의 합의된 성능 회귀 게이트를 충족해야 한다. 신규 복합/List/Map workload는 기준선을 기록하고, 입력 크기, 중첩 깊이, 불일치 위치, COW 공유 여부 및 원소 타입별 실행 시간과 메모리 사용량을 측정한다.
- JIT, Debug/AOT, 실제 LLVM Release 및 지원 WASM의 결과·진단을 비교한다. LLVM fallback은 구현 완료 근거로 사용하지 않는다.
- 승인 결과를 ADR, 현행 설계, 영문·국문 언어 명세, target 지원표 및 로드맵에 동기화한다. Pool/Id의 identity 변경은 그 ABI 감사와 별도 호환성 검토를 통과해야 한다.

위 조건이 충족되기 전에는 LANG-6 또는 RFC 구현을 complete/verified로 표시하지 않는다.

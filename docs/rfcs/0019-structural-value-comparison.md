# RFC-0019 — 구조적 비교의 공통 설계

- **상태:** Draft
- **작성일:** 2026-12-21
- **관련 구성 요소:** HIR 타입 검사, Value Layout, MIR, Cranelift, MLIR/LLVM, WASM
- **관련 작업:** LANG-6, [RFC-0008](0008-generic-map-value-storage.md)

## Summary

복합 타입의 `==`와 `!=`가 타입별 backend helper에 흩어지지 않도록 concrete type에서 공통 `ValueEqPlan`을 만드는 방안을 제안한다. 비교는 타입 의미에 맞게 값과 활성 구조를 관찰하며, heap address만으로 컨테이너나 레코드의 동등성을 판정하지 않는다. 정확한 지원 타입, Map 비교, generic constraint와 public opt-in은 Draft에서 논의한다.

## Motivation

현재 HIR는 scalar 및 일부 Optional/Result/List 비교를 허용하고, Cranelift helper는 일부 구조 타입을 직접 처리한다. 레코드, tuple, enum, Map의 지원 범위와 모든 backend에 공통인 equality 계약은 공개 명세에 표로 고정되어 있지 않다. 이를 backend별로 확장하면 비교 가능한 타입이나 NaN, 중첩 값, 소유권 처리 결과가 달라질 수 있다.

## Proposed Design

### 공통 비교 계획

타입 검사/단형화 후 각 equality 표현을 다음 개념적 plan으로 구체화한다.

| Plan | 비교 동작 |
| --- | --- |
| `ScalarEq` | 타입 고유 primitive equality |
| `SequenceEq` | 길이 우선 비교 후 순서대로 원소 비교, 첫 불일치에서 종료 |
| `RecordEq` / `TupleEq` | 선언된 필드 순으로 각 field plan을 적용 |
| `VariantEq` | tag가 다르면 false, 같으면 활성 payload만 비교 |
| `MapEq` | 크기 비교 후 한 쪽 각 key의 존재 및 대응 value 비교; iteration order 무관 |
| `IdentityEq` | 지정된 identity 종류의 안정된 identity 비교 |
| `Unsupported` | 명확한 compile-time 진단 |

`!=`는 `==` 결과의 논리 부정으로 정의한다. `ValueEqPlan`은 layout 및 field plan을 재사용하되 소유권을 복제하거나 이동하지 않는다. List와 Map은 반복/lookup helper를 통해 선형 또는 평균 선형 비용으로 비교하며, 포인터 주소 equality를 구조 비교의 대체로 쓰지 않는다. 깊은 중첩에서 native call stack이 값 깊이에 비례하지 않도록 생성 helper 또는 명시적 traversal 전략을 사용한다.

### 제안 타입 의미

- 정수, bool, unit 및 string은 각각 수치/논리/단일값/문자열 내용으로 비교한다.
- 부동소수점은 IEEE equality를 따른다. NaN은 자기 자신과도 같지 않고 `+0.0`과 `-0.0`은 같다.
- Tuple과 record는 동일 concrete type일 때 필드를 재귀 비교한다. Enum은 같은 variant tag일 때 활성 payload만 비교한다. Option/Result는 tag와 활성 payload를 비교한다.
- List는 길이와 순서 있는 원소를 비교한다. Map을 지원한다면 키/value 내용으로 비교하고 iteration order는 결과에 영향을 주지 않는다.
- `Id<T>` 비교는 pool identity, slot 및 generation 계약에 따르는 값 identity로 하고 `ffi.Ptr<T>`는 raw pointer identity를 사용한다.
- Function/closure, task와 scoped capability는 default structural equality 대상에서 제외하는 안을 제안한다. 사용자 정의 equality는 본 RFC에서 추가하지 않는다.

### 타입 검사 및 backend 일관성

지원 여부는 concrete type에 대한 plan 생성 시 결정한다. generic body에서 타입이 미확정이면 generic constraint/monomorphization 정책과 결합해 오류를 낸다. JIT, Debug, 실제 LLVM Release, WASM은 같은 plan semantics를 따라야 한다. 구현 불가 target은 정확한 진단을 내고 조용히 다른 backend의 결과를 대체하지 않는다.

## Compatibility

현재 지원되는 scalar 및 composite 비교 결과는 보존한다. 새 복합 타입 비교는 합의된 지원표 및 명세 갱신 이후에만 source contract가 된다. `==`/`!=`가 없는 타입은 구현 사이에서 달라지는 결과 대신 compile-time diagnostic을 유지한다. 기존 `Id`·pointer identity 계약이 별도 명세에 있으면 해당 계약을 우선하고 링크한다.

## Alternatives

- **Backend별 직접 구현:** 빠른 확장 경로이나 의미 및 지원 범위가 갈라질 수 있다.
- **모든 composite를 runtime reflection으로 비교:** 새 타입에도 유연하지만 동적 type metadata 및 indirect dispatch 비용을 요구한다.
- **사용자 derive/attribute만 허용:** opt-in과 커스텀 의미를 제공하지만 현재 Attribute 문법/범위가 정의되어 있지 않고 기본 equality 일관성 문제를 해결하지 않는다.
- **컨테이너 address/identity 비교:** 저렴하지만 값 기반 composite equality 기대와 달라 명시적인 별도 identity 연산이 필요하다.

## Unresolved Questions

- Map structural equality를 기본 제공할지, 비교 성능/키 타입 제약은 무엇인가?
- Generic `T == T`는 `Eq` 같은 constraint가 필요한가, 구체화 시점 검사로 충분한가?
- Record/enum/tuple equality를 기본 제공할 것인가, `derive(Eq)` 등 opt-in Attribute를 요구할 것인가? Attribute 기반 opt-in 후보는 [RFC-0020](0020-language-attributes.md)과 함께 조정해야 한다.
- Identity 타입의 정식 identity key는 무엇이며 pool 이동/해제 및 generation 재사용을 어떻게 반영하는가?
- Float equality는 제안한 IEEE semantics를 고정할지, 언어가 이미 보장하는 규칙을 확인해 따를지?
- Closure/function equality는 항상 지원하지 않을 것인가, 함수 주소 identity를 별도로 제공할 것인가?
- 비교 중 closure callback이 없는 경우의 side effect 순서, field 비교 순서 및 early exit를 공개 계약에 어느 정도 노출할 것인가?
- deeply nested composite에서 허용 깊이, stack 안전성 및 성능 기준을 어떻게 검증할 것인가?
- JIT/Debug/LLVM/WASM target별 지원 범위와 LANG-6 완료 조건은 무엇인가?

## Verification

검증은 scalar 경계, NaN 및 signed zero, string 내용, 빈/다른 길이 list, 첫·중간·마지막 원소 불일치, tuple/record field, 다른 enum tag와 활성 payload, nested Optional/Result, Map 삽입 순서가 다른 동등 값과 불일치 값, Id/pointer identity, unsupported types를 포함한다. 지원 조합에서 `==`와 `!=` 보수 관계를 확인하고 Cranelift JIT/Debug, 실제 LLVM Release 및 지원 WASM 실행을 비교한다. Map/List 및 깊이별 비교 성능은 별도 workload로 측정한다.

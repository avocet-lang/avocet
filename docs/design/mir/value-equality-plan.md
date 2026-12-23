---
title: ValueEqPlan 구조적 값 동등 비교
id: DESIGN-MIR-004
type: design
status: active
implementation: partial
since: v0.1.4
last-reviewed: 2026-12-23
related: [RFC-0019, RFC-0023, ADR-0021, DESIGN-MEM-007]
---

# ValueEqPlan 구조적 값 동등 비교

## Overview

`ValueEqPlan`은 구체 타입의 `==`와 `!=` 의미, 비교 가능성 및 backend lowering 입력을 하나로 표현한다. HIR이 generic body의 비교 요구를 기록하고, 단형화가 concrete plan을 만든다. plan은 HIR/MIR/Cranelift/LLVM/WASM 사이에서 공유하는 의미 계약이며 runtime reflection API는 아니다.

## Invariants

- `!=`는 같은 plan의 `==` 결과를 부정한다.
- Record/Tuple은 선언 순서, List는 index 순서, Variant는 활성 payload만 비교한다. Map 순서는 지정하지 않는다.
- 모든 variant payload가 비교 가능해야 Enum plan을 만들 수 있다. Function/Closure 또는 이를 포함하는 비교 불가능한 타입은 compile-time diagnostic이다.
- Map plan은 size를 먼저 보고 한쪽을 순회해 다른 쪽을 borrowed lookup한다. key 부재와 Optional value의 `none`은 found 상태로 구분하며 clone, move, RC 변경 및 COW 분리를 하지 않는다.
- `none` 리터럴과의 비교는 tag만 읽으므로 payload 타입의 plan을 요구하지 않는다. generic body에서도 같다.
- generic 함수와 generic impl의 메서드는 template이다. 비교 요구는 타입 인자가 구체화된 instance에서만 검사한다.
- Float scalar는 RFC-0022 IEEE equality를 따른다. padding, inactive payload, indirect address는 equality 근거가 아니다.
- 재귀 타입 plan 생성은 concrete type identity의 in-progress/cache 표식으로 순환을 닫는다. runtime 재귀 값 비교는 native call stack에 비례해 깊어지지 않는다.
- CFG body의 plan은 그 위치의 비교 명령이 받는 피연산자 타입을 설명한다. 하강이 비교를 다른 표현으로 바꾸면 plan을 남기지 않는다. 문자열 순회 변수와 ASCII 한 글자의 비교는 바이트 정수 비교로 바뀌므로 plan이 없다([검사](../../../crates/avocet-mir/tests/value_eq_mir_tests.rs)).
- `Id<T>`는 Pool/Slot/Generation identity plan을 쓴다. Pool COW 분기의 기존 shared identity와 post-copy collision 제한은 DESIGN-MEM-007 및 RFC-0023을 따른다.

## Plan Forms

| Form | 동작 |
| --- | --- |
| `ScalarEq` | primitive/IEEE scalar 비교 |
| `SequenceEq` | 길이 뒤 index 순서 비교 |
| `RecordEq`, `TupleEq` | 선언된 구성 요소 plan 적용 |
| `VariantEq` | tag 뒤 활성 payload plan 적용 |
| `MapEq` | size와 borrowed lookup으로 key/value 비교 |
| `IdentityEq` | 공개 identity key 비교 |
| `Unsupported` | 비교 연산자 위치의 compile-time diagnostic |

## Lowering and Ownership

피연산자는 좌측·우측 순서로 각각 한 번 평가하고, 각 평가 시점의 값은 이후 MVS/COW 변화와 독립적으로 유지한다. 비교 helper는 borrowed read만 하며 입력의 ownership을 바꾸지 않는다. 주소 단축, `memcmp`, 벡터화 또는 융합은 평가 효과·trap을 보존하고 반사성·저장소 안정성 또는 byte equality를 증명한 경우에만 쓴다.

## Implementation Status

계약은 [RFC-0019](../../rfcs/0019-structural-value-comparison.md)와 ADR-0021에서 승인됐다. HIR에는 공통 plan graph, proof/property 타입, concrete 타입 plan builder와 typed equality requirement가 추가됐다. 재귀 generic Record·Enum·Map 생성, generic requirement의 operator/type/span 보존, unsupported payload 경로 진단, concrete generic plan 생성 및 CFG body까지의 전달을 테스트한다. Plan validation은 현재 backend가 지원하는 형태만 허용한다. Cranelift CFG는 `ScalarEq` root type을 scalar 비교 분기에 사용한다. Cranelift, LLVM Release 및 WASM은 nonrecursive Record/Tuple 조합을 plan 노드 layout에 따라 재귀 비교하고 scalar leaf의 equality를 적용한다. 실제 LLVM 선택·실행, Debug parity와 WASM binary lowering을 회귀로 확인한다. flat List의 scalar·string·Optional-scalar·Result-scalar 원소와 scalar/string leaf nested List 비교는 plan에서 descriptor와 nested depth를 전달해 `avocet_list_eq`로 처리한다. 직접 concrete 타입 및 generic `T` 단형화의 `f64`·`str` leaf를 Cranelift JIT와 LLVM Release에서 비교하며 NaN·signed zero·문자열 내용·길이 차이를 CLI E2E로 확인한다. `IdentityEq`는 direct `Id<T>`와 `List<Id<T>>`에서 각 16-byte handle의 두 identity word를 비교한다. Cranelift JIT와 실제 LLVM Release E2E는 같은 handle, 다른 slot, 제거 후 재사용된 slot의 generation 차이 및 다른 Pool identity를 확인한다. LLVM Release의 stack-promoted outer List는 inner List pointer를 8-byte element로 저장한다. 사용자 Enum의 nested scalar·string List payload는 Cranelift ownership scanner가 `avocet_list_drop_lists`로 payload 해제 경로를 보존하며, equality와 문자열 비교를 Cranelift JIT 및 실제 LLVM Release에서 확인한다. LLVM Release와 Cranelift JIT는 Optional/Result variant의 scalar payload와 Optional·Result가 서로 중첩된 payload plan을 소비한다. 각 단계에서 null/tag 차이를 먼저 판정하고 일치하는 variant의 활성 payload만 읽는다. NaN, signed zero, 빈·비어 있지 않은 Optional, Result의 다른 variant, `==`·`!=` 및 Debug parity를 CLI E2E로 확인한다. 사용자 Enum의 unit·scalar·다중 scalar·flat List payload, Record payload와 중첩 Enum payload도 Cranelift JIT 및 LLVM Release에서 검증한다. `List<Record>`·`List<Tuple>`는 generic `T` 단형화 인스턴스를 포함해 scalar/string leaf aggregate plan으로, `List<Enum>`은 concrete 및 generic `T` 단형화 인스턴스를 포함해 tag와 활성 payload를 소비하는 composite-list plan으로 index 순서 비교한다. 같은/다른 값, variant 차이, signed zero, LLVM 전체 함수 선택과 Debug parity를 E2E로 확인한다. `MapEq`는 scalar-payload 및 composite Optional/Result, scalar/string List, Record/Tuple/Enum, `Id<T>`와 nested Map 값을 borrowed iterator/lookup으로 Cranelift JIT 및 실제 LLVM Release에서 비교한다. Record/Tuple/Enum 요소의 composite List도 plan 기반 index loop로 비교한다. Map 값 `f64`에 대한 NaN 비동등성과 signed zero 동등성, key 부재와 `none` value 구분을 확인한다. List 안의 nested 복합 List, 별도 allocation/RC/COW 계측, ownership 계측·성능 측정과 RFC 전체 회귀는 남아 있다. WASM Map equality는 target 전용 diagnostic으로 거부한다. List 안의 nested aggregate, composite Optional/Result payload, recursive type, 사용자 Enum의 Tuple payload 실행, WASM nested List 비교도 남아 있다.

Map의 scalar-payload Optional/Result, runtime plan kind가 있는 scalar/string List, Record, Tuple, 사용자 Enum 및 `Id<T>` value는 Cranelift JIT와 실제 LLVM Release의 `MapEq` consumer에 연결했다. Record/Tuple/Enum 요소의 composite List도 두 backend에서 plan 기반으로 비교한다. Optional 전용 runtime descriptor를 사용하며, key가 없을 때와 값이 `none`일 때를 별도 found 상태와 payload tag로 비교한다. List value는 `avocet_list_eq`에 concrete plan kind를 전달하고, Record/Tuple/Enum 값은 plan layout과 활성 payload를 소비하며, Id는 두 identity word를 비교한다. composite Optional/Result payload와 중첩 Map value는 지원한다. List 안의 nested 복합 List와 WASM Map diagnostic은 아직 남아 있다.

## Related Documents

[RFC-0019](../../rfcs/0019-structural-value-comparison.md) · [ADR-0021](../../adr/0021-structural-value-equality.md) · [Pool과 핸들](../memory/pool-and-handle.md) · [백엔드 일치](../../quality/backend-parity.md)

---
title: ValueEqPlan 구조적 값 동등 비교
id: DESIGN-MIR-004
type: design
status: active
implementation: complete
since: v0.1.4
last-reviewed: 2026-12-25
related: [RFC-0019, RFC-0023, ADR-0021, ADR-0024, DESIGN-FE-003, DESIGN-MEM-007]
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
- 재귀 타입 plan 생성은 concrete type identity의 in-progress/cache 표식으로 순환을 닫는다. 현재 lowering은 Record가 자신을 `T?` field로 직접 담는 순환만 받고, 그 값은 native call stack에 비례해 깊어지지 않게 비교한다. 다른 순환은 `E4001`이다.
- plan은 tree MIR의 비교 node까지 전달된다. CFG에는 plan이 없다. primitive가 아닌 비교는 비교 함수 호출이 되고([DESIGN-FE-003](../frontend/structural-equality-lowering.md)), 그 밖의 비교는 `Binary`다. 문자열 순회 변수와 ASCII 한 글자의 비교는 바이트 정수 비교로 바뀌므로 비교 함수를 만들지 않는다([검사](../../../crates/avocet-mir/tests/value_eq_mir_tests.rs)).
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

계약은 [RFC-0019](../../rfcs/0019-structural-value-comparison.md)와 ADR-0021에서 승인됐다. HIR에는 공통 plan graph, proof/property 타입, concrete 타입 plan builder와 typed equality requirement가 있다. 재귀 generic Record·Enum·Map 생성, generic requirement의 operator/type/span 보존, unsupported payload 경로 진단, 단형화의 concrete plan 생성을 테스트한다.

plan의 소비는 [DESIGN-FE-003](../frontend/structural-equality-lowering.md)의 MIR 비교 함수다([ADR-0024](../../adr/0024-structural-equality-functions.md)). `validate_current_lowering`은 비교 불가 타입, Map key 제약과 직접 재귀 Record 밖의 순환만 거부한다. 다음을 Cranelift JIT, Debug, 실제 LLVM Release에서 확인한다. WASM도 같은 타입을 지원한다.

- scalar leaf의 NaN·signed zero·문자열 내용.
- Record/Tuple/Enum/Optional/Result/List의 임의 중첩과 generic `T` 단형화 인스턴스.
- `Id<T>`의 두 identity word, 제거 후 재사용된 slot과 다른 Pool.
- Map의 key 부재와 `none` value 구분, 모든 비교 가능 value.
- 직접 재귀 Record의 200,000 깊이 값.
- 구조 `requires`.

모든 비교 가능 scalar와 이를 담은 Enum·Optional·Result는 WASM까지 네 실행 경로의 결과가 같고, 비교 함수의 allocation/RC/COW 부재를 계측한다([`language_scalar_and_variant_equality_e2e.rs`](../../../crates/avocet-cli/tests/language_scalar_and_variant_equality_e2e.rs)). 중첩 Record·Tuple·List와 여러 재귀 field도 네 실행 경로의 결과, 첫 불일치 종료와 할당 횟수를 확인한다([`language_generated_equality_functions_e2e.rs`](../../../crates/avocet-cli/tests/language_generated_equality_functions_e2e.rs), [`ui_jit_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)). Map의 계측과 Pool/Id·COW 행렬, 평가 순서 감사, 크로스 백엔드 진단·워크스페이스 일치, Nightly ASAN·LSan 및 `0.1.6` 대비 성능·최대 메모리 기준선 검증을 `0.1.7-w6`에서 완료했다([0.1.7-w6 검증 보고서](../../reports/release-validation/0.1.7-w6-structural-equality.md)).

## Related Documents

[RFC-0019](../../rfcs/0019-structural-value-comparison.md) · [ADR-0021](../../adr/0021-structural-value-equality.md) · [Pool과 핸들](../memory/pool-and-handle.md) · [백엔드 일치](../../quality/backend-parity.md)

---
title: 공통 Value Layout
id: DESIGN-MEM-006
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-24
related: [ADR-0006, DESIGN-CG-001, DESIGN-CG-002, DESIGN-MEM-001, DESIGN-MEM-007]
---

# 공통 Value Layout

## Overview

타입이 메모리에서 차지하는 크기, 정렬, 필드 오프셋, 리스트 원소 간격을 정한다. 이 문서는 메모리의 바이트만 다룬다. 실행 중 값은 [값 표현](../codegen/value-representation.md), 함수 경계는 [ABI 하강](../codegen/abi-lowering.md)이 정한다.

## Goals and Non-goals

- 모든 백엔드와 런타임이 같은 배치를 사용한다.
- 작은 스칼라를 원래 크기로 저장해 C 배열과 같은 배치로 만든다.
- 레코드를 다른 레코드 안에 펼쳐 저장하는 것은 현재 범위가 아니다. 중첩 레코드는 포인터로 저장한다.

## Data Structures

`MemoryLayout { size, align, field_offsets, stride }`를 [`value_layout.rs`](../../../crates/avocet-hir/src/value_layout.rs)가 계산한다.

| 타입 | 크기 | 정렬 |
| --- | ---: | ---: |
| `()` | 0 | 1 |
| `bool`, `i8`, `u8` | 1 | 1 |
| `i16`, `u16` | 2 | 2 |
| `i32`, `u32`, `f32` | 4 | 4 |
| `i64`, `u64`, `f64` | 8 | 8 |
| 문자열, 리스트, 맵, 함수 값 | 8 | 8 |
| `Id<T>`, `Id<T>?` | 16 | 8 |
| 그 밖의 옵션, `Result`, 튜플, 레코드, enum | 8 | 8 |

마지막 줄은 다른 값 안에 저장할 때의 포인터 크기다. 레코드와 튜플의 본문은 `record_layout`이 따로 계산한다.

## Algorithms

- 필드 오프셋은 선언 순서대로, 앞 필드의 끝을 다음 필드의 정렬로 올린 값이다.
- enum 상자의 payload 오프셋은 태그 8바이트 뒤에서 시작해 앞 payload의 크기를 8바이트 단위로 올려 더한 값이다. `Id<T>`와 `Id<T>?`는 두 워드, 나머지는 한 워드를 차지하며 상자 크기는 variant마다 다르다(`enum_box_layout`). 옵션과 `Result`의 상자는 가장 큰 payload에 맞춰 16바이트 또는 24바이트다(`tagged_box_size`).
- 원소 간격은 `max(size, 1)`을 정렬로 올린 값이다. 크기가 0인 타입도 간격은 1 이상이다.
- 원소 주소는 `버퍼 + 인덱스 × 간격`이다.
- 제네릭 레코드는 타입 인자를 필드에 대입한 뒤 계산한다.
- `Id<T>?`의 `none`은 두 워드가 모두 0인 값이다. 풀 식별자가 0이 아니므로 유효한 ID와 겹치지 않는다.

## Invariants

- 타입의 배치는 타깃과 백엔드에 따라 달라지지 않는다.
- 백엔드는 크기와 오프셋을 상수로 적지 않고 계산 결과를 쓴다. 배치를 얻지 못하면 필드 순번이나 이름으로 추정하지 않고 코드 생성 오류로 끝낸다.
- 필드와 원소는 그 크기에 맞는 폭으로 읽고 쓴다. 더 넓게 쓰면 이웃 값을 덮어쓴다.
- 크기가 0인 필드와 원소(`()`)는 메모리를 읽거나 쓰지 않는다. 오프셋이 다음 필드나 본문 끝과 같으므로 한 바이트라도 쓰면 이웃 값을 덮거나 할당 범위를 넘는다. 읽은 값은 타입의 유일한 값이다.
- 부호 있는 타입은 부호 확장, 부호 없는 타입은 0 확장해 읽는다.
- 같은 타입과 정의에는 항상 같은 결과를 낸다.
- 복사와 해제는 원소의 값 표현을 따른다. `Id<T>`는 16바이트를 복사하고 참조 카운트를 바꾸지 않는다.

## Backend-specific Considerations

- **Cranelift, LLVM.** 계산 결과를 직접 사용한다. Release 런타임의 원소 해제는 타입을 나타내는 배치 문자열을 받는다.
- **WASM.** 내부 배치는 같은 계산기를 쓰며 enum payload의 오프셋도 같다. MLIR 하강이 `size`·`offset`·`field_offset_<i>` 속성으로 전달하고, 속성이 없는 연산은 빌드 오류다. 컴포넌트 경계의 WIT 선형 메모리 배치는 별개이며 어댑터가 변환한다. 어댑터도 게스트 쪽 배치를 `ValueLayouts`에서 얻는다.
- **C 구조체.** `c_layout` 구조체는 헤더에서 읽은 C 배치를 따로 가지고, 호출할 때 필드별로 옮긴다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| 크기, 정렬, 간격, 제네릭 대입 | `avocet-hir` 단위 테스트 |
| ID를 담은 중첩 그래프 | [`stdlib_core_arena_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_core_arena_e2e.rs)와 [교차 백엔드 보고서](../../reports/release-validation/v0.1.0-week82-value-layout-backend-validation.md) |
| enum·튜플의 두 워드 payload, WASM 대조 | [`memory_multiword_boxes_closures_e2e.rs`](../../../crates/avocet-cli/tests/memory_multiword_boxes_closures_e2e.rs) |
| LLVM 실행 결과 | [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs) |
| 작은 필드와 원소 | [`llvm_c_structs_e2e.rs`](../../../crates/avocet-cli/tests/llvm_c_structs_e2e.rs), [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs) |

## Implementation Status

Cranelift, LLVM, WASM에 적용되어 있다. 0.1.0 동결 때 남았던 LLVM 실행 검증은 0.1.1에서 끝났다.

## Known Limitations

ID 그래프의 최대 메모리 사용량은 안정적으로 측정하지 못했다. [백로그](../../roadmap/backlog.md)

## Related Documents

[값 표현](../codegen/value-representation.md) · [ABI 하강](../codegen/abi-lowering.md) · [ADR-0006](../../adr/0006-common-value-layout.md) · [풀과 핸들](pool-and-handle.md)

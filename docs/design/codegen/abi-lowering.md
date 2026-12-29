---
title: ABI 하강
id: DESIGN-CG-002
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [DESIGN-CG-001, DESIGN-CG-003, DESIGN-CG-004, DESIGN-MEM-006, DESIGN-RT-001]
---

# ABI 하강

## Overview

함수 경계에서 값을 전달하는 규칙이다. Avocet 함수끼리의 내부 ABI, 모듈 간 심볼, C 함수 호출의 세 가지가 있다.

## Invariants

- 두 네이티브 백엔드가 만든 함수는 서로 호출할 수 있다.
- 내부 ABI와 C ABI를 섞지 않는다. C 함수는 C 호출 계획으로만 호출한다.
- C 집합체를 나누는 규칙은 `avocet-abi`에만 있다. 백엔드는 계획을 IR로 옮기기만 한다.
- 지원하지 않는 전달 방식은 다른 방식으로 바꾸지 않고 진단한다.

## Interfaces and Contracts

### 내부 호출

| [표현](value-representation.md) | 하강 |
| --- | --- |
| `Unit` | 전달하지 않음 |
| `Word` | 한 워드. `f32`와 `f64`는 부동소수점 레지스터 |
| `TwoWords` | 두 워드 |
| `Indirect` | 본문의 포인터 |

`mut` 매개변수는 값의 주소를 넘긴다. 소유권은 [Perceus](../memory/perceus.md)가 정한 매개변수 방식을 따른다.

필드·원소·맵 항목을 `mut` 인자로 넘기는 방식은 [CFG 하강](../../../crates/avocet-mir/src/cfg_builder.rs)이 정하며 백엔드는 다시 판단하지 않는다([실행 검증](../../../crates/avocet-cli/tests/language_mutable_place_arguments_e2e.rs)).

| 인자 | 전달 |
| --- | --- |
| 힙 값을 담은 필드·원소 | [`insert_make_unique`](../../../crates/avocet-mir/src/uniqueness.rs)가 경로의 컨테이너를 단독 소유로 만든 뒤 그 자리의 주소 |
| 스칼라 필드·원소 | 임시 변수에 읽어 그 주소를 넘기고, 호출 뒤 저장. 저장 폭이 매개변수보다 좁을 수 있다 |
| 맵을 거치는 자리 | 임시 변수에 읽어 넘기고, 호출 뒤 항목을 다시 읽어 그 자리만 고친 다음 맵에 쓴다. 한 항목의 두 필드를 함께 넘겨도 갱신이 모두 남는다 |

LLVM과 WASM은 힙 값의 주소를 `avocet.borrow_field`와 `avocet.borrow_index`로 계산한다.

### 두 워드 값

Cranelift는 `i128`로 전달한다. Windows x64에서 Cranelift는 이를 연속한 두 워드로 나누지만 LLVM의 `i128`은 주소로 넘기고 `xmm0`로 반환하므로, LLVM은 이 플랫폼에서 `{ i64, i64 }`를 쓴다. 다른 네이티브 타깃에서는 LLVM의 `i128`이 Cranelift와 같은 규칙을 따른다. WASM은 두 개의 `i64`로 나눈다.

### 모듈 심볼

작업 공간의 함수는 `avocet_mod_<모듈>_fn_<이름>`으로 내보내고 메서드는 `impl` 이름을 포함한다. 두 백엔드가 같은 이름과 내부 ABI를 쓰므로 모듈이나 함수 단위로 섞어 링크할 수 있다.

### C 호출

`avocet_abi::classify(target, params, ret)`가 `CallPlan`을 만든다.

| 타깃 | 집합체 인자 |
| --- | --- |
| Windows x64 | 1, 2, 4, 8바이트는 정수 하나. 나머지는 호출자가 소유한 복사본의 주소 |
| System V AMD64 | 16바이트 이하는 8바이트 단위로 정수와 부동소수점 분류. 레지스터가 부족하거나 더 크면 스택 |
| AArch64 AAPCS64 | 같은 부동소수점 1–4개는 `v` 레지스터, 16바이트 이하는 `x` 레지스터, 더 크면 복사본의 주소 |

각 인자는 직접 전달, 여러 조각으로 나누기, 주소 전달, 스택 복사 중 하나가 된다. 큰 반환값은 숨은 포인터로 받는다. 세부 조건은 [`avocet-abi`](../../../crates/avocet-abi/src/lib.rs)의 모듈 문서에 있다.

`c_layout` 구조체의 필드는 C 배치의 스택 버퍼로 옮긴 뒤 계획대로 전달한다. 반환값은 반대로 옮긴다.

## Error Handling and Edge Cases

비트필드, 공용체, 고정 길이 배열, 함수 포인터 필드가 있는 구조체는 값으로 전달할 수 없고 `E4001`로 필드를 밝힌다. 8바이트를 넘는 정렬은 다루지 않는다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| 세 C ABI의 분류 | `avocet-abi` 단위 테스트 |
| C 라이브러리 왕복 | [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs), [`llvm_c_structs_e2e.rs`](../../../crates/avocet-cli/tests/llvm_c_structs_e2e.rs) |
| 모듈을 섞은 링크 | [`llvm_workspace_records_e2e.rs`](../../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs) |

CI는 Windows x64, Linux x86-64, macOS에서 실행한다.

## Implementation Status

Cranelift([`jit_c_abi.rs`](../../../crates/avocet-codegen-cranelift/src/support/c_abi.rs))와 LLVM([`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs))에 구현되어 있다.

## Related Documents

[값 표현](value-representation.md) · [FFI](../runtime/ffi.md) · [LLVM Release](llvm.md)

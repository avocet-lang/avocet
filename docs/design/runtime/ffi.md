---
title: C와 Python FFI
id: DESIGN-RT-001
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-28
related: [RFC-0004, DESIGN-CG-002, DESIGN-CG-006, DESIGN-MEM-001, DESIGN-TOOL-001]
---

# C와 Python FFI

## Overview

C 헤더와 Python 스텁을 읽어 Avocet 시그니처로 투영하고 래퍼 없이 호출한다. 사용자에게 보이는 규칙은 [명세 7절](../../spec/avocet-spec.ko.md#7-제로-코스트-c--python-ffi)에 있고, 이 문서는 런타임이 지켜야 하는 규칙을 정한다.

## Invariants

- 외부 코드가 주소를 가진 객체는 옮기거나, 재사용하거나, 해제하지 않는다.
- 외부 코드에 넘기는 주소의 바이트에는 Avocet이 소유한 참조가 없다. 고정은 객체 자신의 바이트만 보존하기 때문이다([얕은 고정](#얕은-고정)).
- C가 `mut [T]`에 쓴 내용은 그 변수에만 보인다.
- 해제한 콜백을 C가 호출해도 해제된 코드를 실행하지 않는다.
- 트랩은 C 프레임을 거슬러 되감지 않는다.
- 보관 콜백은 만든 스레드에서만 실행한다.
- 지원하지 않는 C 선언은 추측해서 호출하지 않고 `check`가 이유를 보고한다.

## Algorithms

### 고정(pin)

호출 인자로 넘긴 힙 객체는 호출하는 동안 고정하고, `ffi.pin`은 `release()`까지 고정한다.

- 첫 고정은 [헤더](../memory/object-layout.md)의 `pinned` 비트로 표시하고, 중첩된 고정은 프로세스 전역 표에서 센다. 비동기 C I/O가 다른 스레드에서 끝날 수 있으므로 표는 잠금으로 보호한다.
- `ffi.pin`은 `avocet_pin_enter`로, `release()`는 `avocet_pin_exit`로 하강한다. 가드는 참조를 갖지 않는다. 객체는 아래 보류로 고정이 풀릴 때까지 유지된다.
- 고정된 동안 마지막 소유자가 사라지면 해제 경로(`avocet_drop_with_dtor`, [지연 해제](../memory/deferred-drop.md)의 직접 해제와 자식 넣기, 리스트 해제)와 관계없이 객체를 표에 맡긴다. 표에는 자식을 놓는 방법(소멸 함수, 지연 해제 스캐너, 리스트 원소의 해제 방법)을 함께 둔다. 마지막 고정 해제가 그 방법으로 자식을 놓고 지연 해제 목록을 비운 뒤 객체를 해제한다. 맡길 때 고정 비트를 표의 잠금 안에서 다시 읽으므로, 그 사이 다른 스레드에서 고정이 풀렸으면 맡기지 않고 바로 해제한다.
- 고정된 레코드·튜플을 고치거나 FBIP로 재사용할 때, 호출자가 유일한 소유자이면 바이트와 자식의 소유권을 새 객체로 옮기고 원래 객체는 자식 없이 표에 맡긴다(`avocet_cow_record`, `avocet_cow_bytes`, `avocet_drop_reuse_sized`). 외부 코드가 보는 바이트는 바뀌지 않는다. 다른 소유자가 있으면 보통의 [Copy-on-Write](../memory/copy-on-write.md)처럼 복사한다.
- 고정된 리스트를 Avocet에서 고치면 [Copy-on-Write](../memory/copy-on-write.md)로 새 리스트를 만들고, 이전 리스트를 버퍼와 함께 고정 해제까지 표에 맡긴다. LLVM은 `avocet_cow_list`가 원소를 옮기고, Cranelift는 원소의 참조를 늘려 복사한 뒤 원래 리스트를 놓는다. 고정된 리스트를 직접 받은 런타임 변경 함수(`avocet_list_set` 등)는 머리를 그대로 두고 버퍼만 새로 만든다.
- 고정이 지키는 것은 고정한 객체 자신의 메모리와 바이트다. 고정 중에 새 객체로 옮긴 자식이나 리스트 원소를 Avocet이 바꾸면, 밀려난 자식은 보통의 소유권 규칙대로 해제된다. 아래 [얕은 고정](#얕은-고정)의 조건을 따른다.

#### 얕은 고정

사용자 규칙은 [명세 7절의 얕은 고정](../../spec/avocet-spec.ko.md#7-제로-코스트-c--python-ffi)에 있다. 고정된 원본에 남은 자식 참조는 소유권이 없는 복사값이므로 런타임과 언어는 아래 조건을 지킨다.

- 보류한 원본은 자식을 놓지 않고 해제한다. 자식은 사본이 소유한다.
- Avocet 코드는 고정된 원본을 가드로 읽지 않는다. 가드의 메서드는 `release()`뿐이다. 가드로 값을 읽는 API는 아래 깊은 고정 없이 추가하지 않는다.
- 외부 코드에 힙 주소를 넘기는 경로는 Avocet이 소유한 참조를 담지 않는 바이트만 넘긴다. 지금 그런 경로는 `str` 인자와 `s.as_c_str()`, C 스칼라 리스트, 스칼라 리스트의 Python `memoryview`이고, 모두 조건을 만족한다. 구조체는 값으로 복사하고, `ffi.addr_of`는 지역 변수의 주소만 넘긴다.
- 상자 원소를 가진 리스트(`[str]`을 `const char **`로), 레코드의 주소, 상자 원소의 Python 버퍼처럼 자식 참조를 담은 바이트를 노출하는 기능을 추가하려면 둘 중 하나를 먼저 해야 한다. 첫째, `check`가 그 노출을 자기 완결적인 타입(C 스칼라, `c_layout` 구조체와 그 리스트)으로 제한한다. 둘째, 깊은 고정을 구현한다. 고정된 객체를 옮길 때 자식을 옮기지 않고 참조를 하나 더하며(레코드는 `heap_mask`, 리스트는 `avocet_list_dup_elems`와 같은 방법), 보류한 원본이 고정 해제 때 자기 몫의 자식 참조를 놓는다. 그러면 원본의 자식이 공유 상태가 되어 Avocet이 자식을 고칠 때도 보통의 쓰기 시 복사로 복사된다. 원본의 자식을 놓으려면 `avocet_cow_record`, `avocet_drop_reuse_sized`, 리스트 원소 변경 함수가 타입별 해제 방법을 받아야 하므로 두 백엔드의 생성 코드와 런타임 ABI가 함께 바뀐다.
- 고정 비트를 자식에 전파하는 방식은 쓰지 않는다. 고정할 때마다 하위 객체를 모두 순회해야 하고, 다른 값과 공유한 자식까지 고정되기 때문이다.

직접 C 호출의 `s.as_c_str()` 인자는 인자 평가 순서에 따라 `str` 소유권을 먼저 확보한다. 호출 직전에 그 문자열을 고정하고 NUL로 끝나는 바이트의 주소를 넘긴다. 호출이 돌아오면 고정을 해제하고 MIR의 소유권 규칙에 따라 참조를 회수한다. 같은 변수를 뒤쪽 인자에서 갱신해도 먼저 평가한 문자열이 C에 전달된다.

### 리스트

`const T *`는 `[T]`, `T *`는 `mut [T]`로 투영한다. `mut`는 호출 전에 리스트를 단독 소유로 만든다. 원소 타입이 C 타입과 정확히 같아야 하며, [Value Layout](../memory/value-layout.md)의 자연 크기 배치 덕분에 복사하지 않는다.

같은 변수를 한 C 호출의 읽기 인자(`const T *`, `const void *`, `const char *`)와 `mut` 인자(`T *`, `void *`, `char *`)에 함께 넘기면, [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)의 호출 하강은 일반 Avocet 호출과 같이 읽기 인자마다 임시 값을 만들어 별도의 참조를 확보한다. 이어서 `mut` 인자의 `make_unique`가 공유된 버퍼를 한 번 복사하므로, C는 읽기 인자에는 이전 버퍼의 주소를, `mut` 인자에는 복사된 새 버퍼의 주소를 받는다. 임시 값과 `mut` 변수는 모두 호출하는 동안 고정되고, 임시 값의 참조는 고정 해제 뒤에 한 번 해제된다. `mut` 인자와 겹치지 않는 호출에는 임시 값과 복사가 생기지 않는다.

### 구조체 값

[ABI 하강](../codegen/abi-lowering.md#c-호출)의 계획에 따라 C 배치로 옮겨 전달한다.

### 콜백

컴파일러는 콜백마다 C 시그니처의 트램펄린과, 인자 워드로 클로저를 실행하는 재생 함수를 만든다.

| 종류 | C가 받는 사용자 데이터 | 수명 |
| --- | --- | --- |
| 동기 콜백(함수 값을 직접 전달) | 클로저 | 호출이 끝날 때까지 |
| 보관 콜백(`ffi.callback`) | 런타임 표의 슬롯과 세대 | `release()`까지 |

보관 콜백이 호출되면 다음과 같이 처리한다.

1. 핸들의 슬롯과 세대를 확인한다. 해제된 핸들이면 `E3022`로 트랩한다.
2. 만든 스레드이면 바로 실행한다.
3. 다른 스레드이면 인자 워드를 복사해 만든 스레드의 큐에 넣는다. `ffi.poll_callbacks()`가 도착한 순서로 실행한다.
4. 반환값이 있으면 실행될 때까지 C 스레드를 막는다. 없으면 바로 돌아간다.

다른 스레드에서 직접 실행하지 않는 이유는 캡처한 값의 참조 카운트가 스레드 로컬이기 때문이다.

### Python

CPython은 실행할 때 열고 모든 호출에서 GIL을 잡는다. Python 예외는 `PyError`가 된다. `py.as_buffer`는 복사하지 않는 버퍼를 제공하고, Python 뷰가 열린 동안 리스트를 고정한다.

## Error Handling and Edge Cases

- 반환값이 있는 콜백을 기다리는 C 스레드를, 만든 스레드가 큐를 비우지 않고 기다리면 교착 상태가 된다.
- 콜백 안의 트랩은 실행 파일에서 종료 코드 101로 끝난다. JIT 테스트에서는 C 함수가 돌아온 뒤 보고한다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| 리스트와 구조체 | [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs) |
| 콜백과 스레드 | [`ffi_callbacks_e2e.rs`](../../../crates/avocet-cli/tests/ffi_callbacks_e2e.rs) |
| 정적 검사 | [`ffi_safety_tests.rs`](../../../crates/avocet-mir/tests/ffi_safety_tests.rs) |
| 고정된 리스트의 원소 타입별·형태별 변경 | [`pinned_lists.avo`](../../../tests/ffi_data/pinned_lists.avo)를 JIT, Debug, Release에서 비교하는 [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs) |
| 같은 리스트의 읽기·`mut` 동시 전달 | [`aliased_lists.avo`](../../../tests/ffi_data/aliased_lists.avo)를 JIT, Debug, Release에서 비교하는 [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs)와 [`ffi_safety_tests.rs`](../../../crates/avocet-mir/tests/ffi_safety_tests.rs) |
| 고정 중 해제·재사용·변경 | 런타임 [`rt_pin_release_tests.rs`](../../../runtime/avocet-rt/tests/rt_pin_release_tests.rs), 두 백엔드 [`memory_pinned_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_pinned_release_e2e.rs)([`pinned_release.avo`](../../../tests/llvm_values/pinned_release.avo)), ASAN·LSan [`verify-map-asan.py`](../../../tools/verify-map-asan.py) |
| Python | [`ffi_py_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ffi_py_tests.rs) |

## Implementation Status

투영은 [`avocet-ffi`](../../../crates/avocet-ffi/README.md), 실행은 런타임의 [`pin.rs`](../../../runtime/avocet-rt/src/pin.rs)와 [`callback.rs`](../../../runtime/avocet-rt/src/callback.rs)에 있다. 두 네이티브 백엔드가 같은 런타임을 사용한다.

## Known Limitations

- 가변 인자 함수, C++ ABI, 공용체와 비트필드의 값 전달을 지원하지 않는다.
- 콜백은 구조체 값이나 `uint64_t`, `size_t`를 주고받을 수 없다.
- 헤더의 조건부 컴파일(`#ifdef`)을 평가하지 않는다.
- Python 호출은 위치 인자만 지원한다.
- 고정한 맵과 풀은 고정 중에 Avocet이 고치면 제자리에서 고친다(`avocet_map_cow_owned_v1`, `avocet_arena_cow_owned_v1`). 외부에 주소를 노출하지 않으므로([얕은 고정](#얕은-고정)) 주소만 유지하며, [명세 7절](../../spec/avocet-spec.ko.md#7-제로-코스트-c--python-ffi)의 고정 규칙 (2)가 이를 허용한다. 마지막 소유자가 사라지면 다른 객체처럼 보류한다.
- 깊은 고정을 지원하지 않는다. 그래서 자식 참조를 담은 바이트(`[str]`을 `const char **`로, 레코드의 주소)를 외부에 노출할 수 없다. 노출 기능을 추가할 때의 선행 조건은 [얕은 고정](#얕은-고정)에 있다.
- 해제한 보관 콜백의 트랩 정보를 지우지 않아, 콜백을 매우 많이 만들면 표가 커진다. [기술 부채](../../roadmap/technical-debt.md)

## Related Documents

[RFC-0004](../../rfcs/0004-zero-cost-ffi.md) · [패키지 관리자](../tooling/package-manager.md) · [함수 값](../codegen/function-values.md)

---
title: C와 Python FFI
id: DESIGN-RT-001
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [RFC-0004, DESIGN-CG-002, DESIGN-CG-006, DESIGN-MEM-001, DESIGN-TOOL-001]
---

# C와 Python FFI

## Overview

C 헤더와 Python 스텁을 읽어 Avocet 시그니처로 투영하고 래퍼 없이 호출한다. 사용자에게 보이는 규칙은 [명세 7절](../../spec/avocet-spec.ko.md#7-제로-코스트-c--python-ffi)에 있고, 이 문서는 런타임이 지켜야 하는 규칙을 정한다.

## Invariants

- 외부 코드가 주소를 가진 객체는 옮기거나, 재사용하거나, 해제하지 않는다.
- C가 `mut [T]`에 쓴 내용은 그 변수에만 보인다.
- 해제한 콜백을 C가 호출해도 해제된 코드를 실행하지 않는다.
- 트랩은 C 프레임을 거슬러 되감지 않는다.
- 보관 콜백은 만든 스레드에서만 실행한다.
- 지원하지 않는 C 선언은 추측해서 호출하지 않고 `check`가 이유를 보고한다.

## Algorithms

### 고정(pin)

호출 인자로 넘긴 힙 객체는 호출하는 동안 고정하고, `ffi.pin`은 `release()`까지 고정한다.

- 첫 고정은 [헤더](../memory/object-layout.md)의 `pinned` 비트로 표시하고, 중첩된 고정은 프로세스 전역 표에서 센다. 비동기 C I/O가 다른 스레드에서 끝날 수 있으므로 표는 잠금으로 보호한다.
- 고정된 동안 마지막 소유자가 사라지면 객체를 표에 맡기고 마지막 고정 해제 때 해제한다.
- 고정된 리스트를 Avocet에서 고치면 [Copy-on-Write](../memory/copy-on-write.md)로 새 버퍼를 만들고 이전 버퍼를 고정 해제까지 유지한다.

직접 C 호출의 `s.as_c_str()` 인자는 인자 평가 순서에 따라 `str` 소유권을 먼저 확보한다. 호출 직전에 그 문자열을 고정하고 NUL로 끝나는 바이트의 주소를 넘긴다. 호출이 돌아오면 고정을 해제하고 MIR의 소유권 규칙에 따라 참조를 회수한다. 같은 변수를 뒤쪽 인자에서 갱신해도 먼저 평가한 문자열이 C에 전달된다.

### 리스트

`const T *`는 `[T]`, `T *`는 `mut [T]`로 투영한다. `mut`는 호출 전에 리스트를 단독 소유로 만든다. 원소 타입이 C 타입과 정확히 같아야 하며, [Value Layout](../memory/value-layout.md)의 자연 크기 배치 덕분에 복사하지 않는다.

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
| 리스트와 구조체 | [`week91_ffi_data_e2e.rs`](../../../crates/avocet-cli/tests/week91_ffi_data_e2e.rs) |
| 콜백과 스레드 | [`week92_ffi_callbacks_e2e.rs`](../../../crates/avocet-cli/tests/week92_ffi_callbacks_e2e.rs) |
| 정적 검사 | [`ffi_safety_tests.rs`](../../../crates/avocet-mir/tests/ffi_safety_tests.rs) |
| Python | [`ffi_py_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ffi_py_tests.rs) |

## Implementation Status

투영은 [`avocet-ffi`](../../../crates/avocet-ffi/README.md), 실행은 런타임의 [`pin.rs`](../../../runtime/avocet-rt/src/pin.rs)와 [`callback.rs`](../../../runtime/avocet-rt/src/callback.rs)에 있다. 두 네이티브 백엔드가 같은 런타임을 사용한다.

## Known Limitations

- 가변 인자 함수, C++ ABI, 공용체와 비트필드의 값 전달을 지원하지 않는다.
- 콜백은 구조체 값이나 `uint64_t`, `size_t`를 주고받을 수 없다.
- 헤더의 조건부 컴파일(`#ifdef`)을 평가하지 않는다.
- Python 호출은 위치 인자만 지원한다.
- 해제한 보관 콜백의 트랩 정보를 지우지 않아, 콜백을 매우 많이 만들면 표가 커진다. [기술 부채](../../roadmap/technical-debt.md)

## Related Documents

[RFC-0004](../../rfcs/0004-zero-cost-ffi.md) · [패키지 관리자](../tooling/package-manager.md) · [함수 값](../codegen/function-values.md)

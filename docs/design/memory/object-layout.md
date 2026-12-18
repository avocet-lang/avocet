---
title: 힙 객체 배치
id: DESIGN-MEM-001
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-18
related: [ARCH-MEM-001, DESIGN-MEM-006, DESIGN-RT-001, RFC-0001]
---

# 힙 객체 배치

## Overview

힙 객체는 8바이트 헤더와 본문으로 이루어진다. 포인터 값은 본문의 시작을 가리키고, 헤더는 항상 그 앞 8바이트에 있다.

## Data Structures

### 헤더

| 비트 | 이름 | 의미 |
| --- | --- | --- |
| 0–59 | `ref_count` | 소유자 수에서 1을 뺀 값. `0`은 단독 소유다. |
| 60–61 | `kind` | `00` 스레드 로컬, `01` 원자적 공유, `10` 정적 상수, `11` 예약 |
| 62 | `pinned` | 외부 코드가 본문의 주소를 가지고 있다. |
| 63 | `debug_invariant` | 디버그 검사용 |

정렬이 8을 넘으면 헤더 앞에 채움을 두어 헤더와 본문의 관계를 유지한다.

### 본문

| 종류 | 본문 |
| --- | --- |
| 문자열 | `len: u64`, UTF-8 바이트, NUL 1바이트. 네이티브 힙 문자열은 NUL 뒤에 여유 공간을 가질 수 있다. 정적 리터럴은 NUL까지 저장한다. |
| 리스트 | 고정 크기 머리와 별도 원소 버퍼. 원소 간격은 [Value Layout](value-layout.md)이 정한다. |
| 레코드, 튜플 | [Value Layout](value-layout.md)의 필드 오프셋 |
| enum, 옵션, `Result` | `tag: i64`와 payload 슬롯. `Id<T>?`는 객체를 만들지 않는다([풀과 핸들](pool-and-handle.md)). |

## Invariants

- 본문 포인터 − 8은 언제나 유효한 헤더다. 정적 상수와 힙에 있는 값 모두 해당한다.
- 헤더 전체가 `0`이면 단독 소유이고, 스레드 로컬이며, 고정되지 않았다. 제자리에서 고칠 수 있는 유일한 상태다. 다른 비트가 하나라도 있으면 복사 경로로 간다.
- `kind`는 `00`에서 `01`로만 바뀐다.
- 정적 상수의 헤더에는 쓰지 않는다.
- 네이티브 힙 문자열의 UTF-8 용량은 길이 이상인 최소 2의 거듭제곱이다. 거듭제곱이 `isize::MAX / 2`를 넘으면 정확한 길이를 용량으로 사용한다. 할당·해제에 같은 계산을 적용하고, 제자리 연결은 계산된 용량이 그대로인 길이까지 허용한다. 여유 용량은 일반 힙 문자열에도 적용되며, 거듭제곱으로 반올림한 용량은 빈 문자열을 제외하면 길이의 두 배 미만이다.
- `as_c_str()`는 길이 워드 바로 뒤의 바이트 주소를 반환한다. NUL과 여유 공간은 `len` 및 문자열 값에 포함되지 않는다. 연결이 끝날 때마다 새 길이 위치에 NUL을 쓴다.
- 이 배치는 런타임, Cranelift, LLVM이 각자 읽고 쓰므로 세 곳이 함께 바뀌어야 한다.

## Testing and Verification

헤더와 할당은 [`runtime/avocet-rt/tests`](../../../runtime/avocet-rt/tests)의 `rt_header_and_alloc_tests`가 일반 빌드와 TSAN에서 검사한다.

## Implementation Status

[`header.rs`](../../../runtime/avocet-rt/src/header.rs), [`alloc.rs`](../../../runtime/avocet-rt/src/alloc.rs), [`collections.rs`](../../../runtime/avocet-rt/src/collections.rs)에 구현되어 있다. WASM은 단일 스레드이며 자체 방출기로 같은 개념을 구현한다.

## Related Documents

[Perceus](perceus.md) · [Copy-on-Write](copy-on-write.md) · [FFI](../runtime/ffi.md)

---
title: WebAssembly 백엔드
id: DESIGN-CG-005
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-16
related: [ARCH-COMP-001, ARCH-RT-001, DESIGN-CG-001, DESIGN-MEM-006]
---

# WebAssembly 백엔드

## Overview

`--target wasm32-wasip2`는 LLVM 없이 자체 인코더로 세 파일을 만든다.

| 산출물 | 내용 |
| --- | --- |
| `.wasm` | 코어 모듈 |
| `.component.wasm` | WASI Preview 2 컴포넌트 |
| `.wit` | 공개 함수의 인터페이스 정의 |

## Invariants

- 참조 카운팅은 단일 스레드용이며 원자적 명령을 쓰지 않는다.
- 게스트 내부의 값 배치와 WIT의 선형 메모리 배치는 별개다. 경계의 어댑터만 둘을 변환한다.
- 구현하지 않은 연산은 빌드에서 실패한다. 실행 중 실패하는 코드를 만들지 않는다.
- 두 워드 값은 `i64` 두 개로 나눈다.

## Interfaces and Contracts

- 공개 함수는 스칼라, 문자열, 리스트, 튜플, 레코드, enum, 옵션, `Result`를 주고받을 수 있다. `mut` 매개변수의 변경 결과는 WIT 반환값에 들어간다.
- 맵, 함수 값, 제네릭 명명 타입, 값으로 쓰는 `()`는 컴포넌트 인터페이스로 내보낼 수 없다.
- 매개변수와 반환값이 없는 `main`은 `wasi:cli/run`으로 실행한다.
- 파일, 경로, 시간은 [`avocet-wasi`](../../../runtime/avocet-wasi) 컴포넌트를 비공개로 포함해 구현한다. 이 기능을 쓰면 코어 모듈만으로는 실행할 수 없다.
- 파일 접근은 호스트가 열어 준 디렉터리로 제한된다.

시스템 런타임을 다시 만드는 명령은 [크레이트 문서](../../../crates/avocet-codegen-mlir/README.md#webassembly와-wasi)에 있다.

## Testing and Verification

[`wasm_cli_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)가 Wasmtime에서 실행하고, 공개 예제의 결과를 네이티브와 비교한다. CI는 `AVOCET_REQUIRE_WASMTIME=1`로 건너뛰지 못하게 한다.

## Implementation Status

위 인터페이스가 구현되어 있다. 지원 범위는 [타깃 지원표](../../reference/target-support.md)에 있다.

## Known Limitations

- `requires`를 최적화 가정으로만 다뤄 실행 중에 검사하지 않는다.
- 64비트보다 좁은 정수의 오버플로를 검사하지 않고 값을 순환시킨다.
- 트랩은 `unreachable`이며 진단 코드와 위치를 전달하지 않는다.
- `?` 전파, `defer`, 전역 `const`, 맵, 트레이트 메서드 호출, `old(...)`, `invariant`, 대부분의 문자열 메서드를 하강하지 못한다.

앞의 세 항목은 네이티브와 동작이 달라 [기술 부채](../../roadmap/technical-debt.md)로 관리한다.

함수 값, 서브프로세스, 네트워크, 비동기 파일 I/O, C·Python FFI도 지원하지 않는다. 함수 값은 만들거나 호출하는 위치마다 `E4017`을 보고한다. 리스트 고차 메서드의 람다는 반복문으로 펼쳐지므로 사용할 수 있다.

## Related Documents

[값 표현](value-representation.md) · [런타임 구조](../../architecture/runtime.md)

---
title: WebAssembly 백엔드
id: DESIGN-CG-005
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-25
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
- 게스트 내부의 값 배치와 WIT의 선형 메모리 배치는 별개다. 경계의 어댑터만 둘을 변환하며, 게스트 쪽 배치는 [`ValueLayouts`](../memory/value-layout.md)에서 얻는다.
- 크기와 필드 오프셋은 MLIR 하강이 붙인 속성만 쓴다. 속성이 없으면 추정하지 않고 빌드 오류로 끝낸다.
- 구현하지 않은 연산은 빌드에서 실패한다. 실행 중 실패하는 코드를 만들지 않는다.
- 두 워드 값은 `i64` 두 개로 나눈다.
- 소유권 규약은 네이티브와 같다. `Some`·`Ok`·`Err`는 인자를 소유하고, 사용자 Enum 생성자는 인자를 빌리므로 저장하는 heap payload를 retain한다. 메모리를 해제하지 않아도 재사용(FBIP)과 COW가 참조 횟수로 판단하므로, retain을 빠뜨리면 살아 있는 payload를 덮어쓴다.
- 메모리의 `i8`·`i16`은 부호 없이 읽힌다. 반환 슬롯을 포함해 부호 있는 타입의 슬롯은 읽은 뒤 부호를 복구한다.
- generic Record의 field 타입은 타입 인자를 대입한 인스턴스 타입이다.
- 크기가 0인 원소(`()`)는 리스트 리터럴에서도 저장하지 않는다([값 배치](../memory/value-layout.md)). 값은 `i64` 0이지만 간격이 1바이트라, 저장하면 버퍼 끝을 넘어 선형 메모리 끝에서 trap이 난다. [실행 검증](../../../tests/llvm_values/zero_sized_list_literals.avo)
- 주소가 스칼라 `memref.load`·`memref.store` 밖으로 나가지 않는 0차원 `memref.alloca` 슬롯은 WASM 로컬로 둔다. 호출 인자, 분기·`yield` 값, 반환값, 커널 캡처로 쓰이거나 다른 슬롯에 저장되는 슬롯만 선형 메모리에 할당한다. `i1`·`i8`·`i16` 슬롯은 저장할 때 메모리 저장과 같은 폭으로 잘라 읽는 값이 같게 한다. [`register_scalar_slots`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)
- 검사된 정수 곱셈은 넘침 조건을 분기 없이 계산한 뒤 트랩 분기 하나만 둔다. 중첩 분기로 나누면 Wasmtime이 분기마다 피연산자를 다시 계산했다.
- `i32` 워드는 `i32`와 `u32`를 구별하지 않는다. MLIR 하강은 RFC-0022 시프트(`avocet.checked_shift`), `clamp`(`avocet.checked_clamp`), `print` 인자, `i64`·`u64`·`f32`·`f64` 변환의 좁은 정수를 선언된 부호로 `i64`까지 넓히고, 결과를 다시 선언 폭으로 좁힌다. 시프트 횟수는 부호 없는 64비트 값으로 `width`와 비교하므로 음수 횟수도 `E3024`가 되며, 검사가 시프트보다 먼저 실행되어 WASM의 횟수 마스킹이 적용되지 않는다. 실수에서 정수로의 변환은 네이티브와 같이 `i64`로 포화하고, `u64` 변환은 `i64`와 같은 비트로 범위 검사 없이 변환한다. [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs), [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)

## Interfaces and Contracts

- `avocet check --target wasm32-wasip2`는 `wasm_target_diagnostics`와 [`check_wasm_component`](../../../crates/avocet-codegen-mlir/src/lib.rs)(표준 라이브러리 가용성, WIT 생성·검증, MLIR 하강, 코어·컴포넌트 인코딩)를 실행해 `.wasm`·`.wit` 파일을 쓰지 않고 빌드 전에 `E4017`(human·AI-JSON)로 진단한다.
- 공개 함수는 스칼라, 문자열, 리스트, 튜플, 레코드, enum, 옵션, `Result`를 주고받을 수 있다. `mut` 매개변수의 변경 결과는 WIT 반환값에 들어간다.
- 맵, 함수 값, 제네릭 명명 타입, 값으로 쓰는 `()`는 컴포넌트 인터페이스로 내보낼 수 없다.
- 매개변수와 반환값이 없는 `main`은 `wasi:cli/run`으로 실행한다.
- 파일, 경로, 시간은 [`avocet-wasi`](../../../runtime/avocet-wasi) 컴포넌트를 비공개로 포함해 구현한다. 이 기능을 쓰면 코어 모듈만으로는 실행할 수 없다.
- 파일 접근은 호스트가 열어 준 디렉터리로 제한된다.

시스템 런타임을 다시 만드는 명령은 [크레이트 문서](../../../crates/avocet-codegen-mlir/README.md#webassembly와-wasi)에 있다.

## Testing and Verification

[`wasm_cli_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)가 Wasmtime에서 실행하고, 공개 예제의 결과를 네이티브와 비교한다. [`check_target_e2e.rs`](../../../crates/avocet-cli/tests/check_target_e2e.rs)는 단일 파일·다중 패키지 워크스페이스에서 `avocet check --target wasm32-wasip2`의 사전 진단(`E4017` human·AI-JSON, span 일치, 산출물 미생성)과 네이티브 교차 타깃 선택을 검사한다. RFC-0022 수치 행렬 [`numeric_contract.avo`](../../../tests/wasm/numeric_contract.avo)의 출력과 `E3020`·`E3021`·`E3024`·`E3025` 트랩 코드는 JIT와 같아야 하며, WASM이 형식화하지 못하는 값은 빌드 오류여야 한다. CI는 `AVOCET_REQUIRE_WASMTIME=1`로 건너뛰지 못하게 한다. 슬롯을 로컬로 둘지 정하는 규칙과 오프셋 속성이 없는 필드 접근의 거부는 `wasm_emit.rs`의 단위 테스트가 검사한다. 한 워드보다 좁은 필드가 컴포넌트 경계를 넘는 값은 [`multiword_boxes_closures_e2e.rs`](../../../crates/avocet-cli/tests/multiword_boxes_closures_e2e.rs)가 Node.js에서 검사한다. Enum 생성자의 retain은 [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)가, 반환된 좁은 정수·generic Record field·`()` 인자는 [`lang6_scalar_variant_eq_e2e.rs`](../../../crates/avocet-cli/tests/lang6_scalar_variant_eq_e2e.rs)가 검사한다.

## Implementation Status

위 인터페이스가 구현되어 있다. 지원 범위는 [타깃 지원표](../../reference/target-support.md)에 있다.

## Known Limitations

- [ADR-0009](../../adr/0009-list-index-out-of-bounds.md)와 [ADR-0014](../../adr/0014-list-index-write-bounds.md)의 리스트 읽기·쓰기 실패는 코어 모듈 내부의 `E3023: index_out_of_bounds` 함수에서 종료한다. 호스트는 트랩 직후 `avocet.trap.code` 전역의 3023과 `E3023.index_out_of_bounds.` 뒤에 `index`, `len`, `line`, `col`을 붙인 전역을 읽을 수 있다. 앞의 두 값은 i64, 뒤의 두 값은 i32다. 이는 코어 인스턴스의 마지막 진단 정보로 WIT 공개 API에는 포함하지 않는다. [실행 테스트](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)
- COR-1에서는 `requires`의 가정 앞에 실제 검사 연산을 추가하고, 좁은 정수 산술의 확장된 결과를 저장 전에 검사한다. 트랩은 호스트 입출력 의존성을 추가하지 않는 `E3012`, `E3021`, 정수 나눗셈 `E3020` 이름의 함수로 하강한다. RFC-0022의 `E3024`(`invalid_shift_count`)와 `E3025`(`invalid_clamp_bounds`)도 같은 방식이며, 네이티브 진단의 타입·폭·횟수·경계 필드는 전달하지 않는다. 호스트가 함수 이름을 표시하는 backtrace에서 코드를 확인할 수 있다. 소스 위치 및 AI-JSON 전달과 다른 트랩의 진단 통일은 별도 과제다. Wasmtime CLI와 네이티브의 필수 비교 테스트 전에는 COR-1을 완료로 판정하지 않는다.
- `?` 전파, `defer`, 전역 `const`, 맵, 트레이트 메서드 호출, `old(...)`, `invariant`, 대부분의 문자열 메서드를 하강하지 못한다.
- `f32`·`f64`·`u64` 값의 출력과 보간, `to_fixed`, 실수 `to_str`는 런타임 형식화 함수가 없어 빌드에서 거부한다.
- 리스트 `pop`, `insert`, `remove`, `clear`는 방출 전에 호출 위치에서 `E4017`로 진단한다.
- 공개 이름이 WIT의 kebab-case로 바뀐 뒤 겹치면(`struct Part`와 `fn part` 등) 소스 위치가 없는 오류로 빌드가 실패한다. 재현 코드와 진단 정책은 [백로그](../../roadmap/backlog.md#결함)에 있다.

COR-1의 필수 비교 테스트 결과는 [Wasmtime 검증 보고서](../../reports/release-validation/0.1.2-w3-wasmtime-verification.md)에 기록한다. 나머지 네이티브 동작 차이는 [기술 부채](../../roadmap/technical-debt.md)로 관리한다.

함수 값, 서브프로세스, 네트워크, 비동기 파일 I/O, C·Python FFI도 지원하지 않는다. 함수 값은 만들거나 호출하는 위치마다 `E4017`을 보고한다. 리스트 고차 메서드의 람다는 반복문으로 펼쳐지므로 사용할 수 있다.

## Related Documents

[값 표현](value-representation.md) · [런타임 구조](../../architecture/runtime.md)

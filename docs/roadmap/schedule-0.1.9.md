# 0.1.9 주간 일정 — 패키지 C 커널의 텐서 접근과 표준 라이브러리 선언

## Objective

[RFC-0031](../rfcs/0031-native-tensor-abi.md)의 1단계를 구현해 패키지의 C 공유 라이브러리가 `std.tensor`의 CPU 버퍼를 복사 없이 읽고 쓸 수 있게 한다. patch 범위와 완료 조건은 [0.1 마일스톤](milestone-0.1.md#019--패키지-c-커널의-텐서-접근)에 둔다.

[RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)의 1단계도 구현해 `stdlib/std/`의 `.avo` 선언을 표준 라이브러리의 시그니처와 타입의 원본으로 만든다.

RFC-0031의 2단계(`parallel_for`)와 3단계(CUDA)는 계산용 스레드 풀과 장치 스트림의 RFC가 먼저 필요하므로 포함하지 않는다. RFC-0026의 2단계(Avocet 본문 컴파일)와 3단계(기존 함수의 이전)는 1단계의 검증이 끝난 뒤 [따로 승인한다](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#이행).

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0031](../rfcs/0031-native-tensor-abi.md) · [RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md) · [리스트 FFI 결함](../hotfix/completed/2026-12-28-ffi-list-argument-aliasing.md) · [헤더 조건부 컴파일 결함](../hotfix/completed/2026-12-28-c-header-conditionals.md)
- [FFI 설계](../design/runtime/ffi.md) · [ABI 하강](../design/codegen/abi-lowering.md) · [Copy-on-Write](../design/memory/copy-on-write.md) · [`std.tensor`](../../stdlib/std/tensor.md)
- [언어 명세](../spec/avocet-spec.ko.md#71-c-ffi-use-c) · [진단 레퍼런스](../reference/diagnostics.md) · [타깃 지원](../reference/target-support.md)
- [릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

### 선행 작업

| 작업 | 먼저 끝나야 하는 작업 | 이유 |
| --- | --- | --- |
| w2 이후 | w1의 RFC-0031 승인 | 대여와 투영의 계약을 확정해야 한다. w1의 결함 수정은 승인을 기다리지 않는다. |
| w3의 헤더 배포 | w1의 헤더 조건부 컴파일 수정 | 지금 스캐너는 `dlpack.h` 뒤의 선언을 읽지 못한다. |
| w3의 배포 패키지 스모크 | [0.1.8-w13](schedule-0.1.8.md#018-w13--일반-ci의-배포-패키지-스모크-tool-3)(TOOL-3) | 배포 패키지의 헤더를 일반 CI에서 검사한다. |
| w4의 C 구조체 필드 읽기 | w1의 헤더 조건부 컴파일 수정 | 잘못 고른 구조체 배치로는 결과를 검증할 수 없다. |
| w4의 텐서 대여 | w2, w3 | 백엔드가 런타임의 대여 함수와 투영된 시그니처를 쓴다. |
| w7~w8 | w6의 RFC-0026 승인 | 선언 문법과 호환성 결정을 확정해야 한다. w6의 조사는 승인을 기다리지 않는다. |
| w7의 `invariant`가 있는 내장 구조체 | WASM의 `invariant` 검사 | RFC-0026은 이 검사가 없는 타깃의 보장을 완료로 처리하지 않는다. |
| w9의 Windows 배포 패키지 검증 | [0.1.8-w11](schedule-0.1.8.md#018-w11--rust-없는-windows-네이티브-빌드-tool-5)(TOOL-5) | Rust가 없는 환경에서 빌드한다. |

w6~w8은 w2~w4와 독립적이다. w2의 `tensor.zeros`와 `is_exported`는 w7을 먼저 끝내면 `.avo` 선언에만 시그니처를 쓴다.

w4의 재귀 `enum`과 w5의 `std.par` 수정은 텐서 접근과 독립적이므로 먼저 진행해도 된다. [0.1.8](schedule-0.1.8.md)의 C 소스 빌드는 w3의 빌드 키 항목에만 필요하다.

### 작업 순서

주차는 작업 순서이며 달력 날짜는 착수할 때 정한다. `ffi_tensors_e2e`는 이 patch에서 새로 만드는 CLI 테스트다. C 공유 라이브러리를 직접 빌드해 사용하며, 별도 표시가 없으면 Windows와 Linux에서 모두 실행한다.

### 0.1.9-w1 — FFI 결함 수정과 설계 확정 (FFI-10, FFI-13)

- [x] C 호출의 읽기 인자가 같은 호출의 `mut` 갱신을 보지 않게 고치고 [hotfix 계획](../hotfix/completed/2026-12-28-ffi-list-argument-aliasing.md)의 완료 조건을 통과한다.
- [x] `use c`가 헤더의 조건부 컴파일을 평가하게 고치고 [hotfix 계획](../hotfix/completed/2026-12-28-c-header-conditionals.md)의 완료 조건을 통과한다. 실제 `dlpack.h`를 읽는 회귀 테스트를 포함한다.
- [ ] RFC-0031을 승인하고 결정 이유를 ADR에 남긴다. 승인하지 않으면 이후 주차를 시작하지 않는다. 위의 두 결함은 승인과 관계없이 고친다.
- [ ] FFI 설계에 텐서 대여, 단독 소유 판정, `to_dlpack`과의 관계를 반영한다.
- [ ] 영문·한국어 명세에 텐서 인자의 규칙을 쓰고, 구현하기 전까지 미구현으로 표시한다.
  - 검증: `cargo nextest run -p avocet-ffi -p avocet-hir`; `cargo nextest run -p avocet-cli --test ffi_lists_and_structs_e2e`; `python tools/check-docs.py`

### 0.1.9-w2 — 런타임의 대여와 텐서 API (FFI-11, FFI-12)

- [ ] 저장소의 대여 수와 읽기·쓰기 대여를 구현한다. 대여 중인 저장소의 `to_dlpack`은 `Err`를 반환한다.
- [ ] 쓰기 대여는 단독 소유한 저장소를 제자리에서 쓰고, 공유하거나 DLPack으로 가져온 저장소는 복사한다.
- [ ] `tensor.zeros`와 `is_exported`를 JIT, Debug, Release에 추가하고 심볼 인덱스와 `std.tensor` 문서를 갱신한다.
- [ ] `f32` 400만 개의 출력 텐서를 만드는 시간을 리스트와 `from_list`를 쓰는 방법과 비교해 보고서에 남긴다.
  - 검증: `cargo nextest run -p avocet-rt`; 여러 스레드에서 대여와 `to_dlpack`을 겹치는 런타임 테스트

### 0.1.9-w3 — 매개변수 투영과 헤더 배포 (FFI-13)

- [ ] `const DLTensor *`와 `DLTensor *` 매개변수를 `Tensor<T>`와 `mut Tensor<T>`로 투영한다. 배치가 다른 `DLTensor`와 잘못된 `mut` 인자는 `check`가 진단한다.
- [ ] `ffi.Ptr<DLTensor>?`를 넘기는 기존 호출이 그대로 동작한다.
- [ ] `avocet_native.h`와 `dlpack.h`를 툴체인에 넣고 `use c`가 추가 옵션 없이 찾는다. 배포 아카이브에도 포함한다.
- [ ] [C 소스 빌드](../design/tooling/native-build.md)가 [배포한 툴체인 헤더](../rfcs/0031-native-tensor-abi.md#헤더-배포)를 도구 체인 헤더로 허용하고 내용을 빌드 키에 넣는다.
- [ ] MCP의 `avocet_query_symbol`이 투영된 시그니처를 반환한다.
  - 검증: `cargo nextest run -p avocet-ffi -p avocet-hir -p avocet-mcp`; 배포 패키지 스모크에서 `use c "avocet_native.h"`의 `check`. 텐서를 넘기는 실행은 w4 뒤에 w9에서 확인한다.

### 0.1.9-w4 — MIR과 네이티브 백엔드 (FFI-14)

- [ ] 공통 MIR이 C 호출 앞뒤에 대여의 시작과 끝을 넣고, Cranelift와 LLVM이 이를 같은 런타임 호출로 하강한다.
- [ ] 같은 변수를 `mut`과 읽기 인자로 넘기면 읽기 인자가 이전 값을 유지한다.
- [ ] 이미 넘긴 텐서와 CUDA 텐서는 C를 호출하지 않고 `E3027`로 트랩한다.
- [ ] LLVM Release가 Cranelift 전환 없이 텐서를 넘기는 함수를 컴파일한다. WASM 대상은 기존 진단을 유지한다.
- [x] LLVM Release가 C 구조체 포인터의 필드 읽기를 하강하게 하고 [hotfix 계획](../hotfix/completed/2026-12-28-llvm-c-struct-field-read.md)의 완료 조건을 통과한다. 텐서 대여와 독립적이며, 필드 배치가 정확하도록 w1의 헤더 수정 뒤에 한다.
- [x] LLVM Release가 재귀 `enum`을 만들고 해제하게 하고 [hotfix 계획](../hotfix/completed/2026-12-28-llvm-recursive-enum.md)의 완료 조건을 통과한다.
  - 검증: `cargo nextest run -p avocet-codegen-mlir`; `cargo nextest run -p avocet-cli --test ffi_tensors_e2e --test ffi_lists_and_structs_e2e --test llvm_values_and_traps_e2e`

### 0.1.9-w5 — `std.par` 커널의 함수 호출

- [x] `map`, `zip_map`, `reduce` 커널에서 부동소수점 `min`·`max`, `clamp`, 비재귀 사용자 함수 호출이 두 네이티브 백엔드로 빌드되게 한다.
- [x] 지원하지 않는 커널 호출은 빌드가 아니라 `check`에서 진단한다.
- [x] [hotfix 계획](../hotfix/completed/2026-12-28-par-kernel-calls.md)의 경계 조건과 성능 비교를 포함한 완료 조건을 통과한다.
  - 검증: `cargo nextest run -p avocet-cli --test compute_llvm_std_par_e2e --test cli_check_build_parity_e2e`; `scale_add`와 `dot_reduce` 전후 비교

### 0.1.9-w6 — 표준 라이브러리 선언의 조사와 승인 (STD-2)

- [x] 공개 API, 계약, 지원 타깃, 내장 생성 경로를 조사하고 선언과 실제 동작의 차이와 호환성 결정을 기록한다.
- [x] RFC-0026을 승인하고 결정 이유를 ADR에 남긴다. 승인하지 않으면 w7과 w8을 시작하지 않는다.
- [x] 설계 문서를 만들고, `extern fn`의 연결과 `extern struct`를 영문·한국어 명세와 문법에 쓴다.
  - 검증: 조사 결과와 [API 계약 집계](../reports/stdlib-api-coverage.md)의 대조; `python tools/check-docs.py`

### 0.1.9-w7 — 선언과 내장 구현의 연결 (STD-3)

- [x] `extern struct`를 파서와 포매터에 추가하고, 사용자 코드의 선언과 리터럴 생성, 필드 대입을 `check`에서 거부한다.
- [x] `extern fn`과 `extern struct`를 내장 구현에 연결하고 ABI, 배치, 소유권의 불일치를 거부한다.
- [x] `cargo xtask std`의 `check`, `test`, `verify-bindings`를 추가하고 일반 CI에서 실행한다.
  - 검증: 구현 누락과 ABI·배치 불일치가 실패하는 테스트; 기존 표준 라이브러리 회귀를 JIT, Debug, LLVM Release, WASI에서 실행

### 0.1.9-w8 — 계약 검사와 중복 제거 (STD-4, STD-5)

- [x] 연결된 함수의 `requires`와 `ensures`를 지원하는 모든 백엔드에서 검사한다.
- [x] 빠진 선언을 추가하고 중복 정의와 선언 없는 노출을 없앤다. 이름이 `std`인 패키지를 거부한다.
- [x] `avocet doc --stdlib`, LSP, MCP가 같은 선언을 쓰게 하고 [기술 부채](technical-debt.md)의 해당 항목을 지운다.
- [x] 단계별 [성능 기준](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#성능)에 맞는지 재고 보고서에 남긴다.
  - 검증: [RFC-0026의 1단계 검증](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#verification)

### 0.1.9-w9 — 검증과 릴리스 (FFI-15)

- [ ] [RFC-0031의 1단계 검증 표](../rfcs/0031-native-tensor-abi.md#verification)를 Windows와 Linux에서 통과한다. 할당 감사와 ASan에서 누수와 해제 후 사용이 없다.
- [ ] `ml` 패키지의 실제 커널 하나를 미리 빌드한 라이브러리로 실행하고, 리스트를 거치는 방법과 결과와 시간을 비교한다. 커널은 패키지 저장소와 정한다.
- [ ] 배포 패키지로 텐서를 넘기는 프로그램을 빌드하고 실행한다. Windows에서는 Rust가 없는 환경에서도 확인한다.
- [ ] w1에 쓴 영문·한국어 명세의 미구현 표시를 지우고, 명세, 진단 레퍼런스, 타깃 지원 표, 변경 기록을 구현과 맞춘다.
- [ ] 결과를 보고서에 남기고 설계 문서의 구현 상태를 근거에 맞게 갱신한다.
  - 검증: 공통 릴리스 기준의 전체 테스트; `python tools/verify-map-asan.py`와 같은 방식의 텐서 대여 ASan 검사

## Acceptance Criteria

- [ ] FFI-10~15와 STD-2~5가 [마일스톤](milestone-0.1.md#작업-정의-및-완료-조건)의 완료 조건과 테스트 또는 보고서로 연결된다.
- [ ] 이 일정에 배정한 hotfix 계획 다섯 건의 완료 조건을 통과한다.
- [ ] JIT, Debug, LLVM Release의 결과가 같다.
- [ ] 명세의 영문·한국어판, 설계, `std.tensor` 문서가 구현과 일치한다.
- [ ] `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 통과한다.
- [ ] 실행하지 못한 플랫폼 검증과 미완료 조건은 이유와 후속 작업을 기록하고 완료로 표시하지 않는다.

## Status

w6~w8의 RFC-0026 1단계를 구현했다(2027-01-02). 결과는 [조사 보고서](../reports/0.1.9-w6-stdlib-declaration-survey.md), [설계](../design/stdlib/declarations-and-bindings.md), [성능 측정](../reports/benchmarks/0.1.9-stdlib-declarations-windows.md)에 있다. macOS와 원격 CI는 확인하지 않았다.

w1~w5와 w9는 시작하지 않았다. RFC-0031은 검토 중(Proposed)이며 w1에서 승인 여부를 정한다. 검증에는 별도로 빌드한 라이브러리를 사용한다.

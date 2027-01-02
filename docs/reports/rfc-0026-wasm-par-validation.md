# RFC-0026 WASM `std.par` 실행 검증

- **날짜:** 2027-01-02
- **커밋:** `f58e0d86c0b3efa712c169d9a52c5ad3fede019d` 위의 작업 트리. WASM `std.par` 구현과 테스트 변경을 포함한다.
- **환경:** Windows x86-64, Rust 1.101.0, clang 23.1.7, Wasmtime 51.0.2; WSL Ubuntu x86-64, Rust 1.100.1, clang 18.1.3, Wasmtime 51.0.2.

## 결론

WASM에서 `std.par.map`, `zip_map`, `reduce`를 공통 MIR 반복문으로 실행한다. 새 교차 백엔드 테스트 6개가 Windows와 WSL에서 통과했으며, 기존 네이티브 `std.par`·SIMD 회귀도 통과했다. 이 보고서는 RFC-0026의 WASM `std.par` 작업에만 적용한다.

## 기준

[WASM 백엔드 설계](../design/codegen/wasm.md#stdpar-실행-경로), [타깃 지원](../reference/target-support.md), [RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#verification)을 따른다.

## 결과

| 항목 | 기준 | 결과 | 판정 |
| --- | --- | --- | --- |
| 표준 라이브러리 본문 | 일곱 함수·빈 입력·`sum_i64` 함수 값 | JIT, Debug AOT, LLVM Release, Wasmtime 출력 일치 | 통과 |
| 직접·모듈 간 커널 | 세 연산, 캡처, 이름 있는 함수와 다른 모듈의 함수·상수 | 네이티브와 Wasmtime 출력 일치. 다른 모듈의 반복문을 가진 이름 있는 함수도 확인 | 통과 |
| 실패 경로 | 양쪽 길이 불일치 시 `E3012`, 정수 오버플로 `E3021` | 두 길이 불일치 예제는 먼저 실행되면 넘치는 커널을 써도 `E3012`; 오버플로 예제는 네이티브와 WASM에서 `E3021` | 통과 |
| 메모리 | 반복 시 입력·캡처·결과 정리 | `AVOCET_WASM_HEAP_STATS=1`에서 500회 호출 후 할당 수와 해제 수가 같고 live bytes가 0 | 통과 |
| 미지원 커널 | 네이티브와 WASM `check`·`build`의 오류 위치 일치 | 호스트 I/O `E5010`, 저장된 커널 함수 값 `E4017`의 파일·줄·열 일치 | 통과 |
| 기존 회귀 | 표준 라이브러리, 모듈 간 WASM, 타깃 검사와 SIMD | 아래 명령의 관련 테스트 통과. 기존 속도 전용 두 테스트도 별도 실행 | 통과 |
| 단위·정적 검사 | MIR·MLIR 단위, 바인딩, Clippy, 포맷 | MIR 16개·MLIR 16개 통과; 120개 바인딩 일치; Clippy와 포맷 검사 통과 | 통과 |

작업 공간의 모듈 재사용은 타깃이 고정된 한 컴파일의 제네릭 라운드 안에서만 발생한다. 작업 공간 빌드 캐시 지문에는 타깃이 포함되며 WASM 빌드는 현재 그 빌드 캐시를 사용하지 않는다.

## 재현 방법

Windows PowerShell에서 LLVM과 Wasmtime을 필수로 하여 실행했다.

```powershell
$env:AVOCET_REQUIRE_WASMTIME = '1'
$env:AVOCET_TEST_REQUIRE_LLVM = '1'
cargo test -p avocet-cli --test stdlib_par_wasm_e2e
cargo test -p avocet-cli --test stdlib_bodies_e2e --test stdlib_declarations_e2e --test stdlib_contracts_e2e --test wasm_cross_module_e2e --test cli_check_target_e2e --test benchmark_simd_e2e --test compute_llvm_std_par_e2e
cargo test -p avocet-cli --test benchmark_simd_e2e -- --ignored --test-threads=1
cargo test -p avocet-mir -p avocet-codegen-mlir --lib
cargo xtask std verify-bindings
cargo clippy -p avocet-cli -p avocet-hir -p avocet-mir -p avocet-mcp -p avocet-codegen-mlir -p xtask --all-targets -- -D warnings
cargo fmt --check
.venv\Scripts\python.exe tools/check-docs.py
```

WSL에서는 별도 `CARGO_TARGET_DIR`과 `--offline --locked`를 사용해 `stdlib_par_wasm_e2e`를 같은 필수 환경 변수로 실행했다. 결과는 `6 passed; 0 failed; 0 ignored`다.

## 실패한 시도와 한계

- 초기 기존 회귀 실행에서 `wasm_cross_module_e2e::an_unsupported_body_is_reported_in_its_module`이 기존 `std.par`의 `E4017`을 기대했으나 `ok: 0 errors, 0 warnings`가 출력되어 실패했다. 이제 지원되는 사례를 네이티브·WASM 결과 비교로 바꾸고, 별도의 미지원 함수 값 진단 위치 검사는 유지했다. 갱신 후 해당 스위트 11개가 통과했다. `compute_llvm_std_par_e2e`의 기존 WASM 거부 검사도 같은 이유로 실행 결과 검사로 바꿨다.
- 처음 `cargo fmt --check`는 이번 변경과 기준 작업 트리의 포맷 차이를 보고했다. `cargo fmt --all` 적용 후 통과했다.
- 이 결과는 표준 라이브러리 본문의 숨은 호출 위치 전달이나 RFC-0026의 다른 단계 완료를 뜻하지 않는다.

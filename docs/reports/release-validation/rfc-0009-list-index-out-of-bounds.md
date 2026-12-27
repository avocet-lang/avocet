# RFC-0009 리스트 읽기의 경계 동작과 실행 비용

- **날짜** 2026-12-19
- **커밋** `f95c22e` 이후 RFC-0009 작업 트리
- **환경** Windows x86-64, Intel Core i7-9700KF, rustc 1.100.1, Clang 23.1.7, Node.js 24.12.0

## 결론

[PERF-3에서 관찰한 차이](../benchmarks/0.1.3-w4-inline-nested-list-reads.md#실행과-범위-검사)를 재검증했다. 빈 행, 음수 행, 행 길이와 같은 열을 읽으면 Cranelift Debug와 LLVM Release가 모두 `E3023 index_out_of_bounds`를 보고하고 101로 종료했다. JIT는 호스트로 진단을 반환했고 WASM 코어에서는 트랩과 함께 오류 정보가 기록됐다.

## 기준

[RFC-0009](../../rfcs/0009-list-index-out-of-bounds.md) · [ADR-0009](../../adr/0009-list-index-out-of-bounds.md) · [백엔드 일치](../../quality/backend-parity.md) · [성능 측정](../../quality/performance-targets.md#측정-규칙)

## 결과

| 검증 | 관찰 결과 |
| --- | --- |
| [정적 오류와 JIT](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs) | `check`, Debug, Release에서 음수 상수, 불변 길이와 같은 인덱스, 빈 리스트와 불균일한 행의 오류를 검출했다. JIT AI-JSON은 `index=-1, len=1`과 대괄호 위치를 보고했다. |
| 중첩 읽기 | `xs[i][j]`의 바깥 실패는 2:14, 안쪽 실패는 2:17로 구분했다. 결과를 버린 읽기도 트랩했고 실패한 행 뒤의 열 함수는 출력하지 않았다. |
| [WASM 코어](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs) | Node.js에서 `i64` 양끝값과 2³²를 원래 값으로 보고했다. 유효한 0은 그대로 읽고 `get` 실패만 `?? -1`로 대체했다. |
| BCE | [루프 내 재대입](../../../crates/avocet-cli/tests/llvm_release_build_e2e.rs)과 범위 밖 쓰기 후 읽기에서 필요한 검사를 유지했다. |
| 원소 수명 | 문자열 리스트를 만든 함수가 두 번째 원소를 반환한 후 JIT, Debug, LLVM Release에서 `second`를 확인했다. |

### PERF-3 재측정

[기존 방법](../benchmarks/0.1.3-w4-inline-nested-list-reads.md#실행-시간)으로 한 번씩 예열하고 10회 실행 평균을 15번 교대로 측정했다. 표는 중앙값 [최소–최대] ms다. LLVM은 `run`과 `main`을, Cranelift는 시계 함수 둘을 컴파일했다. 최적화 IR에서 정상 누산 경로에는 조회나 참조 카운트 호출이 없고 별도 실패 경로에서만 트랩 헬퍼를 호출한다.

| 크기 | Avocet | Rust | 중앙값 비율 | 일치한 10회 합계 |
| --- | --- | --- | --- | --- |
| 150 | 4.572 [4.344–5.322] | 3.140 [3.074–3.377] | 1.46배 | `812562187500` |
| 300 | 41.820 [38.340–44.429] | 29.228 [28.561–29.672] | 1.43배 | `26163247500000` |

## 재현 방법

아래 범위에서 CLI 26개, MLIR·MIR·HIR·진단 99개, JIT 6개가 통과했다. 측정 디렉터리는 새 경로를 사용한다.

```powershell
$clang = 'C:/Program Files/LLVM/bin/clang.exe'
$env:AVOCET_LLVM_CLANG = $clang
$env:AVOCET_TEST_REQUIRE_LLVM = '1'
$env:AVOCET_STRICT_ALLOC_AUDIT = '1'
cargo build --offline --locked -p avocet-rt -p avocet-cli
$env:AVOCET_RT_DIR = (Resolve-Path target/debug).Path
cargo test --offline --locked -p avocet-cli --test week93_llvm_values_e2e --test week95_llvm_closures_ffi_e2e --test week97_llvm_pools_maps_e2e --test release_build_e2e
cargo test --offline --locked -p avocet-codegen-mlir -p avocet-mir -p avocet-hir -p avocet-diag
cargo test --offline --locked -p avocet-codegen-cranelift --test ui_jit_tests
cargo build --locked --offline --release --target-dir target/w4-build -p avocet-cli -p avocet-rt
python -B tests/benchmarks/language_features/measure_nested_list_matmul.py target/w4-build/release $clang target/rfc9-matmul
```

## 미확인 항목

다른 CPU와 운영체제의 성능, WASI 컴포넌트 호스트별 트랩 표시 형식은 비교하지 않았다. WASM 실행 검증은 코어 모듈을 대상으로 했다. 파일 식별자는 트랩 헬퍼의 인자에 포함하지 않았다.

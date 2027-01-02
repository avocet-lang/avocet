# RFC-0026 2단계 Windows 검증

- **날짜:** 2027-01-02
- **커밋:** `f58e0d86c0b3efa712c169d9a52c5ad3fede019d`. RFC 색인에 스테이징된 문서 변경은 컴파일러 입력에 포함되지 않는다.
- **환경:** Windows 10.0.26300, x86-64 Intel Family 6 Model 158 Stepping 13, Rust/Cargo 1.101.0, clang 23.1.7, Wasmtime 51.0.2. 검증에 사용한 `cargo build -p avocet-cli --bin avocet` 결과의 SHA-256은 `5f83d92caa1f2ec38777315f28ffbb484c21772c36e2ef9db54b7d54634894e67`이다.

## 결론

> **후속 갱신:** 이 문서는 `f58e0d86` 기준선 시점의 중간 검증 기록이다. 아래 미완료 항목(4백엔드 숨은 `$call_site` 위치 출력, WASM `std.par`, 배포 패키지 스모크, 캐시 무효화, 성능·CUDA GPU 비교, 3단계 이전 및 전체 회귀)은 모두 완료되어 [최종 통합 검증 보고서](rfc-0026-final-windows-validation.md)에 기록했다.

**2단계 미완료 (기준 커밋 `f58e0d86` 시점).** 네이티브 본문 실행과 일부 선언·계약 회귀는 통과했지만, 계약 위반의 호출 위치 출력이 요구사항과 다르고 WASM의 `std.par.sum_i64` 예제는 빌드되지 않았다. 배포 패키지, 실제 캐시 무효화, GPU와 성능 기준도 아직 검증되지 않았다. 테스트 통과를 2단계 전체 완료로 해석하지 않는다.

## 기준

[RFC-0026의 2단계 검증과 성능 기준](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#verification), [본문과 진단 위치 설계](../design/stdlib/declarations-and-bindings.md#avocet-본문-컴파일과-모듈-로딩-2단계), [ADR-0037](../adr/0037-stdlib-avocet-bodies-and-call-site-locations.md)을 적용한다.

## 결과

| 항목 | 기준 | 결과 | 판정 |
| --- | --- | --- | --- |
| 표준 라이브러리 검사 | 선언과 본문 검증 | `cargo xtask std check`: 98개 함수, 16개 타입. `verify-bindings`: 120개 구현 일치 | 통과 |
| 격리 표준 라이브러리 테스트 | 개발용 격리 빌드에서 표준 라이브러리 회귀 확인 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo xtask std test` 통과. HIR 선언·API 커버리지·본문·계약·선언 E2E 대상 실행 | 통과; 배포 패키지 검사는 아님 |
| 본문 실행 | 단일 파일·작업 공간과 도구의 실행 | `AVOCET_TEST_REQUIRE_LLVM=1`의 `stdlib_bodies_e2e` 5개 통과. 단일 파일과 작업 공간의 JIT·Debug AOT·LLVM Release 및 MCP·LSP 검사를 포함 | 부분 통과: 개발 빌드이며 배포 패키지는 미검증 |
| 본문 지문 | 본문 변경을 감지 | 위 테스트가 카탈로그 지문 변경을 확인 | 부분 통과: 다른 컴파일러 두 개로 실제 캐시 재사용을 검사하지 않음 |
| 계약 위반 진단 | 사용자 호출 위치를 주 위치, 표준 라이브러리 위치를 보조 위치로 표시 | 아래 `dot_f64` 예제는 JIT, Debug AOT, LLVM Release 모두 `E3012`와 `trap_id`, `call_site` 숫자만 출력. 종료 코드 101 | 미충족 |
| WASM | 설계의 WASM 경로 확인 | 아래 `sum_i64` 예제 빌드에서 내부 `std.par.reduce` 미지원 `E4017`, 종료 코드 1 | 해당 예제 빌드 실패; Wasmtime 실행 불가 |
| SIMD 동작 | 기존 커널 동작 유지 | `benchmark_simd_e2e`의 `std_par_jit_and_aot_execute_simd_and_general_lambdas_accurately` 통과 | 일부 동작 통과; 커널 선택·성능 유지 전체 판정은 아님 |

## 재현 방법

저장소 루트의 PowerShell에서 다음을 실행한다.

```powershell
cargo build -p avocet-cli --bin avocet
cargo xtask std check
cargo xtask std verify-bindings
$env:AVOCET_TEST_REQUIRE_LLVM = '1'
cargo test -p avocet-cli --test stdlib_bodies_e2e
cargo test -p avocet-cli --test benchmark_simd_e2e std_par_jit_and_aot_execute_simd_and_general_lambdas_accurately -- --exact
cargo xtask std test
```

계약 위치를 확인한 `trap.avo`는 다음과 같다.

```avocet
use std.par
pub fn main() {
    let a = [1.0, 2.0]
    let b = [3.0]
    let x = par.dot_f64(a, b)
    println("{x}")
}
```

`target/debug/avocet.exe run trap.avo`, `target/debug/avocet.exe run --release trap.avo`, `target/debug/avocet.exe build -o trap.exe trap.avo` 후 `trap.exe`를 실행했다. 각각 `E3012`로 종료했지만 파일·줄이나 보조 위치는 표시하지 않았다. JIT와 Debug AOT는 `trap_id=0, call_site=0`, Release는 `trap_id=1, call_site=0`을 출력했다.

WASM 예제 `wasm.avo`와 빌드 명령은 다음과 같다.

```avocet
use std.par
pub fn main() {
    println("{par.sum_i64([1, 2, 3])}")
}
```

```powershell
target/debug/avocet.exe build --target=wasm32-wasip2 -o sample.wasm wasm.avo
```

`stdlib/std/par.avo`의 `sum_i64`에서 `std.par.reduce`가 `wasm32-wasip2`에 없다는 `E4017`이 출력됐다.

## 미확인 항목

- 배포 패키지만을 사용한 단일 파일·작업 공간의 `check`, `run`, `build`, `test`는 실행하지 않았다.
- 표준 라이브러리 본문이 다른 두 컴파일러로 동일한 빌드 캐시를 사용하는 실제 실험, 객체 캐시 무효화 및 사용하지 않는 모듈의 코드 생성 유무는 확인하지 않았다. 기존 테스트는 AST 선택과 카탈로그 지문만 검사한다.
- 내부 트랩과 `ensures`의 위치, 중첩·간접·비동기 호출 위치, 정상 경로의 위치 테이블 조회와 호출 스택 유무는 확인하지 않았다.
- 숨은 위치 인자의 구현 전후 4개 백엔드 성능·레지스터·스택, 단계별 실행 시간·최대 메모리·최초 및 증분 빌드 시간·실행 파일 크기 비교는 수행하지 않았다. 2b의 전후 비교 대상이 갖춰져 있지 않다.
- SIMD 커널 선택의 전후 비교와 GPU 실행·성능, Windows 외 운영체제는 확인하지 않았다.

## 호출 위치 진단 후속 검사

위 결과는 문서 상단의 기준 커밋에서 측정한 기록이다. 이후 작업 트리에서 JIT 테스트 실행기의 기존 계약 진단이 다른 모듈의 호출 위치를 버리는 문제를 수정했다. `cargo test -p avocet-codegen-cranelift --lib precondition_uses_the_call_sites_own_module`는 1개, `cargo test -p avocet-cli --test stdlib_bodies_e2e jit_reports_std`는 Windows와 WSL Ubuntu에서 각각 3개 통과했다. 후자는 단일 파일의 서로 다른 호출 및 성공 후 실패, 다른 작업 공간 모듈의 호출, 함수 값으로 넘긴 호출을 검사한다. 주 위치는 사용자 호출, 보조 위치는 `stdlib/std/par.avo`의 계약이다.

이 결과는 기존 JIT 호출 위치 기록만 사용하며, ADR-0037의 숨은 인자 전달이나 AOT·LLVM·WASM 진단을 검증하지 않는다. 중첩·간접·비동기 전달의 일반적인 경우, 내부 트랩과 `ensures`, 객체 캐시의 위치 일치도 아직 검증되지 않았다.

### 기존 회귀 테스트 후속

- `wasm_build_diagnostics_e2e::build_and_check_report_the_same_lowering_errors`: WASM `std.par` 지원으로 기존 거부 예제가 성공하게 되었다. WASI 미지원 `std.env.args`로 바꾸어 다른 모듈의 위치, 함수 두 개의 진단 및 `check`/`build` 출력 일치를 유지했다.
- `stdlib_db_e2e::wasip2_reports_database_access_as_unavailable`: `392f41d6`에서 함수별 미지원 표준 라이브러리 호출을 한 진단에 모으도록 변경했다. `register_user`의 다섯 호출과 함수 위치를 정확히 검사하도록 기대값을 갱신했다.
- `lsp_stdlib_declaration_mode_tests::stdlib_declaration_mode_validates_edits_contracts_and_live_siblings`: `f58e0d86`에서 표준 라이브러리 본문을 허용했다. 유효한 본문은 허용하고 잘못된 반환 타입은 `E4001`로 거부하는지 검사한다.

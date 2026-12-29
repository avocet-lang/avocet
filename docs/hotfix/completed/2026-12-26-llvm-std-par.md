# Hotfix: LLVM의 std.par 하강

상태: `completed` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 재현과 원인

Windows x86-64의 격리 worktree에서 현재 소스로 `cargo build --offline -p avocet-cli --bin avocet`를 실행했다. 시작점은 `774960b`와 작업 전에 이미 스테이징된 변경이다. 다음 입력은 수정 전 `run`과 Debug 실행 파일에서 `20`을 출력했다. 같은 파일의 `build --release`는 함수 1개 중 1개를 `operation 'avocet.closure'`로 거부하고 종료 코드 2를 반환했다.

```avocet
use std.par

pub fn main() {
    let xs: [i64] = [1, 2, 3]
    let offset: i64 = 1
    let mapped = par.map(xs, |x| x + offset)
    println(par.reduce(par.zip_map(xs, mapped, |x, y| x * y), 0, |acc, x| acc + x))
}
```

`par.zip_map([1], [1, 2], |x, y| x + y).len`을 출력하는 별도 입력도 확인했다. 수정 전 Debug 실행은 `E3012`와 종료 코드 101을 반환했다. 길이 검사는 [이전 hotfix](2026-12-26-par-zip-map-length-contract.md)가 넣은 공통 MIR에 이미 있었다. LLVM은 같은 람다 연산에서 빌드가 멈췄다. 두 입력의 WASM 타깃 `check`는 수정 전에도 `E4017`이었다.

호스트 LLVM 실행 경로는 인라인 람다의 임시 값을 클로저 연산으로 내보냈다. 그 경로에는 람다 객체나 분석용 `avocet.par_*` 표현으로부터 실행용 리스트 커널을 만드는 단계가 없었다. 좁은 정수 캡처를 추가하자 CLI의 별도 MLIR 분석에서도 `i8`과 `i64` SSA 타입이 어긋났다. 이 분석 오류는 실행용 모듈의 지원 검사까지 막았다.

## 수정

- LLVM은 람다를 객체로 만들지 않고 호출 시 캡처 값을 읽는다. 커널은 스칼라 값과 리스트 저장 폭에 맞춰 원소를 읽고 쓴다. `zip_map`은 기존 길이 검사 뒤에 첫 입력 길이로 순회한다. 입력과 결과의 수명을 MIR이 관리한다. [LLVM 하강](../../../crates/avocet-codegen-mlir/src/native_par.rs) · [공통 MIR 길이 검사](../../../crates/avocet-mir/src/cfg_builder.rs)
- 정수 산술·변환의 검사와 단축 평가를 유지한다. Cranelift CPU 커널도 일반 네이티브 숫자 변환을 사용한다. SIMD 설치 단계로 올릴 수 있는 계수는 트랩 없는 부동소수점 식으로 제한해 빈 입력에서 람다의 나눗셈을 실행하지 않는다. [정수 검사 결정](../../adr/0007-checked-integer-arithmetic.md) · [공통 커널 패턴](../../../crates/avocet-mir/src/par_kernel.rs) · [Cranelift CPU 커널](../../../crates/avocet-codegen-cranelift/src/support/par.rs)
- 기존 부동소수점 런타임 SIMD를 사용한다. 내적은 곱 리스트를 만들지 않는다. LLVM은 한 번 쓰는 중간 리스트의 연속 map 계열 연산 또는 map과 reduce도 안전한 부동소수점 커널에서 융합한다. 트랩 가능한 연산은 커널 사이의 실행 순서를 보존한다. [LLVM 설계](../../design/codegen/llvm.md)
- 호스트 Release의 지원 여부는 실행용 LLVM 모듈로 판단한다. 분석용 모듈은 요약과 전체 Cranelift 전환 시의 분석 IR에 사용한다. [CLI 빌드](../../../crates/avocet-cli/src/main.rs) · [변경 기록](../../../CHANGELOG.md)
- 커널이 `const`를 읽으면 JIT와 Debug는 소스 위치가 없는 `unsupported expression in std.par kernel: ConstRef`로 실패했다. Cranelift 준비 단계가 CFG 피연산자의 상수만 값으로 바꾸고 커널 본문의 상수는 남겼기 때문이다. 이제 커널 본문도 같은 범위 규칙으로 바꾼다. 두 네이티브 백엔드는 `const` 계수에도 같은 SIMD 런타임을 선택한다. [Cranelift 준비 단계](../../../crates/avocet-codegen-cranelift/src/cfg/rvalues.rs)

## 검증 결과

별도 지시가 없는 명령은 Windows x86-64에서 실행했다. 빌드는 `CARGO_BUILD_JOBS=6`으로 제한했다.

| 항목 | 명령 또는 입력 | 결과 |
| --- | --- | --- |
| 수정 전후 재현 | 위 두 입력을 `avocet build <입력> --release --emit-llvm-ir <IR> -o <실행 파일>`로 빌드하고 실행 | 수정 전 두 빌드가 종료 코드 2. 수정 후 둘 다 `llvm-fns=1/1`. 정상 입력은 `20`, 길이 불일치는 `E3012`와 종료 코드 101 |
| 신규 종단 간 테스트 및 소유권 | `cargo build --offline -p avocet-rt --features map-counters`, `cargo test --offline -p avocet-cli --features map-counters --test compute_llvm_std_par_e2e`. `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1` 설정 | 3개 통과, 6.01초. JIT 엄격 할당 감사, Debug와 LLVM 실행 파일의 할당·해제 수 일치 및 잔존 객체·바이트 0. 정상·빈 입력, 캡처·부동소수점·좁은 정수, `E3012`·`E3020`·`E3021`, 융합의 중간 할당과 경계 검사 부재를 비교 |
| 추가 AOT 엄격 할당 감사 | 같은 픽스처를 Debug `avocet build --emit-obj`와 `avocet build --release --emit-llvm-ir`로 방출하고 Release IR을 `clang -O3 -c`로 컴파일. 각 오브젝트를 `rustc`와 `avocet-rt`에 링크해 `AuditScope` 안에서 `values` 입력으로 실행 | Debug 362회 할당·362회 해제. LLVM 10/10 함수, 360회 할당·360회 해제. 두 모드 모두 `true`와 종료 코드 0, 누수·이중 해제 시도·배치 불일치 0건 |
| WASM | 위 테스트에서 `avocet check/build --target=wasm32-wasip2` | 세 호출 모두 `check`가 `E4017`과 종료 코드 1. `build`는 하강 오류와 종료 코드 2를 반환하고 파일을 만들지 않음. 실행 가능한 WASM이 없으므로 Wasmtime 실행 없음 |
| Fat 실행 | `avocet build --fat <입력> -o <실행 파일>`, `AVOCET_HAL_TRACE=1` | `scale_add`는 CUDA map 및 reduce 디스패치를 확인했고 체크섬 `6804`, 종료 코드 0. 길이 불일치는 디스패치 기록 없이 `E3012`, 종료 코드 101 |
| SIMD 성능 | `avocet build tests/benchmarks/simd/<이름>.avo --release`와 아래 실행 시간 측정 | `scale_add` 551.45 → 549.45ms (−0.36%), `dot_reduce` 3448.70 → 3454.24ms (+0.16%). 두 체크섬 일치 |
| 정적 검사 | `cargo fmt --all --check`, `cargo clippy --offline -p avocet-cli -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-mir --all-targets -- -D warnings`, `python tools/check-docs.py` | 모두 종료 코드 0. Clippy 경고 0건, Markdown 385개 검사에서 문제 0건 |
| 기존 회귀 | 기존 SIMD·GPU·길이 계약·코드 생성 테스트, 전체 nextest와 `tools/run-local-tests.py` | 관련 범위 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |

테스트는 [공통 픽스처](../../../tests/llvm_values/std_par.avo)를 사용한다. JIT에서는 `avocet test --error-format=ai-json`의 진단 코드를 비교하고 Debug와 Release 실행 파일에서는 트랩과 종료 코드 101을 확인한다.

벤치마크 기준선에만 `--allow-cranelift-fallback`을 지정했다. `scale_add`는 LLVM 함수 수 1/3 → 3/3, `dot_reduce`는 1/2 → 2/2였다. 각 실행 파일을 한 번 예열하고 기준선과 수정본의 실행 순서를 번갈아 바꾸며 9쌍을 측정했다. Python `subprocess.run`과 `time.perf_counter`를 사용해 프로세스 시작을 포함한 중앙값을 계산했다. 체크섬은 각각 `6804`, `866`이었다. 두 사례에서 관측한 차이는 모두 0.4% 미만이다.

검토에서 모듈 `const`와 지역 `const`를 쓰는 커널(음수 정수, `u64`, `f32`, `f64`, `bool`)을 픽스처에 추가하고 신규 테스트 3개를 다시 통과시켰다. `mut` 인자, 비동기 함수, 클로저, 반복문의 캡처도 별도 프로그램으로 JIT, Debug, Release의 출력이 같음을 확인했다. 위 성능 측정은 이 보완 전의 결과다.

## 남은 제한

- 곱셈만 있는 `f64` map은 SIMD 런타임이 `0.0`을 더하므로 `-0.0`이 `0.0`이 된다. 세 네이티브 경로가 같은 결과를 내는 기존 동작이며 이번에 바꾸지 않았다.
- 인라인 커널 안의 일반 사용자 함수 호출은 기존 CPU 하강의 제한으로 남는다. `check`를 통과한 `par.map([1, 2], |x| twice(x))`를 Windows Debug에서 실행하면 커널의 호출 표현식을 하강할 수 없다는 빌드 오류가 발생한다. 이번 변경은 공통 스칼라 연산과 내장 수치 연산을 대상으로 했다.
- JIT와 별도로 링크한 Debug·LLVM 감사 실행에서 누수와 이중 해제를 직접 검사했다. 신규 AOT 테스트는 반복 COW·별칭과 할당·해제 카운터를 검사한다. AOT ASan·LSan과 다른 호스트 플랫폼은 미실행이다.

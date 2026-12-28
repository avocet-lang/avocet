# Hotfix: Duration.div가 변수로 나누는 호출을 거부함

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

수정 전 네이티브 타깃은 `Duration.div`의 인자가 0과 -1이 아닌 정수 리터럴일 때만 컴파일했다. 변수나 함수 결과로 나누면 `E4017`로 거부했다. WASM은 같은 프로그램을 실행했지만 0으로 나누면 오류 코드 없이 멈췄다.

### 기대 동작

명세가 정한 `div(k: i64)`를 임의의 `i64` 식으로 호출할 수 있다. 0으로 나누면 모든 백엔드에서 `E3020`으로, 최솟값을 -1로 나누면 `E3021`로 멈춘다.

### 재현

```avocet
use std.time

fn parts(n: i64) -> i64 {
    return n
}

pub fn main() {
    println(time.ms(10).div(parts(2)).as_millis())
}
```

수정 전에는 Windows x86-64의 `avocet check`가 `does not support the call '_t0.div'`라는 `E4017`을 냈다. `--target=wasm32-wasip2`로 빌드해 `wasmtime run`으로 실행하면 `5`가 나왔다. `parts(0)`으로 바꾸면 WASM은 `integer divide by zero` 트랩으로, 최솟값을 -1로 나누면 `integer overflow` 트랩으로 끝났고 `E3020`과 `E3021`을 알 수 없었다.

## 영향과 원인

- 영향: 평균 시간 계산처럼 횟수로 나누는 올바른 네이티브 프로그램을 쓸 수 없었다.
- 원인: [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)의 `divisor_ok`가 리터럴만 허용했다. 네이티브 경로가 0으로 나눌 때의 트랩을 하강하지 않았기 때문이다. WASM은 정수 나눗셈의 검사를 거치지 않고 나눗셈 명령을 직접 방출했다.
- 명세에는 0으로 나누기와 최솟값을 -1로 나누기의 결과가 적혀 있지 않았다.

## 범위

### 포함

- 네이티브 백엔드의 변수 나눗셈, 0과 오버플로의 진단, WASM 진단 일치, 영문·한국어 명세 보충.

### 제외

- `Duration`의 다른 연산.

## 관련 계약과 설계

- 명세: 정수 나눗셈의 `E3020`과 `E3021` 규칙([한국어](../../spec/avocet-spec.ko.md), [영문](../../spec/avocet-spec.md))
- 설계: [값 표현과 공통 검사 하강](../../design/codegen/value-representation.md)
- 품질 기준: [백엔드 일치](../../quality/backend-parity.md)

## 수정 계획

1. [x] `Duration.div`가 정수 나눗셈과 같은 규칙을 따른다고 두 명세에 적는다.
2. [x] 정수 나눗셈의 검사 하강을 재사용해 각 백엔드를 고친다.
3. [x] 변수, 0, 최솟값과 -1의 회귀 테스트를 추가한다.

## 검증 및 완료 조건

모두 Windows x86-64에서 실행했다.

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 `avocet run`, `avocet build`, `build --release`, `build --target=wasm32-wasip2`로 실행하고, JIT는 같은 식의 `test` 블록을 `avocet test`로 실행 | `5` | 네이티브와 WASM 모두 `5`, JIT 테스트 통과 |
| 0으로 나누기 | 같은 경로에서 `parts(0)` 실행 | 같은 진단 코드 | 모두 `E3020` |
| 네 백엔드 회귀 | `cargo nextest run -p avocet-cli --test duration_div_e2e` | 정상 결과가 같고 트랩 6가지가 `E3020`이나 `E3021` | 4개 통과(JIT, Debug, 폴백 없는 LLVM Release, WASM) |
| API 증거 | `cargo nextest run -p avocet-cli --test stdlib_api_coverage_e2e` | 통과 | 3개 통과. 트랩 계약 8/12 → 9/13, 실패 계약 52/105 → 53/106 |
| 관련 E2E | `cargo nextest run -p avocet-cli --no-fail-fast -E 'binary(/duration_div\|stdlib_api\|spec_code\|wasm\|week93\|week97\|week85\|week50\|time\|fs_path\|async\|zip_map_lengths\|fused_dot\|remediation_r[12]\|release_build/)'` | 모두 통과 | 245개 통과 |
| 관련 크레이트 | `cargo nextest run -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-mir -p avocet-hir -p avocet-mcp --no-fail-fast` | 모두 통과 | 269개 통과, 4개 제외 |
| 정적 검사 | `cargo clippy -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-cli --all-targets -- -D warnings`, `cargo fmt --all --check`, 픽스처의 `avocet fmt --check` | 경고 0건 | 0건 |

전체 회귀와 다른 플랫폼에서는 실행하지 않았다. 성능은 측정하지 않았다.

## 위험과 복구

- 네이티브에서는 거부하던 프로그램만 새로 통과한다. WASM에서는 0과 오버플로로 멈출 때의 진단만 바뀐다.

## 결과

- Cranelift는 `Duration.div`를 `i64` 나눗셈과 같은 `emit_checked_integer_binop`으로 하강한다([`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/calls.rs)). 리터럴만 허용하던 제한과 전용 하강은 제거했다.
- WASM은 LLVM Release가 이미 쓰던 정수 나눗셈 하강을 함께 쓴다([`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)). [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)의 직접 방출은 제거했다.
- 회귀 테스트: [`stdlib_duration_div_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_duration_div_e2e.rs), [`duration_div.avo`](../../../tests/ui/pass/duration_div.avo).
- 테스트를 쓰다가 [계약식에서 함수나 메서드를 호출하면 빌드가 실패하는 결함](2026-12-26-contract-clause-calls.md)을 찾아 따로 등록했다.
- [표준 라이브러리 API 범위 집계](2026-12-26-stdlib-api-coverage.md) 중에 발견했다.

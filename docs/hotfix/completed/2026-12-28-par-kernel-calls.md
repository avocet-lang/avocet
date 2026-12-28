# Hotfix: `std.par` 커널의 함수 호출과 부동소수점 `min`·`max`가 빌드에서 실패함

상태: `completed` | 담당: `에이전트` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

## 문제

### 현재 동작

`std.par` 커널에서 사용자 함수, 부동소수점 `min`·`max`, `clamp`를 호출하면 `check`는 통과하지만 Debug와 LLVM Release 빌드가 모두 실패한다. 오류에는 소스 위치가 없다.

### 기대 동작

[명세 6.2절](../../spec/avocet-spec.ko.md#62-mlir-데이터-병렬화-stdpar--cpu-simd--gpu-오프로드)은 커널에서 스칼라 연산과 같은 규칙을 지키는 함수 호출을 허용한다. `check`를 통과한 커널은 두 백엔드에서 빌드되고, 커널 밖에서 계산한 것과 같은 값을 낸다. 허용하지 않는 호출은 `check`가 위치와 함께 진단한다.

### 재현

```avocet
use std.par

pub fn main() {
    let xs: [f32] = [1.0, 2.0]
    println(par.reduce(xs, 0.0, |a, x| a.max(x)))
}
```

- Debug: `unsupported expression in std.par kernel: Call { callee: BuiltinFloatMinMax ...`
- Release: `operation 'std.par.reduce kernel: function call'`

2026-12-28에 Windows x86-64에서 확인한 결과다. 모든 입력이 `check`를 통과했다.

| 커널의 식 | 확인한 연산 | Debug | Release |
| --- | --- | --- | --- |
| 부동소수점 `x.max(y)`, `x.min(y)` | `map`, `zip_map`, `reduce` | 실패 | 실패 |
| 부동소수점 `x.clamp(0.0, 5.0)` | `map` | 실패 | 실패 |
| 사용자 함수 `twice(x)` | `map` | 실패 | 실패 |
| 정수 `x.max(5)` | `map` | 정상 | 정상 |
| 부동소수점 `x.abs()`, `x.sqrt()` | `map` | 정상 | 정상 |

## 영향과 원인

- 영향받는 사용자·기능·타깃: 네이티브 백엔드의 `std.par` 사용자. 최댓값 리덕션, ReLU, 값 제한처럼 흔한 수치 커널을 쓸 수 없다.
- 원인 판단: Cranelift의 커널 하강([`jit_par.rs`](../../../crates/avocet-codegen-cranelift/src/support/par.rs))은 부동소수점 단항 함수와 변환만 처리하고 `BuiltinFloatMinMax`, `Method`, `Function` 호출은 오류로 처리한다. LLVM의 커널 하강([`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs))도 나머지 호출을 `function call`로 거부한다. `check`에는 같은 제한이 없다.
- 근거: 위 표와 소스. 사용자 함수의 제한은 [LLVM의 std.par 하강](2026-12-26-llvm-std-par.md#남은-제한)에도 기록되어 있다.
- 명세상 제한인지 구현 결함인지: 구현 결함. 명세가 허용하는 식을 빌드하지 못한다.

## 범위

### 포함

- `map`, `zip_map`, `reduce` 커널의 부동소수점 `min`·`max`와 정수·부동소수점 `clamp`.
- 커널 규칙을 지키는 비재귀 사용자 함수 호출.
- 지원하지 않는 호출을 `check`에서 진단.

### 제외

- 제네릭 원소 타입의 커널, `exp`와 `sin` 같은 새 수학 함수.
- 새 식의 GPU 하강. 지원하지 않는 커널은 지금처럼 CPU에서 실행한다.

## 관련 계약과 설계

- 명세: [한국어](../../spec/avocet-spec.ko.md), [영문](../../spec/avocet-spec.md)의 6.2절과 수치 메서드 규칙. NaN과 잘못된 `clamp` 경계(`E3025`)의 결과는 커널 밖과 같아야 한다.
- 설계: [LLVM](../../design/codegen/llvm.md)
- 기존 회귀 테스트·사례: [`compute_llvm_std_par_e2e.rs`](../../../crates/avocet-cli/tests/compute_llvm_std_par_e2e.rs), [`std_par.avo`](../../../tests/llvm_values/std_par.avo)

## 수정 계획

1. [x] `check`가 허용하는 커널 식과 두 백엔드가 처리하는 식을 비교해 빠진 항목을 모두 찾는다.
2. [x] 부동소수점 `min`·`max`와 `clamp`를 두 백엔드에 추가한다. NaN과 부호 있는 0의 결과를 일반 코드와 맞춘다.
3. [x] 사용자 함수 호출은 공통 MIR에서 커널 본문에 전개하는 방법을 먼저 검토한다. 재귀하거나 커널 규칙을 어기는 함수는 `check`에서 거부한다.
4. [x] 추가한 식이 있는 커널에서 SIMD 경로 선택과 융합이 올바른지 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `cargo nextest run -p avocet-cli --test compute_llvm_std_par_e2e` | 위 표의 모든 식이 JIT, Debug, Release에서 같은 값 | 통과. Windows x86-64. Linux는 미실행 |
| 경계 조건 | NaN, `-0.0`, 무한대, 빈 입력, 잘못된 `clamp` 경계 | 커널 밖의 결과나 진단과 같음 | 통과. NaN, `-0.0`, 무한대, 좁은 정수, 빈 입력의 커널 안팎 결과가 JIT, Debug, Release에서 같음 |
| `check`와 빌드의 일치 | `cargo nextest run -p avocet-cli --test cli_check_build_parity_e2e` | `check`를 통과한 커널은 빌드됨 | 통과 |
| 성능 | `scale_add`, `dot_reduce` 전후 비교 | 의미 있는 저하 없음 | 중앙값 `scale_add` 75.9 → 75.6 ms, `dot_reduce` 146.2 → 146.4 ms(Windows, 교대로 40회) |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 문제 0건 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 커널 융합, SIMD 경로 선택, 트랩 순서.
- 실패 시 복구: 추가한 식을 되돌리고 `check`에서 진단한다. 그동안 사용자는 `if a > x { a } else { x }`처럼 비교식을 쓸 수 있지만 NaN의 결과는 `max`와 다를 수 있다.
- 배포 순서: [0.1.9-w5](../../roadmap/schedule-0.1.9.md)에 배정했다. 텐서 접근 작업과 독립적이다.

## 결과

구현과 관련 범위의 검증을 마쳤다. 전체 작업 공간 테스트는 실행하지 않았다.

### 구현 요약

- **공통 MIR 커널 전개 및 `check` 일치([`par_kernel.rs`](../../../crates/avocet-mir/src/par_kernel.rs), [`kernel_safety.rs`](../../../crates/avocet-mir/src/kernel_safety.rs), [`codegen_support.rs`](../../../crates/avocet-mir/src/codegen_support.rs), [`lib.rs`](../../../crates/avocet-mir/src/lib.rs))**:
  - 비재귀 순수 스칼라 사용자 함수(같은 모듈·다른 모듈·연쇄 호출·직접 함수 참조·지역/모듈/비공개 상수 접기·이른 `return` 정규화)를 공통 MIR에서 커널 본문에 전개한다. 인자는 호출 위치에서 왼쪽부터 새 지역 변수에 묶어 한 번만 평가하고 이름 충돌을 막는다.
  - `check`가 재귀 호출, `std.*` 호스트 호출, 다른 모듈의 안전 규칙 위반, `Unit` 반환 커널을 `E5010`으로, 계약·루프·가변 지역 대입·`match`·비인라인 커널·지원하지 않는 메서드를 `E4017`로 소스 위치와 함께 진단한다.
  - `expr_uses_local`, `clamp_expr_bounds_proven_valid`, `float_kernel_without_traps`를 보완해 동적 `clamp` 경계와 검사형 정수 연산이 빈 입력 끌어올리기나 융합으로 트랩 순서를 바꾸지 않도록 막았다.
- **Cranelift·LLVM CPU 커널 하강([`jit_par.rs`](../../../crates/avocet-codegen-cranelift/src/support/par.rs), [`native_par.rs`](../../../crates/avocet-codegen-mlir/src/native_par.rs), [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs))**:
  - 부동소수점 `min`·`max`(`fmin`/`fmax`, `avocet.float_minmax`), 정수·부동소수점 `clamp`(`emit_checked_clamp`, `avocet.checked_clamp`, `E3025`), 정수 비트 연산(`&`, `|`, `^`), 검사형 시프트(`emit_checked_shift`, `avocet.checked_shift`, `E3024`), 좁은 부호 없는 `~`, 블록 내 지역 `const`, 단위 `if`를 양쪽 백엔드에 추가했다.
- **모듈 간 커널 요약 전달([`main.rs`](../../../crates/avocet-cli/src/main.rs), [`db.rs`](../../../crates/avocet-mcp/src/db.rs))**: 작업 공간·형제 모듈과 MCP/LSP 증분 검사에서 의존 모듈의 공개 함수 커널 요약을 전달한다.
- **회귀 테스트 추가**: [`std_par.avo`](../../../tests/llvm_values/std_par.avo), [`compute_llvm_std_par_e2e.rs`](../../../crates/avocet-cli/tests/compute_llvm_std_par_e2e.rs), [`cli_check_build_parity_e2e.rs`](../../../crates/avocet-cli/tests/cli_check_build_parity_e2e.rs), [`lib.rs`](../../../crates/avocet-mir/src/lib.rs).

### 남은 제한 및 미검증 항목

- 새 식(`min`/`max`, `clamp`, 전개된 사용자 함수)의 GPU 오프로드는 범위 제외이며 CPU에서 실행한다.
- 제네릭 함수는 커널에서 호출할 수 없다. 수정 전과 같이 `check`가 `E5010`으로 거부한다.
- `par.reduce`의 초깃값이 음수 리터럴이면 부호 반전이 별도 연산이 되어 앞의 `map`과 융합하지 않는다. 결과는 같다.
- 검증(2026-12-28, Windows x86-64): avocet-mir, 두 코드 생성 크레이트, avocet-mcp 226건과 CLI의 커널·계약·수치·모듈·LLVM 값·Release FFI E2E 232건이 통과했다. clippy 경고와 `cargo fmt --check` 차이는 없다. Linux는 실행하지 않았다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)

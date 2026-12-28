# Hotfix: `std.par` 커널의 함수 호출과 부동소수점 `min`·`max`가 빌드에서 실패함

상태: `초안` | 담당: `미정` | 작성일: `2026-12-28`

## 문제

### 현재 동작

`std.par` 커널에서 사용자 함수, 부동소수점 `min`·`max`, `clamp`를 호출하면 `check`는 통과하지만 Debug와 LLVM Release 빌드가 모두 실패한다. 오류에는 소스 위치가 없다.

### 기대 동작

[명세 6.2절](../spec/avocet-spec.ko.md#62-mlir-데이터-병렬화-stdpar--cpu-simd--gpu-오프로드)은 커널에서 스칼라 연산과 같은 규칙을 지키는 함수 호출을 허용한다. `check`를 통과한 커널은 두 백엔드에서 빌드되고, 커널 밖에서 계산한 것과 같은 값을 낸다. 허용하지 않는 호출은 `check`가 위치와 함께 진단한다.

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
- 원인 판단: Cranelift의 커널 하강([`jit_par.rs`](../../crates/avocet-codegen-cranelift/src/jit_par.rs))은 부동소수점 단항 함수와 변환만 처리하고 `BuiltinFloatMinMax`, `Method`, `Function` 호출은 오류로 처리한다. LLVM의 커널 하강([`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs))도 나머지 호출을 `function call`로 거부한다. `check`에는 같은 제한이 없다.
- 근거: 위 표와 소스. 사용자 함수의 제한은 [LLVM의 std.par 하강](completed/2026-12-26-llvm-std-par.md#남은-제한)에도 기록되어 있다.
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

- 명세: [한국어](../spec/avocet-spec.ko.md), [영문](../spec/avocet-spec.md)의 6.2절과 수치 메서드 규칙. NaN과 잘못된 `clamp` 경계(`E3025`)의 결과는 커널 밖과 같아야 한다.
- 설계: [LLVM](../design/codegen/llvm.md)
- 기존 회귀 테스트·사례: [`compute_llvm_std_par_e2e.rs`](../../crates/avocet-cli/tests/compute_llvm_std_par_e2e.rs), [`std_par.avo`](../../tests/llvm_values/std_par.avo)

## 수정 계획

1. [ ] `check`가 허용하는 커널 식과 두 백엔드가 처리하는 식을 비교해 빠진 항목을 모두 찾는다.
2. [ ] 부동소수점 `min`·`max`와 `clamp`를 두 백엔드에 추가한다. NaN과 부호 있는 0의 결과를 일반 코드와 맞춘다.
3. [ ] 사용자 함수 호출은 공통 MIR에서 커널 본문에 전개하는 방법을 먼저 검토한다. 재귀하거나 커널 규칙을 어기는 함수는 `check`에서 거부한다.
4. [ ] 추가한 식이 있는 커널에서 SIMD 경로 선택과 융합이 올바른지 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `cargo nextest run -p avocet-cli --test compute_llvm_std_par_e2e` | 위 표의 모든 식이 JIT, Debug, Release에서 같은 값 | 미실행 |
| 경계 조건 | NaN, `-0.0`, 무한대, 빈 입력, 잘못된 `clamp` 경계 | 커널 밖의 결과나 진단과 같음 | 미실행 |
| `check`와 빌드의 일치 | `cargo nextest run -p avocet-cli --test cli_check_build_parity_e2e` | `check`를 통과한 커널은 빌드됨 | 미실행 |
| 성능 | `scale_add`, `dot_reduce` 전후 비교 | 의미 있는 저하 없음 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 커널 융합, SIMD 경로 선택, 트랩 순서.
- 실패 시 복구: 추가한 식을 되돌리고 `check`에서 진단한다. 그동안 사용자는 `if a > x { a } else { x }`처럼 비교식을 쓸 수 있지만 NaN의 결과는 `max`와 다를 수 있다.
- 배포 순서: [0.1.9-w5](../roadmap/schedule-0.1.9.md)에 배정했다. 텐서 접근 작업과 독립적이다.

## 결과

미구현.

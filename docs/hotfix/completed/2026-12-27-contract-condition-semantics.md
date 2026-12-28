# Hotfix: Release와 WASM의 계약식이 단축 평가와 부호 없는 비교를 지키지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

LLVM Release와 WASM에서 `requires`와 `ensures`의 결과가 JIT, Debug와 다르다. 위반한 계약을 통과시키거나, 지킨 계약에서 트랩한다.

### 기대 동작

네 백엔드가 같은 계약식에서 같은 결과와 오류 코드를 낸다. `and`와 `or`는 필요할 때만 오른쪽을 평가하고, 부호 없는 정수는 부호 없이 비교한다.

### 재현

```avocet
fn f(n: u64) -> i64
    requires n < 5
{
    return 1
}

pub fn main() {
    println(f(18446744073709551615))
}
```

Windows x86-64에서 확인한 결과다.

| 계약식 | 인자 | JIT·Debug | LLVM Release | WASM |
| --- | --- | --- | --- | --- |
| `n < 5` (`u64`) | `18446744073709551615` | `E3012` | **통과** | **통과** |
| `n > 5` (`u64`) | `18446744073709551615` | 통과 | `E3012` | `E3012` |
| `n > 5` (`u32`) | `4000000000` | 통과 | 통과 | `E3012` |
| `n == 0 or 10 / n > 0` | `0` | 통과 | `E3020` | `E3020` |
| `n != 0 and 10 / n > 0` | `0` | `E3012` | `E3020` | `E3020` |
| `n > 100 or n * 9223372036854775807 < 0 or true` | `101` | 통과 | `E3021` | `E3021` |

`ensures`도 같다. 같은 식을 함수 본문이나 `assert`에 쓰면 단축 평가와 `u64` 비교 모두 네 백엔드에서 올바르다.

## 영향과 원인

- 영향: Release와 WASM에서 계약 위반이 조용히 통과하거나 올바른 프로그램이 멈춘다.
- 원인: MLIR 경로의 [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)는 계약식을 함수 본문과 따로 하강한다.
  - `lower_contract_condition`은 `n > 5` 같은 단순 비교를 식의 텍스트에서 읽고 타입과 관계없이 부호 있는 비교를 쓴다.
  - `lower_hir_contract_expr`는 `and`와 `or`의 두 피연산자를 모두 계산하므로, 건너뛰어야 할 나눗셈과 오버플로 검사가 트랩한다.
- 명세상 제한이 아니라 구현 결함이다.

## 범위

### 포함

- `requires`와 `ensures`의 단축 평가와 부호 없는 정수의 대소 비교, 네 백엔드의 회귀 테스트.

### 제외

- 계약식의 함수·메서드 호출과 아직 하강하지 않는 식. [별도 계획](../2026-12-26-contract-clause-calls.md)과 [RFC-0030](../../rfcs/0030-contract-clause-calls.md)에서 다룬다.
- 구조체 `invariant`. 네이티브와 WASM이 해당 식을 `E4017`로 거부하거나 올바르게 처리한다.

## 관련 계약과 설계

- 명세: [계약](../../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트)의 평가 순서. 바꾸지 않는다.
- 설계: [LLVM 백엔드](../../design/codegen/llvm.md), [WASM 백엔드](../../design/codegen/wasm.md)
- 품질 기준: [백엔드 일치](../../quality/backend-parity.md)

## 수정 계획

1. [x] 네 백엔드의 현재 결과와 원인을 확인한다.
2. [x] 부호 없는 대소 비교를 타입이 있는 하강으로 보낸다.
3. [x] 건너뛴 피연산자의 정수 연산이 트랩하지 않게 한다.
4. [x] 통과, 위반, 트랩 사례를 네 백엔드에서 비교하는 회귀 테스트를 추가한다.
5. [x] 남은 관련 회귀를 실행한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 계약식 의미 | `cargo nextest run -p avocet-cli --test language_contract_conditions_e2e` | 네 백엔드에서 통과 | 4개 통과. 트랩 12가지. 수정 전 컴파일러에서는 픽스처가 Release에서 `E3020`, WASM에서 빌드 오류로 실패 |
| MLIR 크레이트 | `cargo nextest run -p avocet-codegen-mlir` | 모두 통과 | 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |
| 관련 E2E | 계약, LLVM, WASM 테스트 | 모두 통과 | 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |
| 정적 검사 | `cargo clippy -p avocet-codegen-mlir -p avocet-cli --all-targets -- -D warnings`, `cargo fmt --all --check` | 경고 0건 | 0건 |

## 위험과 복구

- 위반을 놓치던 프로그램은 Release와 WASM에서 `E3012`나 계약 위반으로 멈춘다.
- `requires a.len == b.len`을 이용한 경계 검사 제거가 유지되는지 확인한다.

## 결과

구현과 회귀 검증을 마쳤다. 계약식 의미와 정적 검사는 `8b13f0d`에 이 수정을 더한 격리 worktree에서 Windows x86-64로 실행했다.

- 부호 없는 정수의 대소 비교는 텍스트 경로를 쓰지 않고 타입이 있는 하강으로 보낸다.
- 계약식에서 지원하는 식은 트랩 말고는 부작용이 없다. 그래서 두 피연산자를 계속 한 줄로 하강하고, 건너뛴 쪽의 정수 연산에는 트랩하지 않는 입력(`0 op 0`, 나눗셈은 `0 / 1`)을 넣는다. 실제로 평가하는 피연산자는 원래 코드로 트랩한다.
- WASM에서 좁은 정수와 리터럴의 비교를 `i64`로 넓힌다. `n > 0 and n < 100`(`i32`)처럼 WASM이 거부하던 계약식도 빌드된다.
- LLVM Release의 지원 검사가 `bool`을 0이나 1로 넓히는 변환을 허용한다.
- 회귀 테스트: [`language_contract_conditions_e2e.rs`](../../../crates/avocet-cli/tests/language_contract_conditions_e2e.rs), [`contract_condition_semantics.avo`](../../../tests/ui/pass/contract_condition_semantics.avo)

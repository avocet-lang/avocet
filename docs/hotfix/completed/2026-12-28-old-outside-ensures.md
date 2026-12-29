# Hotfix: `ensures` 밖의 `old(...)`를 받아들여 잘못된 값을 냄

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S2` | 진단 항목: `IMP-5` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

함수 본문의 `old(balance)`가 `check`를 통과한다. 0.1.7은 진입 시점의 값이 아니라 0을, 최신 소스 빌드는 이미 바뀐 현재 값을 돌려준다. `requires`에 쓰면 `check`는 통과하고 빌드가 위치 없는 내부 오류로 끝난다.

### 기대 동작

`ensures` 밖의 `old`를 거부한다. 이 문서는 잘못된 `old(...)`에 쓰는 `E1027`을 기대값으로 정했다. 명세는 코드를 정하지 않으므로 구현하면서 다른 코드를 고르면 케이스도 고친다.

### 재현

케이스: [`testset/defects/old_outside_ensures.avo`](../../../testset/defects/old_outside_ensures.avo)

```avocet
fn withdraw(balance: mut i64, amount: i64) -> i64 {
    balance -= amount
    return old(balance)
}

test "old is only valid in a postcondition" {
    let mut balance = 100
    assert withdraw(balance, 30) == 100
}
```

```text
avocet test --offline testset/defects/old_outside_ensures.avo
```

```text
test "old is only valid in a postcondition" ... FAILED
error[E3099]: Assertion failed in test "old is only valid in a postcondition": assert withdraw(balance, 30) == 100.
  --> old_outside_ensures.avo:8:5
   | assert withdraw(balance, 30) == 100
   = assertion evaluated to false
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet test` (JIT) | 단언 실패 |
| `avocet run` (Debug) | 단언 실패 |
| `avocet run --release` | LLVM이 함수를 낮추지 못해 빌드 실패 |
| `avocet test`, 소스 `569390a` 빌드 | 단언 실패 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn withdraw(balance: mut i64, amount: i64) -> i64 {
    let before = balance
    balance -= amount
    return before
}

test "workaround" {
    let mut balance = 100
    assert withdraw(balance, 30) == 100
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`가 `old`의 안쪽 식만 검사하고 `ensures` 안에 있는지 확인하지 않는다. 본문에는 저장해 둔 진입 시점의 값이 없다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §5: “`ensures <expr>`: Postcondition. Reference entry values with `old(expr)`”. `old`는 사후 조건에만 정의된다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/old_outside_ensures.avo`](../../../testset/defects/old_outside_ensures.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 식을 검사하는 문맥에 사후 조건인지 표시하고, 그 밖의 `old`를 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `old_outside_ensures` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_spec_code_blocks_e2e` | 모두 통과 | 통과 |

## 결과

사후 조건을 검사하는 동안에만 정해지는 `ensures_result`로 문맥을 구분하고, 그 밖의 `old`를 `E1027`로 거부한다. 명세는 코드를 정하지 않았으므로 잘못된 `old(...)`의 기존 코드를 쓰고 영문·한국어 명세에 규칙을 적었다.

[`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 본문, `requires`, `invariant`, `test`에서 거부하는 것과 `ensures`의 중첩된 조건에서 허용하는 것을 확인한다.

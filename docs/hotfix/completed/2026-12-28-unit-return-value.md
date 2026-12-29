# Hotfix: `-> ()` 함수에서 `return ()`을 거부함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `TYP-9` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`E4001: Cannot return a value of type '()' from a function with no return type.` 함수에는 반환 타입이 적혀 있다.

### 기대 동작

반환 타입과 같은 `()` 값을 받는다.

### 재현

케이스: [`testset/defects/unit_return_value.avo`](../../../testset/defects/unit_return_value.avo)

```avocet
fn record(log: mut [str], entry: str) -> () {
    if entry == "" {
        return ()
    }
    log.push(entry)
}

test "a unit function returns the unit value" {
    let mut log: [str] = []
    record(log, "")
    record(log, "start")
    assert log == ["start"]
}
```

```text
avocet test --offline testset/defects/unit_return_value.avo
```

```text
error[E4001]: Cannot return a value of type '()' from a function with no return type.
  --> unit_return_value.avo:3:16
   | return ()
   = unexpected return value
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4001 |
| `avocet run` (Debug) | E4001 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn record(log: mut [str], entry: str) -> () {
    if entry == "" {
        return
    }
    log.push(entry)
}

test "workaround" {
    let mut log: [str] = []
    record(log, "")
    assert log.len == 0
}
```

## 영향과 원인

- 영향받는 타깃: 타입 검사를 거치는 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 `return` 검사가 반환 타입이 `()`이면 값의 타입과 관계없이 식이 있는 `return`을 모두 거부한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §1 규칙 4: “Functions returning `()` may omit `-> ()`”. 따라서 `-> ()`를 적을 수 있고 `()`는 그 타입의 값이다. EBNF의 `ReturnStmt`는 `return Expr`를 허용한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/unit_return_value.avo`](../../../testset/defects/unit_return_value.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 값의 타입이 `()`이면 허용한다. 다른 타입은 지금처럼 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `unit_return_value` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::unit_returns` | 모두 통과 | 통과 |

## 결과

`return` 검사는 반환 타입이 `()`이면 식의 타입을 보지 않고 거부했다. 이제 식을 검사해 타입이 `()`이면 받고, 다른 타입은 지금처럼 `E4001`로 거부한다. MIR은 식을 평가하되 `()`에는 반환 슬롯이 없으므로 값을 저장하지 않는다.

[`unit_returns.avo`](../../../crates/avocet-cli/tests/defect_edges/unit_returns.avo)가 메서드, 부작용이 있는 호출의 반환, `Result<(), str>`를 네 백엔드에서 확인하고, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 거부하는 형태를 확인한다. 하네스에는 재현 코드가 다루지 않는 형태를 실행하는 `edges` 목록을 추가했다.

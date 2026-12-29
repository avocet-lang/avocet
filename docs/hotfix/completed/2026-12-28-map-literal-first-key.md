# Hotfix: 맵 리터럴의 첫 키가 식이면 블록으로 읽음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `PAR-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`{-1: "below"}`처럼 첫 키가 음수, 괄호, 호출, 필드 접근이면 `E1023`이다. 같은 키를 둘째 자리에 두면 통과한다.

### 기대 동작

첫 키의 형태와 관계없이 맵 리터럴로 읽는다.

### 재현

케이스: [`testset/defects/map_literal_first_key.avo`](../../../testset/defects/map_literal_first_key.avo)

```avocet
fn code(level: i64) -> i64 {
    return level * 10
}

test "a map literal can start with a negative key" {
    let labels = {-1: "below", 0: "ground"}
    assert labels[-1] == "below"
    assert labels.len == 2
}

test "a map literal can start with a computed key" {
    let labels = {code(1): "ten", 0: "zero"}
    assert labels[10] == "ten"
}
```

```text
avocet test --offline testset/defects/map_literal_first_key.avo
```

```text
error[E1023]: Expected expression, found ':'.
  --> map_literal_first_key.avo:6:21
   | let labels = {-1: "below", 0: "ground"}
   = expected an expression here
error[E1023]: Expected expression, found ','.
  --> map_literal_first_key.avo:6:30
   | let labels = {-1: "below", 0: "ground"}
   = expected an expression here
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E1023 |
| `avocet run` (Debug) | E1023 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let labels = {0: "ground", -1: "below"}
    assert labels[-1] == "below"
}
```

## 영향과 원인

- 영향받는 타깃: 구문 분석이므로 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-parser/src/parser.rs`의 `looks_like_map_lit`은 `{` 다음 토큰 하나가 리터럴이나 이름이고 그다음이 `:`일 때만 맵으로 본다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2 Collections의 `{K: V}` 리터럴과 §3 “Maps accept `i64`, `bool`, and `str` keys”. EBNF의 `MapLit`에는 키 식의 제한이 없다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/map_literal_first_key.avo`](../../../testset/defects/map_literal_first_key.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 첫 식을 읽은 뒤 `:`이 이어지는지로 판정하거나, 괄호 짝을 맞춰 가며 같은 깊이의 `:`을 찾는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `map_literal_first_key` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-parser` 전체, `cli_fmt_e2e`, `language_spec_code_blocks_e2e`, `language_generic_inference_e2e`, `language_function_values_e2e` | 모두 통과 | 통과 |

## 결과

`looks_like_map_lit`은 `{` 뒤의 토큰을 훑어, 피연산자 다음에 같은 깊이의 `:`이 나오면 맵으로 판정한다. 괄호, 대괄호, 중괄호의 짝을 맞추고 클로저 매개변수의 `:`은 세지 않는다. 문장을 시작하는 토큰이나 줄바꿈으로 식이 끝나면 블록이다. 되돌아가며 두 번 읽지 않으므로 진단이 중복되지 않는다.

[`expression_tests.rs`](../../../crates/avocet-parser/tests/expression_tests.rs)의 `a_map_literal_can_start_with_any_key`가 맵 14개와 블록 9개의 형태를 확인한다. 의미론과 백엔드 변경은 없다.

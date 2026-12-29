# Hotfix: 조건식 안의 호출 인자에 구조체 리터럴을 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `PAR-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`if fits(Size { w: 1, h: 2 })`가 `E1025`로 실패한다. `match`, `while`, `for`도 같고 리스트 리터럴 안에서도 같다.

### 기대 동작

괄호나 대괄호 안은 블록의 `{`와 헷갈릴 여지가 없으므로 받아들인다.

### 재현

케이스: [`testset/defects/struct_literal_in_condition_call.avo`](../../../testset/defects/struct_literal_in_condition_call.avo)

```avocet
struct Size {
    w: i64
    h: i64
}

fn area(size: Size) -> i64 {
    return size.w * size.h
}

test "a call in an if condition takes a struct literal" {
    let mut large = false
    if area(Size { w: 4, h: 5 }) > 10 {
        large = true
    }
    assert large
}

test "a call in a match value takes a struct literal" {
    let label = match area(Size { w: 1, h: 2 }) {
        2 => "two"
        _ => "other"
    }
    assert label == "two"
}
```

```text
avocet test --offline testset/defects/struct_literal_in_condition_call.avo
```

```text
error[E1025]: Unclosed delimiter '('; expected ')', found '{'.
  --> struct_literal_in_condition_call.avo:12:18
   | if area(Size { w: 4, h: 5 }) > 10 {
   = expected ')' here
error[E1023]: Expected expression, found ':'.
  --> struct_literal_in_condition_call.avo:12:21
   | if area(Size { w: 4, h: 5 }) > 10 {
   = expected an expression here
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E1025 |
| `avocet run` (Debug) | E1025 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
struct Size {
    w: i64
    h: i64
}

fn area(size: Size) -> i64 {
    return size.w * size.h
}

test "workaround" {
    let s = Size { w: 4, h: 5 }
    assert if area(s) > 10 { true } else { false }
}
```

## 영향과 원인

- 영향받는 타깃: 구문 분석이므로 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-parser/src/parser.rs`의 `parse_expr_no_struct_lit`이 `allow_struct_lit`을 끈다. 괄호로 묶은 식은 이 값을 다시 켜지만 호출 인자와 리스트 원소는 켜지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: EBNF의 `IfExpr`와 `MatchExpr`는 임의의 `Expr`를 받고, `ArgList`의 `Expr`에는 `StructLit`이 포함된다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/struct_literal_in_condition_call.avo`](../../../testset/defects/struct_literal_in_condition_call.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 호출 인자, 인덱스, 리스트 원소를 읽는 동안 `allow_struct_lit`을 켜고 끝나면 되돌린다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `struct_literal_in_condition_call` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-parser` 전체, `cli_fmt_e2e`, `language_spec_code_blocks_e2e`, `language_generic_inference_e2e`, `language_function_values_e2e` | 모두 통과 | 통과 |

## 결과

호출 인자, 인덱스, 리스트 원소, `old(...)`를 읽는 동안 `allow_struct_lit`을 켜고 끝나면 되돌리는 `parse_delimited`를 추가했다. 호출 인자를 읽는 두 곳의 같은 반복문은 `parse_call_args`로 합쳤다. 괄호 밖의 `{`는 계속 블록을 연다.

포매터는 파서의 제한에 맞춰 이 자리의 구조체 리터럴에 괄호를 붙이고 있었다. 이제 필요하지 않으므로 붙이지 않는다. `fmt_tests`의 기대값 한 개를 이에 맞게 바꿨다.

[`expression_tests.rs`](../../../crates/avocet-parser/tests/expression_tests.rs)의 `delimiters_in_a_head_allow_struct_literals`가 `if`, `while`, `for`, `match`의 분석과 포매터 왕복을 확인한다. 의미론과 백엔드 변경은 없다.

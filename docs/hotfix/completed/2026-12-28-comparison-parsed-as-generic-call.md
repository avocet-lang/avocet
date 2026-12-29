# Hotfix: 비교식 두 개를 제네릭 호출로 읽음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `PAR-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`both(a < b, c > (d))`에서 `a<b, c>(d)`라는 제네릭 호출을 만들어 `E4005`를 낸다.

### 기대 동작

인자 두 개를 각각 비교식으로 읽는다.

### 재현

케이스: [`testset/defects/comparison_parsed_as_generic_call.avo`](../../../testset/defects/comparison_parsed_as_generic_call.avo)

```avocet
fn both(left: bool, right: bool) -> bool {
    return left and right
}

test "spaced comparisons are separate arguments" {
    let low = 1
    let mid = 2
    let high = 9
    assert both(low < mid, high > (mid + 1))
}
```

```text
avocet test --offline testset/defects/comparison_parsed_as_generic_call.avo
```

```text
test "spaced comparisons are separate arguments" ... FAILED
error[E4005]: Expression of type 'i64' is not callable.
  --> comparison_parsed_as_generic_call.avo:9:17
   | assert both(low < mid, high > (mid + 1))
   = not a function
error[E4017]: Native code generation does not support Calls through a function value yet.
  --> comparison_parsed_as_generic_call.avo:9:17
   | assert both(low < mid, high > (mid + 1))
   = called through a function value
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4003 |
| `avocet run` (Debug) | E4003 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn both(left: bool, right: bool) -> bool {
    return left and right
}

test "workaround" {
    let low = 1
    let mid = 2
    let high = 9
    assert both(low < mid, (high > (mid + 1)))
}
```

## 영향과 원인

- 영향받는 타깃: 구문 분석이므로 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-parser/src/parser.rs`의 `looks_like_generic_call`은 `<`가 이름에 붙었는지(`adjacent`)를 받지만, `>` 뒤에 `(`가 오면 붙지 않은 경우에도 호출로 판정한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: EBNF의 `InstSuffix` 설명: 식에서 타입 인자를 여는 `<`는 이름에 붙어 있어야 한다. `a < b`처럼 띄어 쓴 `<`는 비교다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/comparison_parsed_as_generic_call.avo`](../../../testset/defects/comparison_parsed_as_generic_call.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `adjacent`가 거짓이면 제네릭 호출로 보지 않는다. `ident <T>(x)`처럼 띄어 쓴 기존 코드가 있는지 먼저 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `comparison_parsed_as_generic_call` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-parser` 전체, `cli_fmt_e2e`, `language_spec_code_blocks_e2e`, `language_generic_inference_e2e`, `language_function_values_e2e` | 모두 통과 | 통과 |

## 결과

`looks_like_generic_call`을 `<`가 이름에 붙었을 때만 호출한다. 띄어 쓴 `<`는 뒤에 무엇이 오든 비교식이다. 판정 함수 안의 `adjacent` 분기는 필요 없어져 제거했다.

저장소의 `.avo` 파일과 문서 예제에 `이름 <T>(x)`처럼 띄어 쓴 제네릭 호출은 없다. 문법의 `CallSuffix` 설명과 `>>` 설명에 같은 규칙을 적었다. 구문 분석의 결함이므로 백엔드 변경은 없다.

[`expression_tests.rs`](../../../crates/avocet-parser/tests/expression_tests.rs)의 `a_spaced_less_than_compares`가 인자 수와 타입 인자 수를 확인한다.

# Hotfix: 타입 자리의 `T??`를 해석하지 못함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `LEX-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`i64??`를 쓰면 `E1020`으로 거부한다.

### 기대 동작

`(i64?)?`와 같은 타입으로 읽는다.

### 재현

케이스: [`testset/defects/double_optional_type.avo`](../../../testset/defects/double_optional_type.avo)

```avocet
fn describe(value: i64??) -> str {
    return match value {
        Some(Some(n)) => "value {n}"
        Some(none) => "stored none"
        none => "missing"
    }
}

test "a stored none differs from a missing value" {
    assert describe(Some(none)) == "stored none"
    assert describe(none) == "missing"
}
```

```text
avocet test --offline testset/defects/double_optional_type.avo
```

```text
error[E1020]: Expected ',' or ')' in parameter list, found '??'.
  --> double_optional_type.avo:1:23
   | fn describe(value: i64??) -> str {
   = expected ',' or ')'
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E1020 |
| `avocet run` (Debug) | E1020 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn d(value: (i64?)?) -> i64 {
    return match value {
        Some(Some(n)) => n
        Some(none) => 1
        none => 2
    }
}

test "workaround" {
    assert d(Some(none)) == 1
    assert d(none) == 2
}
```

## 영향과 원인

- 영향받는 타깃: 구문 분석이므로 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): 어휘 분석이 `??`를 병합 연산자 토큰 하나로 묶고, `crates/avocet-parser/src/parser.rs`에서 `QuestionQuestion`은 이항 연산자로만 쓰인다. 타입 파서가 이 토큰을 `?` 두 개로 나누지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §6 Current backend limitations: “payloads up to two words (including `Id<T>??`, …)”. 문법도 `Type "?"`의 반복을 허용한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/double_optional_type.avo`](../../../testset/defects/double_optional_type.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 타입 뒤의 `??`를 `?` 두 개로 읽는다. 제네릭을 닫는 `>>`를 나누는 처리와 같은 방식을 쓴다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `double_optional_type` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-parser` 전체, `cli_fmt_e2e`, `language_spec_code_blocks_e2e`, `language_generic_inference_e2e`, `language_function_values_e2e` | 모두 통과 | 통과 |

## 결과

타입 뒤의 `??` 토큰을 `?` 두 개로 읽는다. 식의 타입 인자를 판정하는 `looks_like_generic_call`도 `??`를 받으므로 `g<i64??>(x)`를 쓸 수 있다. 안쪽 타입의 위치는 첫 `?`까지다. `a < b ?? c`의 `??`는 계속 병합 연산자다.

`avocet fmt`는 기존처럼 `(i64?)?`로 적는다. 문법의 타입 규칙에 `T??`의 뜻을 적었다.

[`expression_tests.rs`](../../../crates/avocet-parser/tests/expression_tests.rs)의 `a_type_can_be_optional_twice`가 매개변수, 리스트, 맵 값, 타입 인자를 확인한다. 의미론과 백엔드 변경은 없다.

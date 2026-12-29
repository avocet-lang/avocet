# Hotfix: 중첩 튜플의 원소를 `t.0.1`로 읽을 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-6` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`t.0.1`을 `E1021`로 거부한다. 진단은 `.` 뒤에서 실수 `0.1`을 찾았다고 알린다.

### 기대 동작

`(t.0).1`과 같은 원소를 읽는다.

### 재현

케이스: [`testset/defects/nested_tuple_index.avo`](../../../testset/defects/nested_tuple_index.avo)

```avocet
test "nested tuple elements are read with chained indexes" {
    let t = ((1, 2), 3)
    assert t.0.1 == 2
}

test "nested tuple elements are assigned with chained indexes" {
    let mut t = ((1, 2), 3)
    t.0.1 = 5
    assert t == ((1, 5), 3)
}
```

```text
avocet test --offline testset/defects/nested_tuple_index.avo
```

```text
error[E1021]: Expected field or method name after '.', found float '0.1'.
  --> nested_tuple_index.avo:3:14
   | assert t.0.1 == 2
   = expected field or method name after '.'
error[E1021]: Expected field or method name after '.', found float '0.1'.
  --> nested_tuple_index.avo:8:7
   | t.0.1 = 5
   = expected field or method name after '.'
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E1021` |
| `avocet test` (JIT) | `E1021` |
| `avocet run` (Debug) | `E1021` |
| `avocet test`, 소스 `569390a` 빌드 | `E1021` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let t = ((1, 2), 3)
    assert (t.0).1 == 2
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): 어휘 분석기의 `lex_number`가 `.` 뒤의 `0.1`을 실수 리터럴 하나로 읽고, `crates/avocet-parser/src/parser.rs`의 필드 접근은 이 토큰을 나누지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2: 튜플 원소는 `t.0`으로 접근한다. §3 규칙 2는 `mut` 인자로 필드와 튜플 원소를 이어 쓴 위치를 허용한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/nested_tuple_index.avo`](../../../testset/defects/nested_tuple_index.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 필드 접근에서 실수 토큰의 원문이 `숫자.숫자`이면 인덱스 두 개로 나눈다. `1e3` 같은 표기는 계속 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `nested_tuple_index` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-parser` 전체, `cli_fmt_e2e`, `language_spec_code_blocks_e2e`, `language_generic_inference_e2e`, `language_function_values_e2e` | 모두 통과 | 통과 |

## 결과

필드 접근에서 `.` 뒤의 실수 토큰이 `숫자.숫자`이면 필드 접근 두 개로 나누고 위치를 각각 붙인다. `1e3`, `0.1e3`, `0.1_0`은 계속 거부한다. 읽기와 대입이 같은 경로를 쓴다. 문법의 `FieldSuffix`에는 튜플 인덱스가 빠져 있어 함께 적었다.

[`expression_tests.rs`](../../../crates/avocet-parser/tests/expression_tests.rs)의 `tuple_indexes_can_be_chained`가 세 단계 이상의 접근, 두 자리 인덱스, 포매터 왕복을 확인한다. 의미론과 백엔드 변경은 없다.

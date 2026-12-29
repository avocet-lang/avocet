# Hotfix: 식 안의 타입 인자에 함수 타입을 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`Pool.new<fn(i64) -> i64>()`를 `E1023`으로 거부한다. 리스트, 맵, 튜플, 옵션 타입은 같은 자리에 쓸 수 있다.

### 기대 동작

함수 타입도 타입 인자로 읽는다.

### 재현

케이스: [`testset/defects/function_type_argument.avo`](../../../testset/defects/function_type_argument.avo)

```avocet
test "a function type is an explicit type argument" {
    let mut steps = Pool.new<fn(i64) -> i64>()
    let id = steps.insert(|x| x + 1)
    let result = match steps.get(id) {
        Some(step) => step(4)
        none => 0
    }
    assert result == 5
}
```

```text
avocet test --offline testset/defects/function_type_argument.avo
```

```text
error[E1023]: Expected expression, found 'fn'.
  --> function_type_argument.avo:2:30
   | let mut steps = Pool.new<fn(i64) -> i64>()
   = expected an expression here
error[E1023]: Expected expression, found 'fn'.
  --> function_type_argument.avo:2:30
   | let mut steps = Pool.new<fn(i64) -> i64>()
   = expected an expression here
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E1023` |
| `avocet test` (JIT) | `E1023` |
| `avocet run` (Debug) | `E1023` |
| `avocet test`, 소스 `569390a` 빌드 | `E1023` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
struct Step {
    run: fn(i64) -> i64
}

test "workaround" {
    let mut steps = Pool.new<Step>()
    let id = steps.insert(Step { run: |x| x + 1 })
    let result = match steps.get(id) {
        Some(step) => step.run(4)
        none => 0
    }
    assert result == 5
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-parser/src/parser.rs`의 `looks_like_generic_call`이 `<` 뒤의 토큰을 훑어 타입 인자인지 판단하는데, 허용 목록에 `fn`과 `->`가 없어 비교 연산으로 읽는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Function value: “Records (also generic ones), enum payloads, lists, maps, tuples and optionals store function values”. 타입 인자를 적는 `Pool.new<T>()` 형식도 명세에 있다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/function_type_argument.avo`](../../../testset/defects/function_type_argument.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 허용 목록에 함수 타입의 토큰을 넣고, `a < b`와 구분되는지 기존 비교식 케이스로 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `function_type_argument` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-parser` 전체, `cli_fmt_e2e`, `language_spec_code_blocks_e2e`, `language_generic_inference_e2e`, `language_function_values_e2e` | 모두 통과 | 통과 |

## 결과

`looks_like_generic_call`의 허용 목록에 `fn`과 `->`를 넣었다. `fn`은 비교식의 피연산자가 될 수 없으므로 `a < b`와 헷갈리지 않는다. `make<fn() -> i64>`처럼 호출하지 않는 함수 값에도 쓸 수 있다.

[`expression_tests.rs`](../../../crates/avocet-parser/tests/expression_tests.rs)의 `a_function_type_is_a_type_argument`가 옵션, 중첩 제네릭, 여러 인자를 확인한다. 의미론과 백엔드 변경은 없다.

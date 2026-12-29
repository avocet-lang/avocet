# Hotfix: `mut` 매개변수가 있는 함수를 값으로 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S4` | 진단 항목: `IMP-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`let step = increment`처럼 `mut` 매개변수가 있는 함수를 변수에 담으면 `E4017`이 된다. 함수 타입에도 `mut`를 적을 수 없어 `fn(mut i64)`는 `E1022`가 된다.

### 기대 동작

함수를 값으로 저장하고, 간접 호출이 호출한 쪽의 변수를 바꾼다.

### 재현

케이스: [`testset/defects/function_value_mut_parameter.avo`](../../../testset/defects/function_value_mut_parameter.avo)

```avocet
fn increment(x: mut i64) {
    x += 1
}

test "a function with a mut parameter is a value" {
    let step = increment
    let mut n = 1
    step(n)
    assert n == 2
}
```

```text
avocet test --offline testset/defects/function_value_mut_parameter.avo
```

```text
test "a function with a mut parameter is a value" ... FAILED
error[E4017]: Native code generation does not support Function values (a function used as a value) yet.
  --> function_value_mut_parameter.avo:6:16
   | let step = increment
   = function used as a value
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4017` |
| `avocet test` (JIT) | `E4017` |
| `avocet run` (Debug) | `E4017` |
| `avocet test`, 소스 `569390a` 빌드 | `E4017` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn increment(x: i64) -> i64 {
    return x + 1
}

test "workaround" {
    let step = increment
    let mut n = 1
    n = step(n)
    assert n == 2
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-parser/src/parser.rs`의 `parse_type`은 함수 타입의 매개변수에서 `mut`를 읽지 않는다. `crates/avocet-mir/src/codegen_support.rs`는 이런 `FnRef`를 지원하지 않는 식으로 보고한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Function value: 함수는 값이며 “an indirect call follows the ownership rules of a direct call”. 이 규칙은 `mut` 인자가 있어야 의미가 있다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/function_value_mut_parameter.avo`](../../../testset/defects/function_value_mut_parameter.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 함수 타입의 표기와 내부 표현에 `mut`를 추가하고 간접 호출의 전달 방식을 정한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `function_value_mut_parameter` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `avocet-mir`의 `mutable_receiver_tests`, `language_defect_cases_e2e`의 `edges::mut_function_values`(JIT, Debug, LLVM Release, WASM) | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-hir`와 `avocet-mir`의 전체 테스트, `avocet-codegen-mlir`의 WASM 테스트, `avocet-cli`에서 이름에 `function_value`, `closure`, `callback`이 있는 테스트 | 모두 통과 | 통과 |

## 결과

원인은 문서에 적은 대로다. 함수 타입의 표기와 내부 표현은 [클로저의 `mut` 매개변수](2026-12-28-closure-mut-parameter.md)를 고치면서 넣었다. 여기서는 이름으로 쓴 함수의 타입에 `mut`를 남기고, 이런 함수에도 간접 호출용 어댑터를 만든다. 다른 모듈의 함수와 `set<str>` 같은 제네릭 인스턴스도 같은 경로를 쓴다.

`xs.map(plus)`처럼 값을 넘겨 호출하는 곳에 `mut` 매개변수가 있는 함수를 쓰면 `E4001`이다. 클로저와 달리 함수의 선언이 변수를 요구하므로 복사본으로 바꿔 부르지 않는다.

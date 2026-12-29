# Hotfix: 표준 라이브러리 함수를 값으로 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`let root = std.math.sqrt`를 `E4002`(정의되지 않은 심볼 `std`)와 `E4017`로 거부한다. `std.path.normalize`, `std.fs.exists`도 같다. 사용자 모듈의 공개 함수는 값으로 쓸 수 있다.

### 기대 동작

표준 함수를 값으로 저장하고 호출한다.

### 재현

케이스: [`testset/defects/std_function_value.avo`](../../../testset/defects/std_function_value.avo)

```avocet
test "a standard library function is a value" {
    let root = std.math.sqrt
    let clean = std.path.normalize
    let value: f64 = root(4.0)
    assert value == 2.0
    assert clean("a/./b") == "a/b"
}
```

```text
avocet test --offline testset/defects/std_function_value.avo
```

```text
test "a standard library function is a value" ... FAILED
error[E4002]: Undefined symbol 'std'.
  --> std_function_value.avo:3:17
   | let clean = std.path.normalize
   = 'std' is not defined in this scope
error[E4017]: Native code generation does not support Calls through a function value yet.
  --> std_function_value.avo:4:22
   | let value: f64 = root(4.0)
   = called through a function value
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4002` |
| `avocet test` (JIT) | `E4002` |
| `avocet run` (Debug) | `E4002` |
| `avocet test`, 소스 `569390a` 빌드 | `E4002` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let root = |x: f64| std.math.sqrt(x)
    assert root(4.0) == 2.0
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 표준 함수는 호출식에서만 이름으로 찾아 내장 연산으로 낮추는 것으로 보인다. 값의 자리에서는 `std`를 일반 심볼로 찾다가 실패한다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Function value: “another module's public function”도 함수 값이다. §2 Core Library는 표준 함수를 모듈의 함수로 정의한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/std_function_value.avo`](../../../testset/defects/std_function_value.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 값의 자리에 온 표준 함수를 같은 시그니처의 람다로 감싸거나 심볼을 만든다. 비동기 함수는 `E4029`로 계속 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `std_function_value` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::std_function_values`(JIT, Debug, LLVM Release, WASM) | 모두 통과 | 통과 |

## 결과

가설대로였다. 표준 함수는 호출식에서만 찾았고, 값의 자리에서는 `std`를 일반 심볼로 찾았다. 이제 값의 자리에 온 표준 함수는 시그니처가 같은 람다가 된다. 람다의 본문은 원래 호출이므로 백엔드는 바꾸지 않았다.

시그니처가 하나가 아닌 함수(`std.json.stringify` 등)는 값의 타입을 정할 수 없어 `E4001`로 거부하고 클로저를 쓰라고 안내한다. 별칭으로 쓴 없는 이름(`path.normalise`)을 값의 자리에서 오류 없이 받던 문제도 같이 고쳤다.

[`std_function_values.avo`](../../../crates/avocet-cli/tests/defect_edges/std_function_values.avo)가 저장, 전달, 어댑터, 기대 타입을 네 백엔드에서, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 세 진단을 확인한다.

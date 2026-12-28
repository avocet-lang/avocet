# Hotfix: 클로저의 `mut` 매개변수가 호출한 쪽의 변수를 바꾸지 않음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S2` | 진단 항목: `IMP-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`|x: mut i64| { x += 1 }`은 오류 없이 컴파일되지만, 호출한 뒤에도 변수의 값이 그대로다.

### 기대 동작

일반 함수처럼 호출한 쪽의 변수가 바뀐다. 지원하지 않는다면 클로저 선언에서 거부해야 한다.

### 재현

케이스: [`testset/defects/closure_mut_parameter.avo`](../../testset/defects/closure_mut_parameter.avo)

```avocet
test "a closure updates its mut argument" {
    let increment = |x: mut i64| { x += 1 }
    let mut n = 1
    increment(n)
    assert n == 2
}
```

```text
avocet test --offline testset/defects/closure_mut_parameter.avo
```

```text
test "a closure updates its mut argument" ... FAILED
error[E3099]: Assertion failed in test "a closure updates its mut argument": assert n == 2.
  --> closure_mut_parameter.avo:5:5
   | assert n == 2
   = assertion evaluated to false
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet test` (JIT) | 단언 실패 |
| `avocet run` (Debug) | 단언 실패 |
| `avocet run --release` | 단언 실패 |
| `avocet test`, 소스 `569390a` 빌드 | 단언 실패 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn increment(x: mut i64) {
    x += 1
}

test "workaround" {
    let mut n = 1
    increment(n)
    assert n == 2
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(가설): 클로저 매개변수의 `mut`를 구문으로는 받지만 함수 타입에 남기지 않아, 간접 호출이 값을 복사해 넘기는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Function value: “an indirect call follows the ownership rules of a direct call”. §3 규칙 2: `mut`는 “mutating the caller's variable in place”에 쓴다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/closure_mut_parameter.avo`](../../testset/defects/closure_mut_parameter.avo)

## 수정 계획

1. [ ] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 함수 타입에 매개변수의 `mut`를 넣고, 간접 호출에서 변수의 주소를 넘긴 뒤 배타 규칙(`E2041`, `E2042`)을 검사한다. [함수 값의 `mut` 매개변수](2026-12-28-function-value-mut-parameter.md)와 함께 설계한다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “a closure updates its mut argument” 통과 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.

# Hotfix: 컬렉션 메서드에 variant 생성자와 클로저 변수를 넘길 수 없음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S4` | 진단 항목: `IMP-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`[1, 2].map(Command.Set)`을 `E4001`로 거부한다. 클로저를 담은 변수도 같다. 함수 이름과 클로저 리터럴은 받는다.

### 기대 동작

모든 함수 값을 받는다.

### 재현

케이스: [`testset/defects/variant_constructor_adapter.avo`](../../testset/defects/variant_constructor_adapter.avo)

```avocet
enum Command {
    Set(i64)
    Reset
}

test "map accepts a variant constructor" {
    let commands = [1, 2].map(Command.Set)
    assert commands == [Command.Set(1), Command.Set(2)]
}

test "map accepts a closure held by a variable" {
    let double = |x: i64| x * 2
    assert [1, 2].map(double) == [2, 4]
}
```

```text
avocet test --offline testset/defects/variant_constructor_adapter.avo
```

```text
test "map accepts a variant constructor" ... FAILED
test "map accepts a closure held by a variable" ... FAILED
error[E4001]: Collection methods take a closure literal ('|x| ...') or a function name, not a closure stored in a variable.
  --> variant_constructor_adapter.avo:7:31
   | let commands = [1, 2].map(Command.Set)
   = pass the closure literal directly
error[E4001]: Collection methods take a closure literal ('|x| ...') or a function name, not a closure stored in a variable.
  --> variant_constructor_adapter.avo:13:23
   | assert [1, 2].map(double) == [2, 4]
   = pass the closure literal directly
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4001` |
| `avocet test` (JIT) | `E4001` |
| `avocet run` (Debug) | `E4001` |
| `avocet test`, 소스 `569390a` 빌드 | `E4001` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
enum Command {
    Set(i64)
    Reset
}

test "workaround" {
    let double = |x: i64| x * 2
    assert [1, 2].map(|n| Command.Set(n)) == [Command.Set(1), Command.Set(2)]
    assert [1, 2].map(|x| double(x)) == [2, 4]
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower/core_methods.rs`가 인자로 람다 식과 `FnRef`만 받고, 나머지 식은 진단으로 거부한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Function value: “a tuple variant constructor or a lambda”도 함수 값이다. 표의 예에 `Msg.Set`이 있다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/variant_constructor_adapter.avo`](../../testset/defects/variant_constructor_adapter.avo)

## 수정 계획

1. [ ] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 그 밖의 함수 값은 간접 호출하는 클로저로 감싸서 넘긴다. 값은 어댑터를 호출하기 전에 한 번만 평가한다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “map accepts a variant constructor” 통과, “map accepts a closure held by a variable” 통과 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.

# Hotfix: `any`·`all`·`find`가 순회 중에 바뀐 원본을 읽음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S1` | 진단 항목: `OWN-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

클로저가 원본을 비우면 순회가 끊겨 틀린 답을 낸다. 원본에 `push`하면 끝나지 않고 메모리를 계속 쓴다. `map`, `filter`, `fold`, `count`, `for`는 올바르다.

### 기대 동작

호출한 시점의 리스트를 끝까지 순회한다.

### 재현

케이스: [`testset/defects/predicate_source_mutation.avo`](../../../testset/defects/predicate_source_mutation.avo)

```avocet
test "any visits the list it was called on" {
    let mut queue = [1, 2, 3]
    let found = queue.any(|x| {
        queue.clear()
        x == 3
    })
    assert found
}

test "all visits the list it was called on" {
    let mut queue = [1, 2, 3]
    let small = queue.all(|x| {
        queue.clear()
        x < 3
    })
    assert not small
}

test "find visits the list it was called on" {
    let mut queue = [1, 2, 3]
    let found = queue.find(|x| {
        queue.clear()
        x == 3
    })
    assert found == Some(3)
}
```

```text
avocet test --offline testset/defects/predicate_source_mutation.avo
```

```text
test "any visits the list it was called on" ... FAILED
test "all visits the list it was called on" ... FAILED
test "find visits the list it was called on" ... FAILED
error[E3099]: Assertion failed in test "any visits the list it was called on": assert found.
  --> predicate_source_mutation.avo:7:5
   | assert found
   = assertion evaluated to false
error[E3099]: Assertion failed in test "all visits the list it was called on": assert not small.
  --> predicate_source_mutation.avo:16:5
   | assert not small
   = assertion evaluated to false
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 단언 실패 |
| `avocet run --release` | 단언 실패 |

### 끝나지 않는 변형

```avocet
let y = xs.any(|x| {
    xs.push(3)
    x == 9
})
```

리스트가 계속 늘어나 메모리를 소진하므로 회귀 케이스에는 넣지 않았다. 실행할 때는 시간과 메모리를 제한한다.

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let mut queue = [1, 2, 3]
    let items = queue
    let found = items.any(|x| {
        queue.clear()
        x == 3
    })
    assert found
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower/core_methods.rs`의 `scan`이 `bind`를 쓴다. `bind`는 수신자가 지역 변수면 사본 없이 그 변수를 다시 읽는다. 나중에 바뀔 수 있는 변수를 임시 값에 담는 `bind_before`가 이미 있다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §5: 수신자를 포함한 피연산자는 한 번 평가하며 “Each keeps the value it had when it was evaluated, even if a later operand changes the variable it came from”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/predicate_source_mutation.avo`](../../../testset/defects/predicate_source_mutation.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `expand_unary`의 `any`·`all`·`find`에서 클로저를 고려해 `bind_before`로 수신자를 고정한다. 클로저에 부작용이 없으면 지금처럼 사본을 만들지 않는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `predicate_source_mutation` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::predicate_receivers`, `edges::receiver_snapshots` | 모두 통과 | 통과 |

## 결과

`any`·`all`·`find`를 펼치는 `scan`과 병합 정렬이 수신자를 `bind`로 다뤄 순회할 때마다 변수를 다시 읽었다. 뒤에 오는 식이 변수를 바꾸는지 확인하는 `bind_before`로 바꾸고, 이 확인이 클로저 본문도 보게 했다. 클로저에 부작용이 없으면 이전과 같이 사본을 만들지 않는다.

같은 유형을 찾다가 `sort_by`에서도 같은 결함을 확인해 함께 고쳤다. [`predicate_receivers.avo`](../../../crates/avocet-cli/tests/defect_edges/predicate_receivers.avo)는 네 백엔드에서, [`receiver_snapshots.avo`](../../../crates/avocet-cli/tests/defect_edges/receiver_snapshots.avo)는 `sort_by`를 지원하지 않는 WASM을 뺀 네이티브에서 확인한다.

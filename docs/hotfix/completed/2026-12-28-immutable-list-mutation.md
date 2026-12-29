# Hotfix: 불변 리스트를 변경 메서드로 바꿀 수 있음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S1` | 진단 항목: `OWN-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`let` 변수, 읽기 전용 매개변수, 클로저 캡처에 다섯 메서드를 모두 호출할 수 있다. 매개변수를 바꾸면 **호출자의 값이 바뀐다.** 캡처한 리스트에 `clear`나 `pop`을 호출하면 메모리 감사가 `double_free=1`을 보고한다. 맵과 풀의 같은 메서드는 `E2042`로 거부한다.

### 기대 동작

수신자가 가변 자리가 아니면 `E2042`로 거부한다.

### 재현

케이스: [`testset/defects/immutable_list_mutation.avo`](../../../testset/defects/immutable_list_mutation.avo)

```avocet
fn first_after_clear(items: [i64]) -> i64 {
    items.clear()
    return items.len
}

test "a read-only parameter cannot clear the caller's list" {
    let items = [1, 2, 3]
    let _ = first_after_clear(items)
    assert items.len == 3
}
```

```text
avocet test --offline testset/defects/immutable_list_mutation.avo
```

```text
test "a read-only parameter cannot clear the caller's list" ... FAILED
error[E3099]: Assertion failed in test "a read-only parameter cannot clear the caller's list": assert items.len == 3.
  --> immutable_list_mutation.avo:9:5
   | assert items.len == 3
   = assertion evaluated to false
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 단언 실패 |
| `avocet run --release` | 단언 실패 |

### 이중 해제 재현

```avocet
test "captured list" {
    let xs = [1, 2]
    let reset = || {
        xs.clear()
        0
    }
    let _ = reset()
    assert xs.len == 2
}
```

`avocet test`가 `avocet-rt memory audit failed ... double_free=1`로 끝난다. 수정하면 이 프로그램도 `E2042`가 된다.

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-mir/src/lib.rs`의 `E2042` 검사가 맵·풀과 `mut self` 메서드는 확인하지만 내장 리스트 메서드의 수신자는 확인하지 않는 것으로 보인다. 소유권 분석은 수신자가 가변이라고 가정하므로 이중 해제로 이어진다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 확인한 원인: 내장 리스트 메서드의 호출에는 `mut self` 표시가 없고, `crates/avocet-mir/src/mvs.rs`의 `E2042` 검사는 이 표시가 있는 호출만 확인한다.
- 명세 근거: §2: `let`은 불변이다. §2 Core Library: `push`, `pop`, `insert`, `remove`, `clear`는 수신자를 변경한다. §3 규칙 2: 기본 매개변수는 읽기 전용 빌림이다. §8: 불변 매개변수의 변경은 `E2042`다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/immutable_list_mutation.avo`](../../../testset/defects/immutable_list_mutation.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 다섯 메서드의 수신자에 맵 `remove`와 같은 가변성 검사를 적용한다. 필드, 원소, `for` 변수, 패턴 변수, 캡처를 포함한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `immutable_list_mutation` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-mir`의 `mutable_receiver_tests`, `avocet-mir` 전체 | 모두 통과 | 통과 |

## 결과

내장 리스트 메서드는 HIR에서 `mut self` 표시가 있는 메서드 호출이 아니라 이름만 가진 동적 호출로 만들어진다. MIR의 `E2042` 검사는 표시가 있는 호출만 확인했다. 검사를 `check_mut_receiver`로 나누고, 수신자가 리스트이고 이름이 `MUTATING_METHODS`에 있는 호출에도 적용한다.

지역 변수, 매개변수, 필드, 원소, `for` 변수, 패턴 변수, 클로저 캡처를 [`mutable_receiver_tests.rs`](../../../crates/avocet-mir/tests/mutable_receiver_tests.rs)가 확인한다. 저장소의 예제와 테스트 프로그램 622개에는 새로 거부되는 것이 없었다.

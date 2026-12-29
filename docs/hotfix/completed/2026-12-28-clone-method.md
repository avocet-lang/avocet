# Hotfix: `clone()`을 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-7` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

레코드, 맵, 정수의 `clone()`은 `E4008`, 문자열과 리스트의 `clone()`은 `E4017`로 거부한다. 명세의 안내를 따르면 다른 오류가 난다.

### 기대 동작

모든 값 타입에서 독립된 복사본을 돌려준다.

### 재현

케이스: [`testset/defects/clone_method.avo`](../../../testset/defects/clone_method.avo)

```avocet
struct Account {
    balance: i64
}

fn transfer(from: mut Account, to: mut Account, amount: i64) {
    from.balance -= amount
    to.balance += amount
}

test "a cloned record is independent" {
    let mut account = Account { balance: 100 }
    let mut copy = account.clone()
    transfer(account, copy, 30)
    assert account.balance == 70
    assert copy.balance == 130
}

test "a cloned list is independent" {
    let mut items = [1, 2]
    let copy = items.clone()
    items[0] = 9
    assert copy == [1, 2]
}
```

```text
avocet test --offline testset/defects/clone_method.avo
```

```text
test "a cloned list is independent" ... FAILED
test "a cloned record is independent" ... FAILED
error[E4008]: Unknown method 'clone' on type 'Account'.
  --> clone_method.avo:12:28
   | let mut copy = account.clone()
   = type 'Account' has no method 'clone'
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the call 'items.clone' in this test yet.
  --> clone_method.avo:20:16
   | let copy = items.clone()
   = not supported by native code generation
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4008` |
| `avocet test` (JIT) | `E4008` |
| `avocet run` (Debug) | `E4008`; `E4017` |
| `avocet test`, 소스 `569390a` 빌드 | `E4008` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let mut items = [1, 2]
    let copy = items
    items[0] = 9
    assert copy == [1, 2]
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower/core_methods.rs`가 문자열과 리스트의 `clone`을 받지만 네이티브 코드 생성에 구현이 없다. 레코드, 맵, 숫자에는 메서드 자체가 없다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §3 규칙 3: “Use `acc.clone()` if an independent copy is intended”. 명세가 `E2041`의 해결 방법으로 안내한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/clone_method.avo`](../../../testset/defects/clone_method.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 값 의미론에서는 같은 값을 돌려주면 충분하므로 `clone`을 수신자의 공유 복사로 낮춘다. 없앨 계획이면 명세의 안내를 `let copy = acc`로 고친다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `clone_method` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::clones` | 모두 통과 | 통과 |

## 결과

Avocet의 값은 대입만으로 독립된 값이 되므로(변경할 때 복사) `clone()`은 수신자의 값을 그대로 돌려준다. 새 변수에 담긴 값은 원래 변수와 겹치지 않아 `E2041`의 안내대로 쓸 수 있다. 타입이 직접 선언한 `clone`은 그대로 호출한다. [`clones.avo`](../../../crates/avocet-cli/tests/defect_edges/clones.avo)가 스칼라, 문자열, 튜플, 옵션, enum, 레코드, 맵, 제네릭 값과 직접 선언한 메서드를 네 백엔드에서 확인한다.

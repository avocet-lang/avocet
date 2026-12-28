# Hotfix: 트레이트 메서드의 계약을 검사하지 않음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S2` | 진단 항목: `CON-5` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

트레이트에 적은 `requires`와 `ensures`를 구현 호출과 제네릭 호출 모두에서 진단 없이 무시한다.

### 기대 동작

구현 메서드가 트레이트의 계약을 물려받아 구현 호출과 제네릭 호출에서 모두 검사한다. 구현체는 `ensures`를 추가할 수 있지만 `requires`를 추가하거나 다시 정의하면 컴파일 오류다. 전체 정책은 [ADR-0030](../adr/0030-trait-contract-inheritance.md)에 있다.

### 재현

케이스: [`testset/defects/trait_method_contract.avo`](../../testset/defects/trait_method_contract.avo)

```avocet
trait Account {
    fn withdraw(self, amount: i64) -> i64
        requires amount > 0
        ensures result >= 0
}

struct Wallet {
    balance: i64
}

impl Account for Wallet {
    fn withdraw(self, amount: i64) -> i64 {
        return self.balance - amount
    }
}

test "a trait precondition guards the implementation" {
    let wallet = Wallet { balance: 10 }
    assert wallet.withdraw(-5) == 15
}

test "a trait postcondition guards the implementation" {
    let wallet = Wallet { balance: 10 }
    assert wallet.withdraw(11) == -1
}

test "a call that keeps the contract succeeds" {
    let wallet = Wallet { balance: 10 }
    assert wallet.withdraw(4) == 6
}
```

```text
avocet test --offline testset/defects/trait_method_contract.avo
```

```text
test "a trait precondition guards the implementation" ... ok
test "a trait postcondition guards the implementation" ... ok
test "a call that keeps the contract succeeds" ... ok
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 정상 종료(트랩 없음) |
| `avocet run --release` | 정상 종료(트랩 없음) |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
struct Wallet {
    balance: i64
}

impl Wallet {
    fn withdraw(self, amount: i64) -> i64
        requires amount > 0
    {
        return self.balance - amount
    }
}

test "workaround" {
    assert Wallet { balance: 10 }.withdraw(4) == 6
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-hir/src/lower.rs`가 구현 메서드의 시그니처를 트레이트와 비교할 때 타입만 확인하고 계약은 구현으로 옮기지 않는 것으로 보인다. 명세는 구현이 계약을 물려받는지를 명시하지 않는다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §5: `requires`는 호출자가 지켜야 하는 선행 조건이고 `ensures`는 후행 조건이다. EBNF의 `FnSignature`는 트레이트 메서드에 `ContractClause`를 허용한다.

## 범위

### 포함

- 같은 모듈과 다른 모듈의 구현, 제네릭 호출의 계약 검사와 회귀 케이스 통과.
- 구현체의 `requires`를 위치와 함께 거부하는 진단.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 결정: [ADR-0030](../adr/0030-trait-contract-inheritance.md)
- 설계: [계약식 하강](../design/mir/contract-clauses.md)
- 기존 회귀 케이스: [`testset/defects/trait_method_contract.avo`](../../testset/defects/trait_method_contract.avo)

## 수정 계획

1. [ ] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] ADR-0030의 규칙을 두 압축 명세에 적은 뒤, 구현 메서드에 트레이트의 계약을 합친다. 매개변수 이름이 다르면 위치로 대응시킨다. 구현체의 `ensures`는 물려받은 `ensures` 뒤에 검사하고, `requires`는 새로 할당한 오류 코드로 거부한다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “a trait precondition guards the implementation” `E3012`, “a trait postcondition guards the implementation” `E3013`, “a call that keeps the contract succeeds” 통과 | 미실행 |
| 확장 사례 | 매개변수 이름이 다른 구현, 다른 모듈의 트레이트, 제네릭 호출, `old`와 `result`, `ensures`를 추가한 구현 | 네 백엔드에서 같은 결과. 둘 다 위반하면 물려받은 `ensures`를 보고. JIT의 `E3012`는 호출 위치가 주 위치, 트레이트의 `requires`가 보조 위치 | 미실행 |
| 거부 | 구현체에 `requires`를 추가, 같은 조건을 반복, 트레이트에 `requires`가 없는 경우 | `check`가 새 코드로 거부. 주 위치는 구현체의 `requires`, 보조 위치는 트레이트의 원래 선언(다른 모듈 포함) | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.

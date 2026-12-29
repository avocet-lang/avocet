# Hotfix: 트레이트 메서드의 계약을 검사하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S2` | 진단 항목: `CON-5` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

트레이트에 적은 `requires`와 `ensures`를 구현 호출과 제네릭 호출 모두에서 진단 없이 무시한다.

### 기대 동작

구현 메서드가 트레이트의 계약을 물려받아 구현 호출과 제네릭 호출에서 모두 검사한다. 구현체는 `ensures`를 추가할 수 있지만 `requires`를 추가하거나 다시 정의하면 컴파일 오류다. 전체 정책은 [ADR-0030](../../adr/0030-trait-contract-inheritance.md)에 있다.

### 재현

케이스: [`testset/defects/trait_method_contract.avo`](../../../testset/defects/trait_method_contract.avo)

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

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 결정: [ADR-0030](../../adr/0030-trait-contract-inheritance.md)
- 설계: [계약식 하강](../../design/mir/contract-clauses.md)
- 기존 회귀 케이스: [`testset/defects/trait_method_contract.avo`](../../../testset/defects/trait_method_contract.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] ADR-0030의 규칙을 두 압축 명세에 적은 뒤, 구현 메서드에 트레이트의 계약을 합친다. 매개변수 이름이 다르면 위치로 대응시킨다. 구현체의 `ensures`는 물려받은 `ensures` 뒤에 검사하고, `requires`는 새로 할당한 오류 코드로 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `trait_method_contract` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::trait_contracts`, `defect_rules_tests`의 `trait_contracts_are_checked_and_implementations_add_no_precondition`, `packages_modules_and_imported_invariants_e2e`의 `inherited_contracts_are_reported_in_the_module_of_the_trait` | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-hir`, `avocet-mir`, `avocet-mcp`, `avocet-lsp`의 전체 테스트와 `avocet-cli`, 두 백엔드에서 이름에 `contract`, `trait`, `generic`이 있는 테스트 | 모두 통과 | 통과 |

## 결과

문서의 가설이 맞았다. HIR은 구현 메서드의 타입만 트레이트와 비교했고, 트레이트의 계약식은 원문만 보관해 타입도 검사하지 않았다.

트레이트의 조건과 `old(...)` 피연산자를 트레이트 모듈의 함수로 만들고, 구현 메서드의 계약 앞에 이 함수를 부르는 계약을 넣는다. 계약식을 구현체의 자리에서 다시 해석하면 다른 모듈의 비공개 상수와 함수를 쓸 수 없고 이름의 뜻이 달라질 수 있기 때문이다. 그 뒤의 단계는 일반 함수의 계약과 같으므로 네 백엔드의 결과가 같다. 구현체의 `requires`에는 `E4032`를 할당했다.

LLVM은 `requires`의 원문에서 매개변수에 대한 사실을 얻어 경계 검사를 없앤다. 물려받은 원문에 트레이트 모듈의 상수처럼 매개변수가 아닌 이름이 있으면, 구현의 매개변수와 이름이 같을 때 잘못된 사실이 될 수 있어 쓰지 않는다.

검증하면서 기존 결함을 하나 더 찾아 고쳤다. `impl<T> Box<T>`의 메서드에 계약이 있으면 계약 함수의 이름에 `<`가 들어가 LLVM Release 빌드가 clang 오류로 끝났다.

구현 메서드의 타입 매개변수 이름이 트레이트와 다르면(`fn put<U>`와 `fn put<V>`) `E4001`이 되는 기존 제한은 이 문서의 범위가 아니어서 바꾸지 않았다.

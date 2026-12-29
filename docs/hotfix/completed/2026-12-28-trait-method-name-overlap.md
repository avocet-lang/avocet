# Hotfix: 두 트레이트의 메서드 이름이 같으면 제한을 통한 호출도 컴파일하지 못함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

한 타입이 `label`을 선언한 두 트레이트를 구현하면, `T: Named`로 한 트레이트만 지정한 호출도 `E4017`이 된다. 선언만 있고 호출이 없으면 통과한다.

### 기대 동작

제한에 적은 트레이트의 구현을 호출한다.

### 재현

케이스: [`testset/defects/trait_method_name_overlap.avo`](../../../testset/defects/trait_method_name_overlap.avo)

```avocet
struct Item {
    id: i64
}

trait Named {
    fn label(self) -> str
}

trait Priced {
    fn label(self) -> str
}

impl Named for Item {
    fn label(self) -> str {
        return "item {self.id}"
    }
}

impl Priced for Item {
    fn label(self) -> str {
        return "price {self.id}"
    }
}

fn name_of<T: Named>(value: T) -> str {
    return value.label()
}

fn price_of<T: Priced>(value: T) -> str {
    return value.label()
}

test "a bound selects the method of its trait" {
    assert name_of(Item { id: 7 }) == "item 7"
    assert price_of(Item { id: 7 }) == "price 7"
}
```

```text
avocet test --offline testset/defects/trait_method_name_overlap.avo
```

```text
error: Cranelift JIT failed: native code generation does not support the call '.label' in 'name_of__Item' yet
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4017` |
| `avocet test` (JIT) | 위치와 코드 없는 내부 오류 |
| `avocet run` (Debug) | `E4017` |
| `avocet test`, 소스 `569390a` 빌드 | 위치와 코드 없는 내부 오류 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
struct Item {
    id: i64
}

trait Named {
    fn name_label(self) -> str
}

trait Priced {
    fn price_label(self) -> str
}

impl Named for Item {
    fn name_label(self) -> str {
        return "item {self.id}"
    }
}

impl Priced for Item {
    fn price_label(self) -> str {
        return "price {self.id}"
    }
}

fn name_of<T: Named>(value: T) -> str {
    return value.name_label()
}

test "workaround" {
    assert name_of(Item { id: 7 }) == "item 7"
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 단형화한 호출이 트레이트 없이 타입과 메서드 이름만으로 구현을 찾는 것으로 보인다. 후보가 둘이면 함수를 정하지 못한다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2: “A bound of another module's generic function … the caller's own types that implement `lib.Named` satisfy it”. 제한이 어느 트레이트의 메서드인지 정하므로 호출은 모호하지 않다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/trait_method_name_overlap.avo`](../../../testset/defects/trait_method_name_overlap.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 메서드의 식별자에 트레이트를 포함하고, 제한을 통한 호출이 해당 트레이트의 구현을 가리키게 한다. 타입에 직접 호출하면 모호함을 알리는 진단을 낸다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `trait_method_name_overlap` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::trait_overlap`(모듈 세 개, JIT, Debug, LLVM Release, WASM) | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`의 전체 테스트 | 모두 통과 | 통과 |

## 결과

가설대로 MIR과 백엔드가 타입과 메서드 이름만으로 구현을 찾았다. 이제 HIR이 호출마다 트레이트를 기록하고, MIR의 메서드 이름에 모듈과 트레이트를 넣는다. 단형화, 모듈 간 인스턴스, Cranelift, LLVM, WASM은 이름만 비교하므로 찾는 규칙은 그대로다.

2단계의 직접 호출은 고유 메서드를 우선한다. 고유 메서드가 없고 트레이트가 둘 이상이면 `E4008`로 모호함을 알린다.

여러 모듈로 검사하면서 두 문제를 더 고쳤다. 다른 모듈의 제네릭 트레이트 구현(`impl<T> Named for Box<T>`)은 인스턴스를 요청하지 않았다. LLVM Release는 다른 모듈의 타입에 구현한 메서드를 그 타입의 모듈에서만 찾았다.

[`trait_overlap.avo`](../../../crates/avocet-cli/tests/defect_edges/trait_overlap.avo)가 세 모듈의 트레이트, `mut self`, 계약을 네 백엔드에서, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 모호한 호출을 확인한다. 계약 실패 메시지와 WIT 내보내기는 소스의 메서드 이름을 쓰며, [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)가 확인한다. 테스트 도구는 프로그램과 이름이 같은 디렉터리의 모듈을 함께 복사한다.

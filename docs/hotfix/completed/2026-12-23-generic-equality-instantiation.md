# Hotfix: 제네릭 본문의 동등 비교가 구체 타입으로 검사되지 않는 결함 수정

상태: `complete` | 담당: 구현 완료 | 작성일: `2026-12-23`

## 문제

증상은 둘이고 모두 `check`와 `run`에서 E4001로 거부됐다. 이 절은 수정 전 상태다. `hotfix` 브랜치 `91e8d8f`, x86_64 Linux에서 확인했다.

### 현재 동작

**A. 제네릭 `impl`의 메서드가 `==`를 쓰면 거부된다.** 호출한 타입이 비교 가능해도 같다.

~~~avo
struct Slot<T> { value: T? }

impl<T> Slot<T> {
    fn empty(self) -> bool {
        return self.value == none
    }
}

fn main() {
    let s: Slot<i64> = Slot { value: Some(1) }
    println(s.empty())
}
~~~

~~~text
error[E4001]: Equality operator '==' is not supported for concrete type 'T?': type 'T' does not support value equality through Optional payload.
~~~

`self.a == self.b`(`T == T`)도 `concrete type 'T'`로 거부된다. 같은 비교를 제네릭 함수 `fn missing<T>(x: T?)`에 쓰면 통과한다. 메서드를 호출하지 않는 프로그램도 통과한다.

**B. 제네릭 함수의 `x == none`이 payload의 비교 가능성을 요구한다.**

~~~avo
enum Color {
    Red
    Blue
}

fn missing<T>(x: T?) -> bool {
    return x == none
}

fn main() {
    let c: Color? = Some(Color.Red)
    println(c == none)
    println(missing(c))
}
~~~

~~~text
error[E4001]: Equality operator '==' is not supported for concrete type 'Color?': type 'Color' does not support value equality through some[0].
~~~

제네릭이 아닌 `c == none`은 통과하고 `missing(c)`만 거부된다. `(fn(i64) -> i64)?`도 같다.

### 기대 동작

- A의 두 메서드는 `Slot<i64>`처럼 비교 가능한 타입으로 호출하면 컴파일되고, 비교할 수 없는 타입으로 호출하면 그 구체 타입으로 E4001이 난다.
- `none`과의 비교는 제네릭 본문에서도 옵션이 비었는지만 확인하며 payload의 비교 가능성을 요구하지 않는다.

### 재현

위 입력을 저장하고 `avocet run <파일>`을 실행한다. 표준 라이브러리에서는 `avocet check stdlib/std/arena.avo`가 같은 이유로 112행과 126행에서 실패하고, 다음 테스트가 이를 검출한다.

~~~sh
cargo nextest run -p avocet-mir -E 'test(checks_stdlib_arena_avo_and_cyclic_graph_end_to_end)'
~~~

`use std.arena`로 풀을 쓰는 프로그램은 영향을 받지 않는다. `p.contains(id)`와 `p.get(id) == none`이 정상 동작하는 것을 확인했다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 제네릭 `impl`의 메서드에 `==`·`!=`를 쓰는 프로그램과, 비교할 수 없는 타입의 옵션을 제네릭 함수에 넘기는 프로그램. MIR 단계라 모든 타깃에 해당한다.
- 원인 판단: 두 증상의 원인이 다르며 모두 확인했다.
  - A: [`monomorph.rs`](../../../crates/avocet-mir/src/monomorph.rs)의 `monomorphize_with_roots`가 "제네릭이 아닌 메서드"를 `sig.generic_params.is_empty()`로 고른다. 제네릭 `impl`의 매개변수는 메서드가 아니라 `impl`의 `generic_params`에 있으므로 메서드 템플릿도 여기에 걸린다. 그래서 치환하지 않은 `T`로 비교 계획을 만들다 실패한다.
  - B: HIR은 `none`과의 비교에 계획을 만들지 않지만([`lower.rs`](../../../crates/avocet-hir/src/lower.rs)의 `compares_none`), 제네릭 비교를 미루는 `ValueEqRequirement`에는 이 사실이 없다. 단형화는 모든 비교를 전체 구조 비교로 보고 payload를 검사한다.
- 근거: 직전 커밋과 비교해 언제 바뀌었는지 확인했다.

| 사례 | `ff2645a` | `78f482b` | `91e8d8f` |
| --- | --- | --- | --- |
| 메서드의 `self.value == none` | 통과 | E4001 | E4001 |
| 메서드의 `T == T` | E4001(제네릭 비교 미지원) | E4001 | E4001 |
| `missing(Color?)` | 통과 | E4001 | E4001 |
| `missing((fn(i64) -> i64)?)` | 통과 | E4001 | E4001 |

- 명세상 제한인지 구현 결함인지: 구현 결함이다. `T? == none` 두 사례는 `78f482b`에서 생긴 회귀다. 이 커밋을 포함한 릴리스 태그는 없다. 메서드의 `T == T`는 전부터 지원하지 않았으나 RFC-0019의 제네릭 계약에 속한다.

## 범위

### 포함

- 제네릭 `impl`의 메서드 템플릿을 구체화하기 전에 검사하지 않게 한다.
- 제네릭 본문의 `none` 비교를 제네릭이 아닌 비교와 같게 판정한다.

### 제외

- enum, 중첩 레코드 등 비교 가능한 타입의 확대. RFC-0019의 남은 구현이다.
- 왼쪽이 `none`인 비교의 코드 생성. [별도 계획](2026-12-23-equality-operand-typing.md)에서 다룬다.

## 관련 계약과 설계

- 명세: [영문 명세](../../spec/avocet-spec.md)의 옵션과 구조적 동등 비교.
- 설계 또는 ADR: [RFC-0019](../../rfcs/0019-structural-value-comparison.md), [ADR-0021](../../adr/0021-structural-value-equality.md), [ValueEqPlan 설계](../../design/mir/value-equality-plan.md).
- 기존 회귀 테스트·사례: [`value_eq_mir_tests.rs`](../../../crates/avocet-mir/tests/value_eq_mir_tests.rs), [`atomic_promotion_tests.rs`](../../../crates/avocet-mir/tests/atomic_promotion_tests.rs).

`none` 비교가 payload의 비교 가능성을 요구하지 않는다는 규칙이 RFC-0019에 명시되어 있는지 먼저 확인한다. 없으면 이 계획에서 정하지 말고 명세와 설계 문서를 고친다.

## 수정 계획

1. [x] `none` 비교 규칙을 [ValueEqPlan 설계](../../design/mir/value-equality-plan.md#invariants)에 적었다.
2. [x] `monomorph.rs`에서 제네릭 `impl`의 메서드 템플릿을 초기 순회에서 제외한다. 템플릿 본문의 호출을 고쳐 쓰는 데 이 순회가 필요한 곳이 있는지 함께 확인한다.
3. [x] `none` 비교는 제네릭 본문에서도 비교 요구를 미루지 않으므로 단형화가 payload를 검사하지 않는다.
4. [x] 제네릭 함수와 메서드 각각에 `T == T`, `T? == none`, `T? != none`, 거부되어야 하는 구체 타입의 회귀 사례를 추가한다.
5. [x] JIT, Debug, Release에서 결과를 비교하고 strict allocation audit로 실행한다.
6. [x] `avocet check stdlib/std/arena.avo`에 남는 진단이 없다. `ff2645a`에서는 템플릿의 `Pool<T>` 매개변수가 E4017이었다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 A, B | `avocet run`, `avocet run --release` | A는 `false`, B는 `false` 두 줄 | 통과: Debug와 Release, strict allocation audit |
| 구체 타입 진단 | 비교할 수 없는 타입으로 메서드 호출 | 메시지에 `T`가 아닌 구체 타입이 나온다 | 통과: `fn(i64) -> i64` |
| 표준 라이브러리 | `checks_stdlib_arena_avo_and_cyclic_graph_end_to_end` | 통과 | 통과 |
| 관련 회귀 | `cargo nextest run --workspace` | 새 실패 없음 | 통과: 752개 중 751개. 남은 하나는 [테스트 기대값 계획](2026-12-23-equality-test-expectations.md)의 `week97`이다. |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 통과 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 메서드 템플릿이 다른 제네릭을 호출하는 경우와 모듈 사이의 제네릭 인스턴스.
- 실패 시 복구 또는 변경 되돌리기: 두 수정은 독립적이므로 따로 되돌릴 수 있다.

## 결과

`llvm` 브랜치의 `2fc0450`이 같은 결함을 고쳤고, `hotfix`에 병합한 뒤 이 계획의 사례로 확인했다.

- [`monomorph.rs`](../../../crates/avocet-mir/src/monomorph.rs): 제네릭 `impl`의 메서드를 템플릿으로 보고 초기 순회에서 제외한다.
- [`lower.rs`](../../../crates/avocet-hir/src/lower.rs): `none`과의 비교를 제네릭 비교 요구로 미루지 않는다.
- 회귀: [`value_eq_mir_tests.rs`](../../../crates/avocet-mir/tests/value_eq_mir_tests.rs)의 `generic_impl_equality_*`와 `generic_comparison_with_none_ignores_the_payload_type`, [`generic_equality.avo`](../../../tests/ui/pass/generic_equality.avo).

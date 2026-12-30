---
title: 리스트 연산은 즉시 평가하고 순차로 실행하며 LANG-2를 계속 보류한다
id: ADR-0032
type: adr
status: active
implementation: partial
since: v0.1.8
last-reviewed: 2026-12-30
related: [RFC-0017, RFC-0018, ADR-0017, ADR-0019, DESIGN-MIR-003]
---

# ADR-0032: 리스트 연산은 즉시 평가하고 순차로 실행하며 LANG-2를 계속 보류한다

## Context

[ADR-0017](0017-defer-lang-2-until-iteration-rfc-review.md)은 [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md)의 검토가 끝날 때까지 `break`·`continue`(LANG-2)를 보류했다. 검토 결과 함수형 연산은 탐색과 조건 검사를 잘 표현하지만 `break`를 완전히 대체하지는 못한다. 또한 명세에는 기존 리스트 연산의 호출 순서와 조기 종료가 적혀 있지 않았다.

## Decision

- `map`, `filter`, `count`, `fold`, `find`, `any`, `all`을 [RFC-0017의 평가 계약](../rfcs/0017-functional-iteration-and-early-termination.md#평가-계약)에 따라 즉시 평가하고 순차로 실행한다. 순회 중 변경에는 [ADR-0019](0019-common-iteration-semantics.md)의 snapshot 계약을 적용한다.
- 클로저의 `return`은 인라인 여부와 관계없이 [그 클로저의 현재 호출만 끝낸다](../rfcs/0017-functional-iteration-and-early-termination.md#클로저의-return). 컬렉션 연산이나 감싼 함수를 끝내지 않는다.
- 인라인 클로저의 [`await`](../rfcs/0017-functional-iteration-and-early-termination.md#await)는 지원하는 비동기 문맥에서 허용하고 원소를 하나씩 처리한다. 클로저 값의 `await`는 `E4017`을 유지한다.
- 인라인 클로저가 감싼 함수의 `mut` 변수를 바꾸는 동작을 공개 계약으로 보장한다.
- LANG-2를 계속 보류한다. 이유는 개발 우선순위와 구현·검증 비용이며, 함수형 연산으로 대체할 수 있기 때문이 아니다.
- `fold_while`, `try_map`, `try_fold`와 인라인 클로저의 `?`를 보류한다. 인라인 클로저의 `?`는 `E4015`를 유지한다. 병렬 비동기 컬렉션 연산은 범위에서 제외한다.
- 호출 횟수와 순서는 추상 실행 의미론이다. 관찰 가능한 의미를 보존하는 기존 일반 최적화와 항등 `map` 제거는 유지하고, 컬렉션 연산에 특화된 신규 최적화는 별도 RFC에서 정한다.

이 기록은 ADR-0017을 대체한다.

## Alternatives

- **`break`·`continue`를 지금 구현한다.** 조기 종료를 가장 직접 표현하지만, 모든 백엔드에서 새 제어 경로의 `defer`와 소유권 정리를 구현하고 검증해야 한다.
- **`fold_while`을 추가한다.** 상태 기반 조기 종료를 표현할 수 있지만 중첩 루프와 자원 관리에는 맞지 않는다. `for`와 `return`, 또는 `while`로도 쓸 수 있어 지금은 추가하지 않는다.
- **지연 평가를 제공한다.** 중간 리스트를 줄일 수 있지만 부작용과 오류의 관찰 순서, 클로저와 원본의 수명을 새로 정해야 한다.
- **인라인 클로저의 `?`가 감싼 함수를 끝내게 한다.** 첫 오류에서 바로 멈추지만 클로저 값과 뜻이 달라진다.

## Consequences

- 프로그램은 클로저 호출의 순서와 횟수에 따른 부작용에 의존할 수 있다. 최적화는 호출 자체가 아니라 관찰 가능한 결과, 부작용, 오류, 트랩과 소유권 의미를 보존해야 한다.
- 인라인 클로저를 변수로 옮겨도 `return`의 뜻이 같다. 이를 위해 지금 `E4015`로 거부하는 인라인 하강을 바꿔야 한다.
- 첫 오류에서 반복을 멈추려면 `for`와 `?`를 써야 한다.
- 누적하다가 멈추거나 중첩 루프의 바깥을 끝내는 코드는 함수를 나누거나 상태를 더해야 한다.
- 실제 코드에서 이 불편이 반복되거나 우선순위가 바뀌면 LANG-2와 보류한 API를 다시 검토한다.

## Related Documents

[RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md) · [RFC-0018](../rfcs/0018-common-iteration-design.md) · [IterationPlan 설계](../design/mir/iteration-plan.md) · [0.1 마일스톤](../roadmap/milestone-0.1.md)

---
title: RFC-0017 검토까지 LANG-2를 보류한다
id: ADR-0017
type: adr
status: superseded
implementation: not-applicable
since: pending
last-reviewed: 2026-12-30
related: [RFC-0017, ADR-0032]
---

# ADR-0017 — RFC-0017 검토까지 LANG-2를 보류한다

> RFC-0017의 검토가 끝나 [ADR-0032](0032-sequential-collection-operations.md)가 이 기록을 대체한다. LANG-2는 우선순위와 비용 때문에 계속 보류한다.

## Context

v0.1.4 마일스톤의 LANG-2는 `break`·`continue`를 추가하고 중첩 루프와 `defer`·소유권 해제 순서를 검증하도록 되어 있었다. 함수형 반복 연산으로 일부 조기 종료와 조건 처리를 표현하자는 대안이 [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md)에 정리되어 있다. 기존 컬렉션 API와의 중복, 평가·오류·소유권 의미, 실제 대체 가능 사례는 아직 검토되지 않았다.

RFC-0017은 Draft다. 이 기록도 함수형 반복 연산을 승인하거나 `break`·`continue`를 영구 제외하는 결정을 뜻하지 않는다.

## Decision

LANG-2의 `break`·`continue` 구현을 보류한다. RFC-0017 검토가 끝날 때까지 v0.1.4 일정에 LANG-2 구현 작업을 배정하지 않으며, 기존 `for`·`while` 동작과 명세는 변경하지 않는다. RFC-0017의 API나 최적화 제안은 별도 승인 전까지 구현 범위가 아니다.

## Alternatives

- 현재 LANG-2를 그대로 구현하면 제어문 경로와 `defer`·소유권 정리를 v0.1.4에서 검증할 수 있지만, 대안 제안의 실제 필요성과 중복을 먼저 확인하지 못한다.
- 함수형 반복 연산으로 즉시 대체하면 아직 정해지지 않은 API와 평가·소유권 계약을 결정된 것처럼 취급하게 된다.
- 두 방식을 모두 구현하면 사용 선택 폭은 넓어지지만 LANG-2의 범위와 검증 부담이 늘어난다.

## Consequences

v0.1.4의 LANG-1, LANG-3~7 일정은 유지하고 LANG-2는 보류 상태로 둔다. 기존 언어 프로그램의 제어 흐름에는 변화가 없다. RFC-0017 검토 뒤 기능 범위와 버전을 정하고, 이 보류 결정을 바꾸려면 후속 ADR로 결정 이유를 기록한다.

## Related Documents

[RFC-0017 — 함수형 반복 연산과 조기 종료](../rfcs/0017-functional-iteration-and-early-termination.md) · [0.1 마일스톤](../roadmap/milestone-0.1.md) · [0.1.4 일정](../roadmap/schedule-0.1.4.md)

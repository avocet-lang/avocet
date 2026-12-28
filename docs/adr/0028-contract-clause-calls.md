---
title: 계약식에는 판정된 함수와 순수한 내장 연산을 허용한다
id: ADR-0028
type: adr
status: active
implementation: complete
since: v0.1.10
last-reviewed: 2026-12-28
related: [RFC-0030, DESIGN-MIR-005]
---

# ADR-0028: 계약식에는 판정된 함수와 순수한 내장 연산을 허용한다

## Context

계약식의 호출은 검사에 통과해도 백엔드에서 빌드되지 않는다. 계약 검사가 관찰 가능한 부작용을 만들지 않도록 허용 범위를 정하고 모든 백엔드에서 같은 평가를 제공해야 한다.

## Decision

[RFC-0030](../rfcs/0030-contract-clause-calls.md)의 규칙을 채택한다. 함수의 선언과 본문에서 사용 가능성을 자동 판정하며 새 Attribute는 만들지 않는다. 순서가 보장되지 않는 값도 외부 상태를 읽지 않으면 허용한다. 판정을 `avocet doc`이나 MCP에 표시하는 기능은 이번 범위가 아니다. `invariant`의 규칙은 바꾸지 않는다.

## Alternatives

모든 동기 호출은 부작용을 허용한다. 내장 연산만 허용하면 여러 계약에서 공통 조건을 함수로 재사용할 수 없다. 사용자 함수의 연쇄 호출까지 허용하면 호출 그래프와 재귀를 분석해야 한다.

## Consequences

모듈은 공개 함수의 판정과 거부 이유를 전달해야 하며, 본문 변경이 의존 모듈의 계약 사용을 깨뜨릴 수 있다. 공통 MIR 하강과 소유권 처리를 통해 백엔드 간 실행 의미를 통일한다. 구현과 검증은 [hotfix 계획](../hotfix/completed/2026-12-26-contract-clause-calls.md)에서 추적한다.

## Related Documents

- [RFC-0030](../rfcs/0030-contract-clause-calls.md)
- [계약식 하강 설계](../design/mir/contract-clauses.md)
- [계약식 호출 hotfix](../hotfix/completed/2026-12-26-contract-clause-calls.md)

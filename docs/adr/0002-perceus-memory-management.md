---
title: Perceus 메모리 관리 채택
id: ADR-0002
type: adr
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [RFC-0001, ADR-0001, DESIGN-MEM-002, DESIGN-MEM-003]
---

# ADR-0002: Perceus로 메모리를 회수한다

## Context

[값 의미론](0001-mutable-value-semantics.md)은 순환을 막으므로 참조 카운팅만으로 모든 메모리를 회수할 수 있다. 하지만 일반 ARC는 스코프 끝에서 해제하고 읽기 전용 호출에도 카운트를 바꿔 느리다.

## Decision

Koka에서 검증된 Perceus 방식을 MIR 패스로 구현한다. 값의 마지막 사용 직후에 해제하고, 읽기 전용 매개변수는 카운트를 바꾸지 않고 빌리며, 죽는 객체의 메모리를 같은 타입의 새 객체에 재사용한다. 카운트는 비원자적으로 시작하고 스레드 경계를 넘을 때만 원자적으로 바꾼다.

## Alternatives

| 대안 | 해제 시점 | 채택하지 않은 이유 |
| --- | --- | --- |
| 추적 GC | 수집할 때 | 정지 시간과 추가 메모리 |
| 일반 ARC | 스코프 끝 | 카운트 연산이 많고 단독 소유 상태가 늦게 되어 재사용 기회가 적다. |
| 원자적 카운트만 사용 | 마지막 사용 뒤 | 단일 스레드 코드도 원자적 연산 비용을 낸다. |

## Consequences

- 해제 시점이 결정적이고 제자리 갱신이 자동으로 일어난다.
- 안전성이 컴파일러 분석의 정확성에 달려 있다. 사용을 하나라도 놓치면 해제 후 사용이 된다. 그래서 [메모리 안전성 기준](../quality/memory-safety.md)에 엄격 할당 감사와 sanitizer를 둔다.
- 깊은 구조의 해제가 재귀하지 않도록 [지연 해제](../design/memory/deferred-drop.md)가 필요하다.

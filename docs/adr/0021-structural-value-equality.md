---
title: 공통 ValueEqPlan으로 구조적 값 동등 비교를 정한다
id: ADR-0021
type: adr
status: active
implementation: complete
since: v0.1.4
last-reviewed: 2026-12-25
related: [RFC-0019, RFC-0023, ADR-0004, ADR-0024, DESIGN-MIR-004, DESIGN-FE-003, DESIGN-MEM-007]
---

# ADR-0021: 공통 ValueEqPlan으로 구조적 값 동등 비교를 정한다

## Context

복합 타입의 `==`와 `!=`가 backend별 helper에 흩어지면 지원 타입, NaN 및 소유권 결과가 갈라진다. Map 기본 비교, generic 구체화, Pool/Id identity와 실제 LLVM/WASM 지원도 하나의 의미 계약이 필요하다.

## Decision

concrete type마다 HIR/단형화 단계에서 `ValueEqPlan`을 만들고 모든 backend가 이를 따른다. Record, Tuple, Enum, Optional, Result, List 및 Map은 구성 요소가 비교 가능할 때 기본 구조 equality를 제공한다. Map은 borrowed lookup으로 비교하고, Function/Closure 비교와 복합 타입 순서 비교는 제공하지 않는다.

IEEE float equality는 구성 요소에 재귀 적용한다. `Id<T>`는 payload 구조 비교가 아니라 Pool/Slot/Generation identity 비교를 사용하며, generation exhaustion의 안정성은 [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)와 [ADR-0004](0004-pool-identity.md)의 계약을 따른다.

## Alternatives

- backend별 직접 helper는 구현은 빠르지만 target 간 의미가 갈라진다.
- reflection 기반 비교는 동적 metadata와 dispatch 비용을 추가한다.
- `derive(Eq)`나 사용자 정의 비교만 허용하면 기본 비교의 일관성을 확보하지 못하고 이번 Attribute 범위를 넓힌다.

## Consequences

- HIR은 generic body의 비교 요구를 보존하고 단형화 때 유효한 plan을 확인해야 한다.
- backend와 runtime helper는 입력을 clone/move하거나 불필요한 COW 분리를 만들지 않는다.
- 실제 LLVM Release와 지원 WASM의 결과·진단을 검증해야 하며 fallback은 LLVM 완료 근거가 아니다.
- 구현·소유권 계측·Nightly ASAN·LSan 및 성능 기준선은 `0.1.7-w6`에서 검증을 완료했다([0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md)).
- backend가 plan을 해석하는 방식은 [ADR-0024](0024-structural-equality-functions.md)의 MIR 비교 함수로 바뀌었다.

## Related Documents

[RFC-0019](../rfcs/0019-structural-value-comparison.md) · [ADR-0024](0024-structural-equality-functions.md) · [ValueEqPlan 설계](../design/mir/value-equality-plan.md) · [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)

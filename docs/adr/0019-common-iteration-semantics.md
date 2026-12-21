---
title: IterationPlan으로 반복 의미와 소유권을 통일한다
id: ADR-0019
type: adr
status: active
implementation: not-started
since: pending
last-reviewed: 2026-12-21
related: [RFC-0018, RFC-0008, RFC-0017, DESIGN-MIR-003, DESIGN-MIR-001, DESIGN-MEM-002]
---

# ADR-0019 — IterationPlan으로 반복 의미와 소유권을 통일한다

## Context

리스트 반복, 컬렉션 adapter, Map iteration과 range가 별도 경로로 lowering되면 source 평가, iteration order, item borrow, COW snapshot 및 early-exit cleanup이 서로 달라질 수 있다. LLVM Release와 Cranelift가 함수 단위로 함께 실행되므로 같은 언어 반복 semantics를 backend마다 유지할 내부 계약이 필요하다.

## Decision

[RFC-0018](../rfcs/0018-common-iteration-design.md)을 승인한다. HIR은 concrete source와 element type에서 공통 `IterationPlan`을 만들고, MIR CFG가 이를 backend-independent하게 실행한다. Source는 한 번 평가해 반복 동안 소유권을 유지한다. Element는 read-only borrow를 기본으로 하고 escape 지점에서만 owned value를 얻는다. List/Map mutation은 시작 시 snapshot을 보존하고 MVS/COW로 분리한다.

Map key는 `i64`, `bool`, `str` 각각의 오름차순으로 순회한다. Range는 같은 정수 타입의 half-open `start..end`이며 선택적 nonzero `by step`을 쓴다. `enumerate()`는 0부터 세는 eager list adapter로 다른 eager adapters와 조합된다. String scalar source는 `str.chars()`가 반환하는 single-Unicode-scalar `str` list다.

MIR은 exhaustion, adapter short-circuit, return/`?`, cooperative async cancellation에서 살아 있는 소유 자원을 정확히 한 번 정리한다. Trap은 기존 termination contract를 따른다. Fusion은 observable event/allocation/trap trace 보존이 증명될 때만 허용한다. 0.1.4는 native List/Map, Range, enumerate 및 현재 eager adapters를 Cranelift/LLVM 경로에서 다루며, Map WASM, `break`/`continue`, 신규 early-exit API, custom/lazy/parallel iterator는 제외한다.

## Alternatives

- 각 backend와 collection이 별도 loop semantics를 유지하면 구현 drift와 ownership inconsistency가 남는다.
- 모든 source를 heap iterator object로 표현하면 direct loop도 allocation 및 dispatch 복잡성을 부담한다.
- Map hash iteration order를 그대로 공개하면 insertion/seed/backend에 따라 side effect 결과가 달라진다.

## Consequences

동일한 iteration event trace와 cleanup state가 Cranelift, LLVM 및 지원 WASM lowering의 기준이 된다. 결정적 Map order는 key reference scratch buffer와 sort 비용을 요구한다. Range와 direct List loop는 iterator object나 per-item heap allocation이 필요 없다. Eager adapter 결과 allocation은 기존 계약으로 유지한다.

LLVM–Cranelift 함수 단위 fallback을 유지하며 실제 backend selection/count를 검증한다. 기존 list loop/fold와 Range benchmark는 15회 interleaved 측정에서 median regression 5% 이내를 목표로 하고 10% 초과는 개선 계획 승인 전까지 gate fail이다. 이 threshold는 성능 검증의 release gate이며 의미론 변경 권한은 주지 않는다.

## Related Documents

[RFC-0018](../rfcs/0018-common-iteration-design.md) · [IterationPlan 설계](../design/mir/iteration-plan.md) · [RFC-0008](../rfcs/0008-generic-map-value-storage.md) · [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md) · [0.1.4 일정](../roadmap/schedule-0.1.4.md)

---
title: IterationPlan으로 반복 의미와 소유권을 통일한다
id: ADR-0019
type: adr
status: active
implementation: not-started
since: pending
last-reviewed: 2026-12-21
related: [RFC-0018, RFC-0021, RFC-0008, RFC-0017, DESIGN-MIR-003, DESIGN-MIR-001, DESIGN-MEM-002]
---

# ADR-0019 — IterationPlan으로 반복 의미와 소유권을 통일한다

## Context

리스트 반복, 컬렉션 adapter, Map iteration과 range가 별도 경로로 lowering되면 source 평가, iteration order, item borrow, COW snapshot 및 early-exit cleanup이 서로 달라질 수 있다. LLVM Release와 Cranelift가 함수 단위로 함께 실행되므로 같은 언어 반복 semantics를 backend마다 유지할 내부 계약이 필요하다.

## Decision

[RFC-0018](../rfcs/0018-common-iteration-design.md)을 승인한다. HIR은 concrete source와 element type에서 공통 `IterationPlan`을 만들고, MIR CFG가 이를 backend-independent하게 실행한다. Source는 반복 전에 한 번 평가하고 필요한 owner와 자원은 정상·조기 종료 cleanup까지 유지한다. Element는 read-only borrow를 기본으로 하고 escape 지점에서만 owned value를 얻는다. List/Map mutation은 시작 시 snapshot을 보존하고 MVS/COW로 분리한다. 컴파일러가 모든 alias를 포함해 source 변경이 없음을 증명하면 snapshot의 논리적 수명은 유지하면서 전용 추가 retain/release를 제거할 수 있다.

Map은 순서가 없는 key-value correspondence다. 기본 순회는 시작 snapshot의 각 entry를 정확히 한 번 방문하고 순서는 보장하지 않으며 정렬이나 정렬 scratch allocation을 요구하지 않는다. 순서가 필요한 연산은 명시적 sorted traversal을 쓰거나 순서 독립성을 증명해야 한다. Target별 미지원 Map 진단은 반복 source 표현식 위치를 가리킨다. Range는 같은 정수 타입의 half-open `start..end`이며 선택적 nonzero `by step`을 쓴다. `enumerate()`는 0부터 세는 eager list adapter로 다른 eager adapters와 조합된다. String scalar source는 `str.chars()`가 반환하는 single-Unicode-scalar `str` list다.

IterationPlan은 source, adapter와 closure의 부작용, trap 가능성, 평가 순서, 종료성, ownership 및 원소 간 의존성을 각각 요약한다. 증명되지 않은 사실은 Unknown으로 두고, 필요한 조건이 알려진 경우에만 fusion, 재배치, SIMD 또는 병렬화를 허용한다. 0.1.4는 기존 반복 기능에 필요한 최소 분석 사실만 구현한다. 컴파일러 최적화는 충분한 자원이 있는 경우 반환값, 평가 순서, 관찰 가능한 부작용, 언어가 정의한 오류 및 메모리 안전성을 보존한다. 내부 allocation 수와 복구 불가능한 자원 고갈의 발생·시점은 [RFC-0021](../rfcs/0021-memory-exhaustion-optimization-policy.md)에 따라 보존 대상이 아니다. 복구 가능하거나 관찰 가능한 오류는 보존한다. 0.1.4는 native List/Map, Range, enumerate 및 현재 eager adapters를 Cranelift/LLVM 경로에서 다루며, Map WASM, `break`/`continue`, 신규 early-exit API, custom/lazy/parallel iterator는 제외한다.

## Alternatives

- 각 backend와 collection이 별도 loop semantics를 유지하면 구현 drift와 ownership inconsistency가 남는다.
- 모든 source를 heap iterator object로 표현하면 direct loop도 allocation 및 dispatch 복잡성을 부담한다.
- Map에 결정적인 순서를 기본 제공하면 정렬 및 별도 scratch allocation 비용을 모든 순회에 부과한다. 순서 의존 코드는 명시적 sorted traversal을 사용한다.

## Consequences

Cranelift, LLVM 및 지원 WASM lowering은 방문 대상, 방문 횟수, snapshot 및 ownership 계약을 일치시킨다. Map 방문 순서 자체는 일치 기준이 아니다. Range와 direct List loop는 iterator object나 per-item heap allocation이 필요 없다. Eager adapter 결과 allocation은 구현 선택이며, 언어가 정의한 복구 가능 오류만 의미 계약으로 보존한다. 내부 allocation count와 복구 불가능한 OOM 의미 경계는 RFC-0021을 따른다.

LLVM–Cranelift 함수 단위 fallback을 유지하며 실제 backend selection/count를 검증한다. 기존 list loop/fold와 Range benchmark는 15회 interleaved 측정에서 median regression 5% 이내를 목표로 하고 10% 초과는 개선 계획 승인 전까지 gate fail이다. 이 threshold는 성능 검증의 release gate이며 의미론 변경 권한은 주지 않는다.

## Related Documents

[RFC-0018](../rfcs/0018-common-iteration-design.md) · [RFC-0021](../rfcs/0021-memory-exhaustion-optimization-policy.md) · [IterationPlan 설계](../design/mir/iteration-plan.md) · [RFC-0008](../rfcs/0008-generic-map-value-storage.md) · [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md) · [0.1.4 일정](../roadmap/schedule-0.1.4.md)

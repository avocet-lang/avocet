---
title: 공통 Map 구현 (통합됨)
id: DESIGN-MEM-010
type: design
status: superseded
implementation: complete
since: v0.1.5
last-reviewed: 2026-12-24
related: [RFC-0001, RFC-0008, RFC-0018, RFC-0019, RFC-0023, RFC-0025, ADR-0006, ADR-0018, DESIGN-MEM-002, DESIGN-MEM-006, DESIGN-MEM-009, DESIGN-CG-001, DESIGN-CG-002]
---

# 공통 Map 구현 (통합됨)

> **대체됨 (`status: superseded`):** 이 문서는 `0.1.5` 공통 Map 구현 단계(`S0`~`S6`)의 설계안과 이관 계획이었다. 모든 설계 결정(`D0`~`D5`)의 승인 및 `0.1.5-w1`~`w9` 구현·검증 완료에 따라 현행 Map 설계의 단일 기준 문서를 [**범용 Map 값 저장 (`DESIGN-MEM-009`)**](generic-map-value-storage.md)으로 통합했다.

<a id="확인된-결함"></a>
<a id="정확성안전성성능-부채"></a>
<a id="허용-기준"></a>
<a id="위험과-미해결-질문"></a>

## 통합 안내

기존 이 문서에 있던 현행 규칙과 검증 계약은 모두 [`generic-map-value-storage.md`](generic-map-value-storage.md)로 이관했다.

| 기존 절 | 단일 기준 위치 |
| --- | --- |
| 계층별 책임, `MapValuePlan`, `NativeMap` 저장소 | [범용 Map 값 저장 — Data Structures](generic-map-value-storage.md#data-structures) |
| 공통 하강, 2-word `Optional`/`Result` 상자 | [범용 Map 값 저장 — Algorithms](generic-map-value-storage.md#algorithms) |
| 불변식 `I1`~`I15` | [범용 Map 값 저장 — Invariants](generic-map-value-storage.md#invariants) |
| 백엔드·혼합 ABI 및 결정 `D0`~`D5` | [범용 Map 값 저장 — Backend-specific Considerations](generic-map-value-storage.md#backend-specific-considerations) |
| D3 성능·메모리 기준 및 실측 | [범용 Map 값 저장 — Performance Considerations](generic-map-value-storage.md#performance-considerations) · [Windows PERF-5](../../reports/benchmarks/0.1.5-w8-map-perf5-windows.md) · [Linux PERF-5](../../reports/benchmarks/0.1.5-w9-map-perf5-linux.md) |
| 검증 행렬, 소유권 카운터, 메모리 안전성 감사 | [범용 Map 값 저장 — Testing and Verification](generic-map-value-storage.md#testing-and-verification) · [메모리 안전성 감사](../../reports/memory-audits/0.1.5-w9-map-memory-safety.md) |
| 0.1.5 이후 최적화 백로그(LLVM 빌린 순회 등) | [성능 최적화 백로그](../../roadmap/backlog.md#성능-최적화) |

## Invariants

현행 Map 불변식(`I1`~`I15`)은 [범용 Map 값 저장 — Invariants](generic-map-value-storage.md#invariants)에 단일 정의한다.

## Implementation Status

`S0`~`S6`(`0.1.5-w1`~`w10`)의 구현과 Windows·Linux 통합 검증이 완료되었고, 현행 상태와 최종 근거는 [범용 Map 값 저장 — Implementation Status](generic-map-value-storage.md#implementation-status) 및 [v0.1.5 릴리스 게이트](../../reports/release-validation/v0.1.5-release-gate.md)에서 관리한다.

## Related Documents

[범용 Map 값 저장 (`DESIGN-MEM-009`, 단일 기준 문서)](generic-map-value-storage.md) · [RFC-0008](../../rfcs/0008-generic-map-value-storage.md) · [ADR-0018](../../adr/0018-generic-map-value-storage.md) · [0.1.5 일정](../../roadmap/schedule-0.1.5.md)

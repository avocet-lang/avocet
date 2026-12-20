---
title: MCP 프로젝트 인덱스 의존성 입력을 서버 수명 안에서 재사용한다
id: ADR-0016
type: adr
status: active
implementation: not-started
since: pending
last-reviewed: 2026-12-20
related: [RFC-0016]
---

# ADR-0016 — MCP 프로젝트 인덱스 의존성 입력을 서버 수명 안에서 재사용한다

## Context

10k Release slice-context 측정에서 전체 호출은 약 15.36–16.00ms였고, `slice_context` 탐색·패킹은 약 0.03ms였다. 인덱스 재구성 중 모든 25개 모듈을 대상으로 `deps_for`를 호출하는 데 누적 약 14.04–14.85ms가 들었다. 패키지 경로는 모듈마다 manifest와 offline workspace를 다시 해석한다. import가 그대로인 모듈의 기존 의존성 입력도 재사용되지 않는다.

## Decision

workspace 해석 결과와 모듈별 `VirtualDeps` 재사용 캐시를 `McpServer`/Salsa DB 수명 안에 둔다. 캐시 유효성은 workspace 해석 입력과 모듈 import 요약을 함께 반영하고, manifest·lock·package 경계·모듈 파일 집합 또는 확인 불가능한 입력 변경 시 기존 전체 해석 경로로 재계산한다. 현재 요청 처리의 직렬화를 활용하며, 프로세스 간 캐시는 두지 않는다.

캐시 결과는 전체 재계산과 동치여야 하고, 10k Release 전체 slice-context 호출은 10ms 미만이어야 한다. 잔여 index-build 비용과 회귀 여유도 측정한다. RFC-0016 승인에 따라 이 결정은 유효하다. 구현은 아직 시작하지 않았다. 세부 캐시 계약과 검증은 [증분 MCP 프로젝트 인덱스 설계](../design/tooling/incremental-project-index.md)에 둔다.

## Alternatives

slice 탐색·패킹 최적화는 측정된 병목과 맞지 않는다. import 목록만 보는 캐시는 workspace 변경을 놓칠 수 있다. 전체 의존성 해석을 매번 반복하면 10k 성능 문제를 남긴다. 성능 기준을 올리는 방안은 목표를 약화하므로 선택하지 않는다.

## Consequences

반복 인덱스 갱신에서 workspace 해석과 변하지 않은 모듈의 dependency preparation을 건너뛸 수 있다. 대신 filesystem 입력의 유효성 확인과 cache invalidation이 정확해야 하며, 불확실하면 전체 해석으로 돌아간다. 캐시는 서버 인스턴스 안에서만 공유되고 프로세스 재시작 뒤 유지되지 않는다. 검증은 cache hit뿐 아니라 변경 종류별 전체 재계산 동치와 전체 latency headroom을 포함한다.

## Related Documents

[RFC-0016 — 증분 MCP 프로젝트 인덱스 재구성 비용 줄이기](../rfcs/0016-incremental-mcp-project-index.md) · [증분 MCP 프로젝트 인덱스](../design/tooling/incremental-project-index.md)

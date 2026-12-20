---
title: 증분 MCP 프로젝트 인덱스 재구성
id: DESIGN-TOOL-004
type: design
status: active
implementation: not-started
since: pending
last-reviewed: 2026-12-20
related: [RFC-0016, ADR-0016, DESIGN-TOOL-003, DESIGN-TOOL-001]
---

# 증분 MCP 프로젝트 인덱스 재구성

## Overview

`avocet_slice_context`가 프로젝트 심볼 인덱스를 갱신할 때 패키지 workspace 해석과 변하지 않은 모듈의 직접 의존성을 `McpServer`/Salsa DB 수명 안에서 재사용한다. 공개 도구 결과와 import 해석 의미는 전체 재계산과 같아야 한다. 이 문서는 [RFC-0016](../../rfcs/0016-incremental-mcp-project-index.md)과 [ADR-0016](../../adr/0016-mcp-project-index-cache.md)의 현행 설계 원본이다.

## Goals and Non-goals

- 반복 `project_index` 갱신에서 manifest/workspace 해석과 import가 바뀌지 않은 모듈의 `VirtualDeps` 준비를 건너뛴다.
- manifest, lockfile, package 경계, 모듈 파일 집합 변경을 놓치지 않고 캐시를 무효화한다.
- 프로세스 간 또는 MCP 세션 간 영속 캐시를 만들지 않는다.
- 이 설계는 전체 `ProjectSymbolIndex` 결합 비용을 제거한다고 가정하지 않는다.

## Invariants

- workspace 결과의 수명은 해당 `McpServer`/Salsa DB 수명 안이다. HTTP 세션은 현재 서버 인스턴스 상태를 공유한다.
- workspace 해석 결과는 정규 workspace/manifest 경로와 manifest·lock 및 package 구성의 현재 지문 또는 세대에만 유효하다.
- 모듈 `VirtualDeps`는 모듈 식별자, 파싱된 import 요약, workspace 해석 세대, resolver 결과, include 디렉터리와 오류가 일치할 때만 재사용한다.
- import 요약이 같아도 workspace 해석 입력이 달라졌으면 의존성을 재검증한다.
- 입력 변경을 확인할 수 없거나 캐시 상태가 불완전하면 캐시 결과를 쓰지 않고 전체 해석 경로로 돌아간다.
- 캐시 hit와 전체 재계산은 import 대상, `VirtualDeps`, 진단과 slice 결과에서 동치다.
- 캐시 접근과 갱신은 현재 `McpServer` 요청 처리의 직렬화 안에서 수행한다. 별도 mutable side table은 두지 않는다.

## Data Structures

서버 상태는 workspace별 해석 결과와 입력 식별자, 모듈별 의존성 입력 fingerprint를 소유한다. 모듈 fingerprint는 Salsa parse query에서 얻는 import 요약과 workspace 세대를 포함한다. 반환하는 `VirtualDeps`는 기존 Salsa 입력이며 같은 내용이면 setter를 호출하지 않아 downstream query 무효화를 피한다.

manifest/lock 내용 해시, tracked Salsa 입력 세대, workspace 재검색 세대 가운데 구체적인 fingerprint 조합은 구현 시 정한다. 반드시 내용 변경과 workspace 루트 변경을 구별해야 한다. 외부 파일 추가·삭제로 package/module 해석 집합이 달라질 수 있으므로 workspace 재검색이 파일 집합 변경을 확인하면 해당 세대를 올린다. 이를 확인할 수 없는 경로에서는 의존성 캐시를 재사용하지 않는다.

## Algorithms

### Workspace 해석 재사용

1. 요청에 해당하는 정규 workspace root와 manifest 경로를 정한다.
2. manifest, lock 및 package 구성 입력의 현재 fingerprint/generation을 확인한다.
3. 경로와 입력이 캐시 항목과 같으면 `ResolvedWorkspace`를 재사용한다.
4. 입력이 달라졌거나 확인이 불가능하면 해당 항목을 폐기하고 manifest 탐색과 offline workspace 해석을 다시 수행한다. 새 workspace 결과를 완전히 만든 뒤 캐시에 게시한다.

### 모듈 의존성 재사용

1. 각 모듈의 현재 parse 결과에서 import 요약을 얻는다.
2. 모듈 식별자, import 요약, workspace 세대, resolver 입력을 이전 fingerprint와 비교한다.
3. 모두 같으면 기존 `VirtualDeps`를 사용한다. 달라졌으면 workspace resolver로 해당 import closure를 준비하고 새 입력을 만든다.
4. 모듈 추가·삭제·import edge 변경 또는 workspace 세대 변경이 있으면 영향을 받는 dependency-first index 입력을 갱신한다.
5. 해석이 실패하거나 입력 그래프가 불완전하면 부분 cache 결과를 사용하지 않고 기존 전체 해석으로 폴백한다.

### 요청과 동시성

stdio는 `&mut McpServer`로 순차 처리되고 HTTP는 공유 상태 `Mutex` 안에서 요청을 처리한다. 이 직렬화가 캐시 갱신의 원자성 경계다. 별도 독립 잠금은 필요하지 않다. 캐시는 서버 프로세스 밖으로 기록하지 않으며 MCP 세션 간에 영속화하지 않는다.

## Interfaces and Contracts

MCP tool 입력·응답 형식은 바뀌지 않는다. `project_index`는 기존 `ProjectSymbolIndex`를 반환하고 호출자는 전체 계산 여부를 알 필요가 없다. 캐시 결과는 현재 virtual buffer와 resolver 입력에 대해 계산한 전체 재구성과 같은 인덱스 및 slice를 제공한다.

## Error Handling and Edge Cases

- `Avocet.toml` 또는 `Avocet.lock`이 바뀌면 해당 workspace와 연결된 모듈 의존성을 다시 해석한다.
- package 경계 또는 workspace module 파일 집합이 바뀌면 관련 resolution generation을 무효화한다.
- editor virtual buffer가 디스크 파일과 다르면 현재 in-memory buffer를 소스 텍스트로 사용한다. 디스크 스캔이 파일 존재/구성 변경을 보고할 때는 해당 구성만 갱신하고 버퍼 텍스트를 덮어쓰지 않는다.
- 잘못된 import와 workspace 오류는 현재 입력에만 유효하다. 입력 변경 뒤 이전 오류를 재사용하지 않는다.
- hash, generation 또는 그래프 metadata를 비교할 수 없으면 workspace resolution 또는 모듈 dependency cache를 재사용하지 않는다.

## Performance Considerations

측정 기준선은 Windows Release 10k fixture에서 전체 slice 호출 15.36–16.00ms, `deps_for` 누적 14.04–14.85ms, module query 0.10–0.17ms, global index build 0.75–0.85ms, slice 탐색·패킹 약 0.03ms였다. 현재 전체 Release assertion은 10ms 미만이다.

입력 fingerprint 계산 자체가 workspace 캐시 이득을 상쇄하지 않는지 확인한다. 캐시 적중 여부만으로 완료 판정하지 않고 전체 호출의 p50, 표본 범위, cold/warm 비용 및 10ms 기준 대비 여유를 기록한다.

## Testing and Verification

- [`mcp_symbol_and_slice_tests.rs`](../../../crates/avocet-mcp/tests/mcp_symbol_and_slice_tests.rs)는 10k slice-context 성능 기준과 결과를 검사한다.
- [`server.rs`](../../../crates/avocet-mcp/src/server.rs)는 workspace resolution, `VirtualDeps`, project index 연결 지점이다.
- 본문만 변경하고 imports를 유지한 경우, import 추가·삭제·대상 변경, manifest/lock 및 package 경계 변경, module 파일 추가·삭제를 cache 경로와 전체 재계산으로 비교한다.
- 변경된 import/workspace 입력에서 진단과 오류가 갱신되고, 오래된 모듈 핸들이 남지 않는지 확인한다.
- W7 Release 10ms assertion과 전체 workspace 테스트를 통과한 뒤 측정 결과와 여유를 보고서에 기록한다.

## Implementation Status

RFC-0016과 ADR-0016은 승인되었다. 이 설계의 workspace cache와 모듈별 `VirtualDeps` 재사용은 아직 구현되지 않았다. 기준선 계측은 완료됐으며 전체 10k slice-context test는 현재 10ms assertion에서 실패한다. 구현이 끝나기 전까지 이 성능 기준은 미통과 상태다.

## Related Documents

[RFC-0016 — 증분 MCP 프로젝트 인덱스 재구성 비용 줄이기](../../rfcs/0016-incremental-mcp-project-index.md) · [ADR-0016 — MCP 프로젝트 인덱스 의존성 입력을 서버 수명 안에서 재사용한다](../../adr/0016-mcp-project-index-cache.md) · [증분 네이티브 선택](incremental-native-selection.md) · [패키지 관리자](package-manager.md)

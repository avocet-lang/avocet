---
title: 증분 MCP 검사에서 모듈별 네이티브 선택 요약을 재사용한다
id: ADR-0015
type: adr
status: active
implementation: complete
since: v0.1.3
last-reviewed: 2026-12-30
related: [RFC-0015, DESIGN-TOOL-003]
---

# ADR-0015 — 증분 MCP 검사에서 모듈별 네이티브 선택 요약을 재사용한다

## Context

[RFC-0015](../rfcs/0015-incremental-mcp-native-selection.md)의 W7 측정에서 10k 프로젝트 증분 검사는 Release 기준 10ms를 크게 넘겼다. 프로파일은 전체 import 폐쇄의 MIR 준비와 네이티브 선택을 반복하는 비용을 지목했다. MCP와 LSP는 공통 검사 경로를 사용하므로, 서비스마다 별도 최적화를 두면 같은 분석의 결과와 캐시 일관성을 따로 관리해야 한다.

## Decision

MCP와 LSP의 공통 검사 경로에서 Salsa 의존성 그래프에 연결된 모듈별 네이티브 선택 요약을 재사용한다. 순환 import는 오류로 거부하므로 DAG를 의존성부터 한 번 전파한다. 요약 식별자는 정규 모듈 경로와 함수 이름, 또는 정규 모듈 경로·대상 타입·메서드 이름으로 구성하며 MIR 인덱스, 임시 `FuncId`, 파일 경로와 span에는 의존하지 않는다. 결과는 기존 전체 계산과 동치일 때만 사용한다. 제네릭 본문이 있는 프로그램은 모듈별 요약으로 계산할 수 없으므로 전체를 선택한다. 공개 진단과 언어 동작은 유지하고 성능 기준도 낮추지 않는다.

RFC-0015는 2026-12-30에 승인됐다. 영속 캐시의 도입 여부와 저장 키·스키마·호환성은 이번 결정 범위에서 제외하고 후속으로 미룬다. 구현 세부와 검증 현황은 [증분 네이티브 선택 설계](../design/tooling/incremental-native-selection.md)에 둔다.

## Alternatives

전체 프로젝트의 두 번째 선택 패스만 제거하는 방안은 MIR 준비와 전체 모듈 재분석을 남기며, 단일 패스의 동치가 입증되지 않았다. SCC 분할은 금지된 순환 import에만 필요한 복잡성을 추가하므로 선택하지 않는다. 네이티브 선택을 생략하거나 지연 기준을 높이면 기존 진단 계약 또는 성능 목표를 약화하므로 선택하지 않는다.

## Consequences

요약이 같을 때 변경과 무관한 모듈의 선택 분석을 건너뛸 수 있고, MCP와 LSP는 같은 결과 계약을 유지한다. 대신 요약에 포함할 입력과 Salsa 의존 관계를 정확히 정의하고, 전체 계산과의 차등 검증을 통과해야 한다. 세션 밖 캐시의 정책은 이 결정에 포함하지 않는다. 구체적인 요약 입력, 식별자 필드, 그래프 방향, 폴백 조건 및 검증 사례는 [RFC-0015](../rfcs/0015-incremental-mcp-native-selection.md)에 둔다.

## Related Documents

[RFC-0015 — 증분 MCP 검사에서 네이티브 선택 분석 재사용](../rfcs/0015-incremental-mcp-native-selection.md) · [증분 네이티브 선택 설계](../design/tooling/incremental-native-selection.md)

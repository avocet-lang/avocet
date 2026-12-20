---
title: 네이티브 경로가 거부하는 본문의 check 진단
id: ADR-0008
type: adr
status: active
implementation: complete
since: v0.1.2
last-reviewed: 2026-12-19
related: [DESIGN-CG-003, DESIGN-MEM-002, DESIGN-MIR-001, QUALITY-MEM-001]
---

# ADR-0008: 네이티브 경로가 거부하는 본문의 check 진단

> 2026-12-19에 A안을 채택했다. 선택 분석 비용이 늘더라도 기본 `check`에서 네이티브 실행을 막는 문제를 미리 알 수 있어야 한다.

## Context

COR-5(0.1.2-w2)에서 트리 방출기를 제거해 Cranelift의 모든 본문은 소유권 CFG 경로로만 컴파일된다. 이 경로가 거부한 본문은 `run`·`build`에서 오류가 된다.

기존 사전 검사는 클로저·맵·태스크와 비동기 본문만 `E4017`로 보고하고 나머지 거부 본문은 엄격 할당 감사에서 `W4019`로 경고했다. 트리 방출기 제거 후에도 이 구분이 남아 `check`를 통과한 프로그램이 `run`·`build`에서 실패할 수 있었다.

- 구현: [네이티브 사전 검사](../../crates/avocet-codegen-cranelift/src/jit_project.rs)
- 검증: [CLI 진단 일치 테스트](../../crates/avocet-cli/tests/week85_check_build_parity_e2e.rs), [LSP 테스트](../../crates/avocet-lsp/tests/lsp_protocol_tests.rs), [MCP 테스트](../../crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs)

## Decision

네이티브 호스트 타깃에서 `check`는 소유권 CFG 경로가 거부하는 모든 본문을 엄격 감사 여부와 관계없이 `E4017`로 보고한다. 거부 이유와 위치는 `run`·`build`의 `E4017`과 같은 것(`jit_ownership::rejection`)을 쓴다. `W4019`는 폐기하고 진단 코드 표에서 "사용하지 않음"으로 남긴다.

## Alternatives

| 안 | 내용 | 장점 | 단점 |
| --- | --- | --- | --- |
| A (채택) | 거부된 모든 본문을 `E4017`로 보고하고 `W4019` 폐기 | `check`와 `run`·`build`의 판정이 같다. 진단 코드 하나가 줄어든다. | `check`가 항상 선택 분석을 한다. `avocet-terminal`에서 약 250 ms에서 740 ms로 느려진다. 명세(영문·한국어) 변경. |
| B | 현재 구분을 유지하고 `W4019` 메시지와 문서만 고침 | 변경이 작고 `check` 속도가 그대로다. | `check` 통과 후 `build` 실패가 남는다. 경고가 엄격 감사에서만 보인다. |
| C | A를 하되 선택 분석 결과를 캐시하거나, 플래그(예: `check --native`)로 켤 때만 수행 | 기본 `check` 속도를 지킨다. | 캐시 무효화 또는 새 CLI 옵션이 필요하다. 플래그 방식은 기본 동작이 B와 같다. |

## Consequences

- `check`가 네이티브 실행 가능 여부를 정확히 보고한다. LSP·MCP의 진단도 `build`와 일치한다.
- `check` 비용이 늘어난다. 증가분이 문제가 되면 선택 분석의 증분화나 캐시(C)를 후속으로 검토한다.
- 위 Context의 명세·설계·품질·참조 문서와 `jit_project.rs` 주석을 같은 커밋에서 고친다. 엄격 감사 픽스처 중 `W4019`를 기대하는 것이 있으면 `E4017`로 옮긴다.
- WASM 타깃의 `check`는 별도 검사를 따르므로 이 결정의 범위 밖이다.

### 검사 시간 측정

Windows 디버그 CLI에서 `avocet check examples/elm/counter`를 11회 실행했다. 첫 실행을 제외한 10회의 중앙값은 51.3 ms, 범위는 50.6–52.7 ms였다. 프로세스 시작 시간을 포함한다. `avocet-terminal` 소스는 이 저장소에 없어 기존 250/740 ms 측정과 직접 비교할 수 없다.

## Related Documents

[Cranelift 설계](../design/codegen/cranelift.md) · [기술 부채](../roadmap/technical-debt.md) · [0.1.2 주간 작업 계획](../roadmap/weekly-schedule-0.1.2.md) · [진단 코드](../reference/diagnostics.md)

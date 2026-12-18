---
title: 네이티브 경로가 거부하는 본문의 check 진단
id: ADR-0008
type: adr
status: draft
implementation: not-started
since: v0.1.2
last-reviewed: 2026-12-18
related: [DESIGN-CG-003, DESIGN-MEM-002, DESIGN-MIR-001, QUALITY-MEM-001]
---

# ADR-0008: 네이티브 경로가 거부하는 본문의 check 진단

> 프로젝트 관리자 결정 대기. 아래 Decision은 제안이며 승인 전에는 구현하지 않는다.

## Context

COR-5(0.1.2-w2)에서 트리 방출기를 제거해 Cranelift의 모든 본문은 소유권 CFG 경로로만 컴파일된다. 이 경로가 거부한 본문은 `run`·`build`에서 오류가 된다.

`check`의 사전 검사([`jit_project.rs`](../../crates/avocet-codegen-cranelift/src/jit_project.rs)의 `native_codegen_diagnostics`)는 트리 방출기가 있던 때의 구분을 그대로 따른다.

- 클로저·맵·태스크를 쓰는 본문(`requires_native`, `uses_task_closures`)과 비동기 본문만 `E4017`로 보고한다.
- 그 밖에 거부된 힙 본문은 `AVOCET_STRICT_ALLOC_AUDIT=1`에서만 `W4019`로 경고하고, 메시지는 "use the tree emitter"라고 쓴다.
- 엄격 감사가 아니면 선택 분석(`select_owned_cfg`) 결과를 보지 않고 일찍 끝난다.

그 결과 `check`를 통과한 프로그램이 `run`·`build`에서 실패할 수 있다. `avocet-terminal`의 `map_error_kind`가 그 예였다. 해당 형태는 COR-5 보완에서 지원했지만, 아직 지원하지 않는 형태(리스트 안의 박스 리스트 등, [기술 부채](../roadmap/technical-debt.md))에서는 같은 일이 생긴다. `W4019`의 메시지와 아래 문서의 설명도 없어진 트리 방출기를 가리킨다.

- 명세: [`avocet-spec.md`](../spec/avocet-spec.md) `W4019` 문단, [`avocet-spec.ko.md`](../spec/avocet-spec.ko.md) 같은 문단
- 설계: [Perceus](../design/memory/perceus.md) Known Limitations, [최적화 파이프라인](../design/mir/optimization-pipeline.md) 12단계와 그 아래 설명
- 품질: [메모리 안전성](../quality/memory-safety.md) 알려진 예외
- 참조: [진단 코드](../reference/diagnostics.md)의 `W4019` 행

## Decision

제안(미승인): 네이티브 호스트 타깃에서 `check`는 소유권 CFG 경로가 거부하는 모든 본문을 엄격 감사 여부와 관계없이 `E4017`로 보고한다. 거부 이유와 위치는 `run`·`build`의 `E4017`과 같은 것(`jit_ownership::rejection`)을 쓴다. `W4019`는 폐기하고 진단 코드 표에서 "사용하지 않음"으로 남긴다.

## Alternatives

| 안 | 내용 | 장점 | 단점 |
| --- | --- | --- | --- |
| A (제안) | 거부된 모든 본문을 `E4017`로 보고하고 `W4019` 폐기 | `check`와 `run`·`build`의 판정이 같다. 진단 코드 하나가 줄어든다. | `check`가 항상 선택 분석을 한다. `avocet-terminal`에서 약 250 ms에서 740 ms로 느려진다. 명세(영문·한국어) 변경. |
| B | 현재 구분을 유지하고 `W4019` 메시지와 문서만 고침 | 변경이 작고 `check` 속도가 그대로다. | `check` 통과 후 `build` 실패가 남는다. 경고가 엄격 감사에서만 보인다. |
| C | A를 하되 선택 분석 결과를 캐시하거나, 플래그(예: `check --native`)로 켤 때만 수행 | 기본 `check` 속도를 지킨다. | 캐시 무효화 또는 새 CLI 옵션이 필요하다. 플래그 방식은 기본 동작이 B와 같다. |

## Consequences

A를 택하면:

- `check`가 네이티브 실행 가능 여부를 정확히 보고한다. LSP·MCP의 진단도 `build`와 일치한다.
- `check` 비용이 늘어난다. 증가분이 문제가 되면 선택 분석의 증분화나 캐시(C)를 후속으로 검토한다.
- 위 Context의 명세·설계·품질·참조 문서와 `jit_project.rs` 주석을 같은 커밋에서 고친다. 엄격 감사 픽스처 중 `W4019`를 기대하는 것이 있으면 `E4017`로 옮긴다.
- WASM 타깃의 `check`는 별도 검사를 따르므로 이 결정의 범위 밖이다.

결정 뒤에는 `status`를 `active`로 바꾸고 [기술 부채](../roadmap/technical-debt.md)의 해당 행을 갱신한다.

## Related Documents

[Cranelift 설계](../design/codegen/cranelift.md) · [기술 부채](../roadmap/technical-debt.md) · [0.1.2 주간 작업 계획](../roadmap/weekly-schedule-0.1.2.md) · [진단 코드](../reference/diagnostics.md)

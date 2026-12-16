---
title: 언어 이름과 확장자
id: ADR-0005
type: adr
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-16
related: []
---

# ADR-0005: 언어 이름을 Avocet, 확장자를 `.avo`로 한다

## Context

초기 기획의 이름 `Aura`는 같은 이름의 언어가 이미 있었다. 검색으로 찾기 쉽고, LLM이 다른 언어의 문법과 혼동하지 않을 이름이 필요했다.

## Decision

| 항목 | 값 |
| --- | --- |
| 공식 언어명 | Avocet |
| 파일 확장자 | `.avo` |
| CLI | `avocet` |
| 조직과 저장소 | `avocet-lang` |
| 크레이트와 MCP URI | `avocet-*`, `avocet://...` |

## Rationale

- 주류 프로그래밍 언어, 컴파일러, CLI 도구와 이름이 겹치지 않는다. 이름에 Rust, C, Python, JS가 들어 있지 않아 LLM이 그 언어의 문법을 섞을 가능성이 작다.
- 뒷부리장다리물떼새(avocet)의 가볍고 정교한 인상이 GC 없는 네이티브 언어라는 방향과 맞는다.
- 세 글자 확장자는 입력하기 쉽고 주류 언어나 빌드 도구의 확장자와 충돌하지 않는다.

## Consequences

기획 초기의 문서에는 `Aura`라는 이름이 남아 있을 수 있다. 새 문서와 코드에는 쓰지 않는다.

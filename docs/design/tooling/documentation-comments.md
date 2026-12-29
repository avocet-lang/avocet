---
title: 문서 주석
id: DESIGN-TOOL-002
type: design
status: active
implementation: verified
since: v0.1.3
last-reviewed: 2026-12-19
related: [RFC-0010, ADR-0010]
---

# 문서 주석

## Overview

문서 주석은 `.avo` 소스에서 선언 설명을 전달하는 렉서 메타데이터다. 문법과 공개 동작은 [언어 명세](../../spec/avocet-spec.ko.md#문서-주석)와 [RFC-0010](../../rfcs/0010-document-comments.md)이 정한다. 이 설계는 렉서, 포매터, API 심볼 인덱스, `avocet doc` 사이의 책임을 정한다.

## Goals and Non-goals

- `///`와 `/** ... */`의 원문을 파싱 및 포매팅 과정에서 잃지 않는다.
- 문서 주석을 같은 어휘 범위의 다음 선언과 연결하고 API 문서에 전달한다.
- 문서 텍스트가 타입 검사, 이름 해석, 실행 코드, ABI를 바꾸지 않게 한다.
- 이번 기능에서 모듈 내부 주석, 런타임 docstring, 일반 주석의 의미는 추가하지 않는다.

## Requirements

- [RFC-0010](../../rfcs/0010-document-comments.md)의 문법, 내용 정규화, 선언 연결, 가시성 및 HTML 보안 규칙을 따른다.
- 파서는 문서 내용을 실행 가능한 AST 노드로 만들지 않는다.
- `avocet fmt`는 주석 표식과 텍스트를 보존하고 연결된 선언 직전의 위치를 유지한다.
- `avocet doc`은 공개 API의 설명을 HTML과 `llms.txt`에 출력하고, 사설 선언의 설명은 공개하지 않는다.

## Design Principles

- 렉서는 주석 경계와 원문 span을 담당한다.
- 선언 연결은 바이트 범위와 lexical trivia를 사용하며 문법 트리에 새로운 실행 구문을 추가하지 않는다.
- 포매터는 문서 텍스트를 해석하거나 재작성하지 않는다.
- 문서 생성기는 Markdown을 렌더링할 때 원시 HTML을 허용하지 않고, 상대 URL과 `http`, `https`, `mailto` 링크만 활성화한다.

## Invariants

- 문서 주석은 컴파일된 프로그램 의미와 ABI에 영향을 주지 않는다.
- 연결은 주석 뒤의 가장 가까운 선언만 대상으로 하며, 사이의 일반 주석은 연결을 끊는다.
- 빈 줄은 연결을 끊지 않는다.
- `fmt(fmt(source)) == fmt(source)`이며 문서 주석의 표식과 내용은 포매팅 전후 동일하다.

## Data Structures

렉서가 이미 반환하는 주석 `ByteSpan`을 사용한다. 문서 여부는 span의 원문 접두부(`///` 또는 `/**`)로 판별한다. 선언별 설명은 문서 생성 단계의 인덱스 항목에 선택적 Markdown 텍스트로 전달한다. 개별 주석의 원문 span은 서식 보존을 위해 계속 사용할 수 있어야 한다.

## Algorithms

1. 렉서는 기존 line/block comment 경로에서 주석 span을 수집한다. 문서 주석은 같은 span 목록에 원문을 보존한다.
2. `avocet fmt`는 AST 경계에서 앞선 주석 span을 출력한다. 문서 주석도 별도 재작성 없이 같은 규칙으로 보존한다.
3. API 인덱서는 선언 span 직전의 trivia를 찾아 문서 주석 run을 정규화하고 선언에 연결한다. 주석 run과 선언 사이에 일반 주석 또는 다른 토큰이 있으면 연결하지 않는다.
4. API 생성기는 Markdown 텍스트를 안전하게 HTML로 출력하고 `llms.txt`에는 Markdown 원문을 포함한다.

## Interfaces and Contracts

렉서의 외부 계약은 주석 span을 소스 순서대로 제공하는 것이다. 포매터의 계약은 원문 주석을 보존하고 첨부된 선언 직전에 놓는 것이다. 문서 생성기는 기존 공개 심볼 인덱스의 가시성 규칙을 따르며, 설명 필드가 없는 심볼은 현재와 동일하게 출력한다.

## Error Handling and Edge Cases

연결되지 않은 문서 주석은 오류가 아니라 일반 주석처럼 취급한다. 블록 주석의 중첩·미종료 동작은 기존 렉서 규칙을 따른다. `////`와 `/***`는 문서 표식 뒤의 문자를 내용에 보존한다. Markdown의 원시 HTML은 생성 HTML에서 비활성화하고, 링크·이미지 목적지는 상대 경로와 `http`, `https`, `mailto`만 허용한다.

## Backend-specific Considerations

문서 주석은 런타임 및 코드 생성 백엔드에 전달하지 않는다. CPU, WASM, GPU 백엔드에 별도 동작은 없다.

## Performance Considerations

포매터는 기존 주석 span 순회를 재사용한다. API 문서 생성에서만 설명 문자열을 정규화하고 렌더링한다. 컴파일 핫패스에 비용을 추가하지 않는다.

## Testing and Verification

- [`fmt_tests.rs`](../../../crates/avocet-parser/tests/fmt_tests.rs)는 문서 주석 표식과 본문 보존, 함수·필드 선언 직전 배치, 멱등성을 검사한다.
- [`cli_fmt_e2e.rs`](../../../crates/avocet-cli/tests/cli_fmt_e2e.rs)는 `avocet fmt --stdout` 및 파일 수정 경로를 검사한다.
- [`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs)는 함수·타입·필드·variant·트레이트 메서드·`extern fn` 설명, 연결 중단, HTML/`llms.txt` 출력, 비공개 심볼 제외, Markdown 서식, 원시 HTML 이스케이프 및 위험한 링크 스킴 제거를 종단 간 확인한다.

## Implementation Status

`avocet fmt`는 렉서가 수집한 모든 주석 span의 원문을 출력하므로 문서 주석을 보존한다. `avocet doc`은 API 인덱스를 만들 때 주석 span을 선언 span에 연결하고 Markdown 설명을 보관한다. HTML 렌더링은 Markdown 파서가 분류한 원시 HTML 이벤트를 텍스트 이벤트로 바꿔 출력 인코더가 `<`, `>`, `&`를 이스케이프하게 한다. `llms.txt`에는 원본 Markdown을 포함한다. 구현은 [`fmt.rs`](../../../crates/avocet-parser/src/fmt.rs), [`docgen.rs`](../../../crates/avocet-cli/src/docgen.rs), [`index.rs`](../../../crates/avocet-hir/src/index.rs)에 있다.

## Known Limitations

`//!` 및 `/*! ... */` 모듈 설명은 지원 대상이 아니다.

## Related Documents

[RFC-0010](../../rfcs/0010-document-comments.md) · [ADR-0010](../../adr/0010-document-comments.md) · [언어 명세](../../spec/avocet-spec.ko.md#문서-주석) · [문서 정책](../../documentation-policy.md)

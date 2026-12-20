---
title: 문서 주석 문법
id: ADR-0010
type: adr
status: active
implementation: verified
since: v0.1.2
last-reviewed: 2026-12-19
related: [RFC-0010, DESIGN-TOOL-002]
---

# ADR-0010 — 문서 설명은 선언 앞의 주석으로 작성한다

## Context

공개 API는 `avocet doc`으로 생성할 수 있지만, 소스에서 API 설명을 제공하는 문법은 없다. 함수 본문 안의 문자열을 설명으로 쓰는 방식은 본문 없는 문서용 `extern fn`, 필드, enum variant와 맞지 않는다.

## Decision

[RFC-0010](../rfcs/0010-document-comments.md)에 따라 `///`와 `/** ... */`를 선언 앞의 문서 주석으로 사용한다. 주석은 프로그램 의미를 바꾸지 않는 렉서 메타데이터로 보존하고, 연결 규칙과 문서 생성 동작은 RFC를 따른다.

## Alternatives

Python식 docstring은 선언 본문과 런타임 문자열 의미를 요구한다. `#[doc = "..."]` 같은 속성은 별도의 속성 문법을 추가한다. 두 방식보다 기존 주석 표식을 재사용하는 편이 단순하다.

## Consequences

문서 설명은 소스 선언 가까이에 있어 API와 함께 변경할 수 있다. 렉서·포매터·문서 생성기는 주석의 문서 성격을 보존해야 한다. `avocet fmt`는 형식과 배치를 보존하고 `avocet doc`은 공개 API 설명을 생성한다.

## Related Documents

[RFC-0010](../rfcs/0010-document-comments.md) · [문서 주석 설계](../design/tooling/documentation-comments.md) · [언어 명세](../spec/avocet-spec.ko.md#문서-주석)

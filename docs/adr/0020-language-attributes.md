---
title: 선언 Attribute는 닫힌 built-in 집합과 공통 검증으로 도입한다
id: ADR-0020
type: adr
status: active
implementation: not-started
since: pending
last-reviewed: 2026-12-21
related: [RFC-0020, RFC-0010, DESIGN-FE-002, DESIGN-MIR-001, DESIGN-TOOL-002]
---

# ADR-0020 — 선언 Attribute는 닫힌 built-in 집합과 공통 검증으로 도입한다

## Context

함수의 인라인 의도와 API의 사용 중단 예정·미안정 상태를 표시할 언어 수단이 없었다. 기능마다 문법과 검증을 따로 만들면 인자 형식, 진단, 캐시 처리와 도구 표시가 갈라진다. 한편 Avocet은 One-Obvious-Way, 플랫폼 독립성, 메모리 안전성과 향후 형식 검증 가능성을 지켜야 하므로, 선언 단위 조건부 컴파일이나 안전성 검사를 끄는 Attribute처럼 언어 의미를 target이나 사용자 선언에 따라 바꾸는 장치는 받아들일 수 없다.

## Decision

[RFC-0020](../rfcs/0020-language-attributes.md)을 승인한다.

- 선언 앞의 `@name` 또는 `@name(key: value, ...)` 형식 하나만 쓴다. 인자 값은 보간 없는 문자열 리터럴이다.
- 컴파일러가 아는 built-in만 허용하는 닫힌 집합이다. 이번에 정의하는 것은 Optimization Hint `@inline`과 API Metadata `@deprecated`, `@experimental` 셋이다.
- 검증은 HIR 단계에서 고정된 등록표로 한 번 수행하고, 결과를 문자열이 아니라 타입이 있는 선언 metadata로 보존한다. 각 metadata는 그것을 소비하는 단계까지만 전달한다.
- `@inline`은 무시할 수 있는 힌트이며 평가 순서, 소유권, 트랩, 계약과 ABI를 바꾸지 않는다.
- `@deprecated`와 `@experimental`은 사용 위치에 warning을 내며 빌드를 실패시키지 않는다. 상태는 trait 메서드에서는 trait 선언에만 두고, 별칭을 거쳐도 원본 선언 기준으로 진단한다.
- 오류 범주 다섯 개(`E4020`~`E4024`)와 경고 범주 두 개(`W4025`, `W4026`)를 배정하고 일반 구문 오류는 기존 코드를 재사용한다.
- 조건부 컴파일(`@cfg`), 사용자 정의 Attribute, 강제 인라인(`@noinline`, `@inline(always)`), warning 제어 문법, 검증형·ABI·형식 검증 Attribute와 안전성 검사를 약화하는 Attribute는 도입하지 않는다.
- 모듈, 필드, enum variant는 적용 대상에서 제외하며 이를 위해 새 선언 문법을 만들지 않는다.

## Alternatives

- **문서 주석 규약:** 문법 변경이 없지만 컴파일러가 검증하거나 사용 위치에 진단할 수 없다.
- **Attribute를 이름–문자열 쌍으로 보존:** 단순하지만 각 소비자가 다시 해석하게 되어 검증과 의미가 갈라진다.
- **열린 Attribute 집합(알 수 없는 이름은 무시):** 도구 확장에 유리하지만 오타를 숨기고 같은 의미의 여러 철자를 허용한다.
- **`@cfg` 포함:** target별 선언 선택이 가능하지만 target마다 다른 공개 API, 검사되지 않는 비활성 본문과 feature 체계가 필요하다. 플랫폼 차이는 표준 라이브러리, HAL, 런타임과 패키지 계층이 다룬다.
- **`@inline`을 강제 지시로 정의:** 백엔드 간 같은 결과를 보장하기 어렵고 코드 크기와 결합된다.

## Consequences

- 렉서에 `@` 토큰이 생기고, 파서·Formatter·HIR·패키지 interface·`avocet doc`·LSP·MCP가 같은 metadata를 사용한다.
- 원본 선언 위치를 경고에 넣어야 하므로, 위치 정보를 모듈 interface 지문과 분리해 본문 변경이 의존 모듈 재분석을 일으키지 않게 해야 한다. 방법은 [Language Attribute 설계](../design/frontend/language-attributes.md)가 정한다.
- 새 Attribute는 등록표에 항목을 더하는 것으로 추가하되, 각 Attribute는 별도 RFC로 의미와 분류를 정한다. 검증형 Attribute는 사용자의 선언만으로 참으로 간주하지 않는다.
- 조건부 컴파일이 반드시 필요한 구체적 사례가 확인되면 이 결정을 다시 검토한다. 이때는 새 RFC와 새 ADR을 쓴다.

## Related Documents

[RFC-0020](../rfcs/0020-language-attributes.md) · [Language Attribute 설계](../design/frontend/language-attributes.md) · [RFC-0010 문서 주석](../rfcs/0010-document-comments.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) · [진단 코드](../reference/diagnostics.md) · [0.1.4 일정](../roadmap/schedule-0.1.4.md)

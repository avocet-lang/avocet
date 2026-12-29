---
title: 구조체의 비공개 필드는 정의 모듈에서만 접근한다
id: ADR-0031
type: adr
status: active
implementation: verified
since: v0.1.8
last-reviewed: 2026-12-30
related: [RFC-0028, DESIGN-FE-004]
---

# ADR-0031: 구조체의 비공개 필드는 정의 모듈에서만 접근한다

## Context

구조체 필드에 `pub`을 쓸 수 있지만, 이 결정 전의 컴파일러는 다른 모듈의 접근을 막지 않았다. 다른 모듈이 비공개 필드를 읽고, 바꾸고, 리터럴이나 JSON으로 위조할 수 있어 구조체로 내부 상태를 보호하지 못했다.

## Decision

`pub`이 없는 필드는 구조체를 정의한 모듈에서만 이름으로 접근할 수 있다. 상세 규칙은 [RFC-0028](../rfcs/0028-struct-field-visibility.md)을 따른다. 승인하면서 다음을 확정했다(2026-12-30).

| 항목 | 결정 |
| --- | --- |
| 적용 방식 | 경고 기간 없이 한 릴리스에서 바로 오류로 바꾼다 |
| 비공개 필드가 있는 구조체의 WIT 내보내기 | 컴파일 오류(`E4017`)로 거부한다 |
| variant 필드의 `pub` | 문법에서 뺀다(`E1020`). 포매터는 바꾸지 않는다 |

## Alternatives

- **먼저 경고하고 다음 릴리스에서 오류로 바꾼다.** 고칠 시간을 주지만 그동안 내부 상태가 보호되지 않고 임시 진단이 필요하다.
- **WIT로 계속 내보내거나 경고만 한다.** 기존 컴포넌트는 유지되지만 WIT record에는 필드의 공개 범위가 없어 호스트가 비공개 값을 읽고 위조할 수 있다.
- **variant 필드의 `pub`을 계속 받아들인다.** 구조체에서는 접근을 정하는 `pub`이 variant에서는 효과가 없어 오해를 부른다.
- **포매터가 variant 필드의 `pub`을 지운다.** 구문 오류가 있는 파일은 포매팅하지 않는다는 원칙에 예외가 생긴다.

경계와 리터럴, JSON의 대안은 [RFC-0028](../rfcs/0028-struct-field-visibility.md#alternatives)에 있다.

## Consequences

- 표준 라이브러리와 패키지가 구조체의 내부 상태를 숨기고, 비공개 필드의 이름과 타입을 자유롭게 바꿀 수 있다.
- 소스 호환성이 깨진다. 다른 모듈의 비공개 필드를 쓰던 코드, variant 필드에 `pub`을 쓴 코드, 비공개 필드가 있는 구조체를 WIT로 내보내던 WASM 프로그램을 고쳐야 한다. `CHANGELOG`에 이관 방법을 적는다.
- WASM 진입 모듈의 `pub struct`는 비공개 필드를 가질 수 없다. 공개 함수가 쓰지 않아도 WIT에 실리기 때문이다. 이 제약이 불편하면 WIT에 싣는 타입의 범위를 다시 검토한다.

## Related Documents

- [RFC-0028](../rfcs/0028-struct-field-visibility.md)
- [필드 공개 범위 검사 설계](../design/frontend/struct-field-visibility.md)

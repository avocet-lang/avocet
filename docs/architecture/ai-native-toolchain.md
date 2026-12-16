---
title: AI-Native 도구 구조
id: ARCH-AI-001
type: architecture
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-16
related: [ARCH-SYS-001, RFC-0002]
---

# AI-Native 도구 구조

CLI, 언어 서버, MCP 서버는 같은 분석 코드를 사용하고 출력 형식만 다르다.

| 구성 요소 | 책임 |
| --- | --- |
| `avocet-diag` | 진단 코드와 심각도, 위치, 패치. 사람용 출력과 AI-JSON을 같은 진단에서 만든다. |
| `avocet-mcp` | 디스크에 쓰지 않은 편집 내용을 가상 버퍼로 검사하고, 패치를 적용하고, 테스트를 실행한다. |
| `avocet-lsp` | 편집기에 진단, 호버, 완성을 제공한다. 네트워크 없이 의존성을 해석한다. |
| `avocet-cli` | `--error-format ai-json`, `avocet spec`, `avocet doc` |

## MCP 도구와 리소스

| 이름 | 용도 |
| --- | --- |
| `avocet_check` | 가상 버퍼 또는 파일 검사 |
| `avocet_apply_patch` | 진단의 패치 적용 |
| `avocet_query_symbol` | Avocet, C(`c:`), Python(`py:`) 심볼의 시그니처와 링크 정보 |
| `avocet_run_tests` | 인라인 테스트 실행 |
| `avocet_slice_context` | 수정에 필요한 주변 코드만 추출 |
| `avocet_profile_hal` | HAL 추적 기록 분석 |
| `avocet://spec/compact` | 바이너리에 내장한 영문 압축 명세 |

## 안전 장치

- 패치는 의도를 보존하는 국소 수정만 담는다. 자동으로 적용해도 되는 패치만 `safe_auto_apply`로 표시한다.
- 계약을 약하게 만드는 수정은 `W9001`로 알린다.
- 압축 명세는 컴파일할 때 포함되므로 도구의 버전과 명세의 버전이 어긋나지 않는다.

출력 형식은 [AI-JSON 스키마](../spec/ai-json-v1.0.schema.json), 진단 목록은 [진단 코드](../reference/diagnostics.md), 사용 절차는 [명세 9절](../spec/avocet-spec.ko.md#9-ai-에이전트-mcp-실행-프로토콜)에 있다.

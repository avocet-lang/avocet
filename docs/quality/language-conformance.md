---
title: 언어 명세 준수 기준
id: QUALITY-CONF-001
type: quality
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-26
related: [QUALITY-TEST-001, QUALITY-PARITY-001, DESIGN-STD-001]
---

# 언어 명세 준수 기준

| 기준 | 검사 |
| --- | --- |
| `check`를 통과한 프로그램은 JIT, Debug, Release에서 코드 생성이나 링크에 실패하지 않는다. | [`language_ui_fixtures_and_native_values_e2e.rs`](../../crates/avocet-cli/tests/language_ui_fixtures_and_native_values_e2e.rs), [`cli_check_build_parity_e2e.rs`](../../crates/avocet-cli/tests/cli_check_build_parity_e2e.rs) |
| 지원하지 않는 조합은 빌드 전에 타깃과 원인을 진단한다. | `tests/ui`의 `E4017` 스냅샷, [`wasm_cli_e2e.rs`](../../crates/avocet-cli/tests/wasm_cli_e2e.rs) |
| 모든 진단은 등록된 코드와 정확한 위치를 가진다. | AI-JSON 스냅샷과 [스키마](../spec/ai-json-v1.0.schema.json) |
| 영문과 한국어 명세의 버전이 같다. | `release_ffi_and_gpu_e2e`, `release_recipes_e2e` |
| `avocet spec`, MCP 리소스, 저장소의 명세가 같다. | [`packages_docs_registry_and_build_cache_e2e.rs`](../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs), [`cli_mcp_stdio_e2e.rs`](../../crates/avocet-cli/tests/cli_mcp_stdio_e2e.rs) |
| 명세와 문법의 `avocet` 코드 블록이 컴파일되고, 영문과 한국어 명세의 블록이 같다. | [`language_spec_code_blocks_e2e.rs`](../../crates/avocet-cli/tests/language_spec_code_blocks_e2e.rs), [블록 표기](../spec/README.md#코드-블록) |
| 매니페스트 표준의 예제가 파싱된다. | `avocet-pkg` 단위 테스트 |
| 포매터를 두 번 적용해도 결과가 같다. | `avocet-parser`의 `fmt_tests` |

## 명세를 바꿀 때

1. 영문과 한국어 명세, 필요하면 [문법](../spec/grammar-ebnf.md)을 같은 커밋에서 고친다.
2. 새 진단은 [진단 코드](../reference/diagnostics.md)에 추가한다.
3. 공개 동작이 바뀌면 `CHANGELOG.md`에 적고, 릴리스 때 명세 버전을 올린다.

## 남은 빈틈

두 언어 명세의 본문이 같은지는 자동으로 검사하지 않는다. 릴리스 때 절과 진단 코드 목록을 비교한다. [백로그](../roadmap/backlog.md#검증)

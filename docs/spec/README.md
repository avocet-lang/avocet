# 공식 명세

Avocet 프로그램과 도구가 지켜야 하는 공개 계약이다. 구현 방법은 [설계](../design/README.md), 현재 지원하는 타깃은 [타깃 지원표](../reference/target-support.md)에 있다.

| 문서 | 정의하는 내용 | 관계 |
| --- | --- | --- |
| [avocet-spec.md](avocet-spec.md) | 언어, 표준 라이브러리, FFI, MCP 사용 규칙 | 언어 명세의 원본. `avocet spec`과 `avocet://spec/compact`에 내장된다. |
| [avocet-spec.ko.md](avocet-spec.ko.md) | 같은 내용의 한국어본 | 영문과 같은 커밋에서 고친다. 다르면 영문이 우선한다. |
| [grammar-ebnf.md](grammar-ebnf.md) | 문법(EBNF)과 구문별 예제 | 구문의 원본이다. 의미는 압축 명세를 따른다. |
| [package-manifest.md](package-manifest.md) | `Avocet.toml`의 키, 경로 해석, 병합, 오류 | 매니페스트의 원본이다. 예제는 파서 테스트가 검사한다. |
| [package-manifest.ko.md](package-manifest.ko.md) | 매니페스트 표준의 한국어본 | 영문과 함께 고친다. |
| [ai-json-v1.0.schema.json](ai-json-v1.0.schema.json) | `--error-format=ai-json` 출력의 JSON 스키마 | 진단 크레이트가 컴파일할 때 내장한다. |

## 코드 블록

[`language_spec_code_blocks_e2e.rs`](../../crates/avocet-cli/tests/language_spec_code_blocks_e2e.rs)가 두 압축 명세와 문법 문서의 모든 `avocet` 블록을 컴파일한다. 블록의 종류는 코드 펜스의 `avocet` 뒤에 적는다.

| 표기 | 용도 | 검사 |
| --- | --- | --- |
| `avocet` | 완전한 모듈 | 오류가 없고, `test` 블록이 있으면 통과한다. |
| `avocet error=E4028` | 의도적 오류 예제 | 적힌 코드의 오류만 난다. |
| `avocet fragment=이름` | 문장이나 일부 정의만 있는 부분 코드 | 테스트의 `fragment` 함수가 앞뒤 코드를 채우면 오류가 없다. 새 이름은 그 함수에 추가한다. |

`{ ... }`처럼 문법에 없는 생략 표기는 쓰지 않는다. 영문과 한국어 압축 명세의 블록은 `//` 주석만 다를 수 있다.

## 분량

압축 명세는 AI 에이전트의 문맥에 한 번에 넣을 수 있는 분량을 유지한다. 주제별 상세 명세가 필요해지면 `spec/language/`에 추가하되, 같은 규칙을 두 번 정의하지 않도록 어느 문서가 원본인지 이 표에 적는다.

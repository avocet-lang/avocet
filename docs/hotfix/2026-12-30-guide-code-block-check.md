# Hotfix: 가이드의 코드 블록을 자동으로 검사하지 않음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-30`

## 문제

### 현재 동작

[`language_spec_code_blocks_e2e.rs`](../../crates/avocet-cli/tests/language_spec_code_blocks_e2e.rs)는 명세 문서 세 개만 검사한다. `docs/guides/`의 `avocet` 블록은 언어가 바뀌어 컴파일되지 않아도 알 수 없다. [명세 코드 블록 hotfix](completed/2026-12-26-spec-code-block-check.md)는 가이드를 범위에서 뺐다.

2026-12-30에 0.1.7 개발 빌드(`b05c599`)로 가이드의 블록 23개를 각각 `avocet check`했다. 16개가 통과했고, 나머지 7개는 문서가 의도한 결과였다.

| 블록 | 결과 | 이유 |
| --- | --- | --- |
| [avocet-doc.md](../guides/avocet-doc.md) 105행, 115행 | `E1024`, `E1020` | `llms.txt` 출력 예시 안의 블록 |
| [02장](../guides/tutorials/02-values-and-types.md) 56행, [10장](../guides/tutorials/10-diagnostics-and-builds.md) 9행 | `E4001` | 의도한 오류 예제 |
| [06장](../guides/tutorials/06-mutable-value-semantics.md) 64행 | `E2041` | 의도한 오류 예제 |
| [07장](../guides/tutorials/07-contracts-and-defer.md) 72행 | `E4002` | 앞 블록에 이어 저장하는 예제 |
| [09장](../guides/tutorials/09-modules-and-packages.md) 43행 | `E4002` | 다른 패키지의 모듈을 쓰는 예제 |

지금 틀린 예제는 찾지 못했다. `test` 블록의 실행 결과는 확인하지 않았다.

이 작업은 철회한 [RFC-0006](../rfcs/0006-self-hosting-compiler.md#철회에-따른-작업-이관)에서 옮겼다.

### 기대 동작

- 가이드의 모든 `avocet` 블록을 컴파일하고, `test` 블록이 있으면 실행한다.
- 의도한 오류 예제는 적힌 코드의 오류만 낸다.
- 이어지는 블록과 여러 파일로 된 예제도 빠짐없이 검사한다.

### 재현

가이드의 `avocet` 블록 하나를 틀리게 바꾸고 `cargo nextest run -p avocet-cli --test language_spec_code_blocks_e2e`를 실행한다. 검사 대상이 아니므로 통과한다.

## 영향과 원인

- 영향받는 사용자: 튜토리얼과 가이드의 예제를 따라 하는 사용자.
- 원인 판단: 테스트가 문서 세 개의 경로만 가진다.
- 명세상 제한인지 구현 결함인지: 검증 범위의 누락.

## 범위

### 포함

- `docs/guides/`와 `docs/guides/tutorials/`의 `avocet` 블록
- 이어지는 블록과 여러 파일 예제의 표기

### 제외

- `sh`, `toml` 등 다른 언어의 블록과 명령 출력
- RFC와 설계 문서의 코드

## 관련 계약과 설계

- 블록 표기: [명세 폴더 안내](../spec/README.md#코드-블록)
- 검사 기준: [언어 명세 준수 기준](../quality/language-conformance.md)
- 기존 회귀 테스트: `language_spec_code_blocks_e2e`

## 수정 계획

1. [ ] 기존 표기(`error=`, `fragment=`)로 표현할 수 없는 이어지는 블록과 여러 파일 예제의 표기를 정한다.
2. [ ] 기존 테스트의 블록 읽기와 검사를 함께 쓰도록 대상을 넓힌다. 바깥 코드 펜스 안의 블록은 제외한다.
3. [ ] 가이드의 코드 펜스에 표기를 적고 어긋난 예제를 고친다.
4. [ ] 예제를 일부러 틀리게 바꿔 검사가 실패하는지 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 가이드 블록 검사 | 확장한 코드 블록 테스트 | 모든 블록 검사, 실패 0건 | 미실행 |
| 어긋남 탐지 | 예제를 틀리게 바꿔 실행 | 문서와 줄 번호를 보고하고 실패 | 미실행 |
| 기존 검사 | `language_spec_code_blocks_e2e` | 실패 0건 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 코드 펜스의 추가 표기가 문서 화면의 구문 강조에 영향을 주는지 확인한다.
- 컴파일러 동작은 바꾸지 않는다. 문제가 있으면 테스트 대상만 되돌린다.

## 결과

등록만 했다. 현재 블록을 한 번 검사했으며 수정은 하지 않았다.

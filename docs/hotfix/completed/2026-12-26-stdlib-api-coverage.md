# Hotfix: 표준 라이브러리 API 계약 검증 범위

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

표준 라이브러리의 공개 API 가운데 무엇이 테스트되는지 알 수 없었다. API 목록이 선언, 심볼 인덱스, 메서드 표, 생성 문서에 나뉘어 있고, 오류와 경계 계약의 검증 여부를 센 기록도 없었다.

### 기대 동작

공개 API 전체에 대해 정상 결과와 실패 계약의 테스트 유무를 같은 방법으로 다시 셀 수 있다. 누락은 이름과 수치로 남는다.

### 재현

```sh
cargo nextest run -p avocet-cli --test stdlib_api_coverage_e2e
```

수정 전에는 이 검사와 집계 결과가 없었다.

## 영향과 원인

집계 결과는 [보고서](../../reports/stdlib-api-coverage.md)에 있다. 작성 시점의 수치는 다음과 같다.

| 항목 | 결과 |
| --- | --- |
| 공개 API | 227개 |
| 정상 결과를 확인하는 테스트가 있는 API | 208/227 (91.6%) |
| 검증된 실패 계약 | 51/105 (48.6%) |
| `Err` | 21/65 |
| `none` | 23/28 |
| 트랩 | 7/12 |
| 계약이 모두 검증된 API | 164/227 (72.2%) |

`Err`의 누락 44개는 `std.fs` 15개, `std.http` 8개, `std.net` 8개, `std.db` 7개, `std.tensor` 6개다.

집계 중 다음 결함을 찾았다. 이 작업에서는 고치지 않았다.

| 결함 | 기록 |
| --- | --- |
| `[f64]` 내적이 해제된 리스트를 읽어 0을 반환한다. | [완료된 P0 계획](2026-12-26-fused-dot-freed-lists.md) |
| `std.par.zip_map`이 길이 계약을 검사하지 않고 결과를 자른다. | [완료된 계획](2026-12-26-par-zip-map-length-contract.md) |
| 네이티브가 변수로 나누는 `Duration.div`를 거부한다. | [완료된 계획](2026-12-26-duration-div-variable.md) |
| `std.par` 함수 7개와 `ArenaSlot`은 문서에 있지만 `E4002`로 쓸 수 없다. | [기술 부채](../../roadmap/technical-debt.md) |
| 동작하는 내장 API 55개의 이름이 생성 문서에 없다. | [기술 부채](../../roadmap/technical-debt.md) |

## 범위

### 포함

- 공개 API 목록과 계약의 집계, 증거 목록, 자동 검사, 보고서.

### 제외

- 누락된 테스트의 작성과 위 결함의 수정.
- 타깃별 검증 범위. 어느 백엔드에서 실행했는지는 구분하지 않는다.

## 관련 계약과 설계

- 집계 기준: [테스트 전략](../../quality/testing-strategy.md#표준-라이브러리-api-범위)
- 공개 계약: [API 호환성](../../design/stdlib/api-compatibility.md)

## 수정 계획

1. [x] `avocet doc --stdlib`, 컴파일러의 메서드 표, 명세를 비교해 공개 API 목록을 정한다.
2. [x] 시그니처에서 계약을 정하고, 기존 테스트를 읽어 [증거 목록](../../../tests/stdlib-api-coverage.json)을 만든다.
3. [x] 목록과 증거를 검사하고 보고서를 만드는 [`stdlib_api_coverage_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs)를 추가한다.
4. [x] 테스트가 없는 API를 시험 실행하고, 찾은 결함과 누락을 기록한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 집계와 보고서 | `cargo nextest run -p avocet-cli --test stdlib_api_coverage_e2e` | 실패 0건 | 3/3 통과 |
| 잘못된 증거 탐지 | 증거 목록이나 보고서를 8가지로 바꿔 같은 테스트 실행 | 모두 실패로 보고 | 8/8 탐지. 없는 테스트 이름, 없는 API, 없는 계약, API를 쓰지 않는 파일, 실행되지 않는 파일, 호출할 수 있는 API의 잘못된 표시, 지운 증거, 오래된 보고서 |
| 증거로 적은 테스트 | `cargo nextest run -p avocet-cli`로 `std_*_e2e` 등 14개 테스트 파일 | 실패 0건 | 58/58 통과, 속도 테스트 3개 제외 |
| 나머지 증거 | `week97_llvm_pools_maps_e2e`와 `map_matrix_e2e`의 관련 테스트, `avocet test`로 픽스처 10개 | 실패 0건 | 7/7 통과, 픽스처 10개 통과 |
| 포맷과 린트 | `cargo fmt --all --check`, `cargo clippy -p avocet-cli --test stdlib_api_coverage_e2e -- -D warnings` | 오류·경고 0건 | 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

모든 실행은 Windows x86-64에서 했다. Linux와 macOS에서는 실행하지 않았다. PostgreSQL과 PyTorch가 필요한 증거 5개는 테스트를 읽어 확인했고 실행하지 않았다. 전체 워크스페이스 회귀는 남은 hotfix를 마친 뒤 한 번 실행한다.

## 위험과 복구

- 증거는 사람이 테스트를 읽고 고른다. 자동 검사는 파일, 테스트 이름, API 이름, 실행 주체가 있는지만 확인하고 단언이 충분한지는 판단하지 않는다.
- 계약마다 테스트가 하나 있으면 검증된 것으로 센다. 모든 경계 입력을 검사했다는 뜻이 아니다.
- 표준 라이브러리에 API를 추가하면 보고서가 달라져 테스트가 실패한다. 증거를 적고 보고서를 다시 만든다.
- 플랫폼에 의존하지 않는 테스트이므로 CI의 `ci` 프로필에는 넣지 않았다. `tools/run-local-tests.py`가 실행한다.

## 결과

공개 API 227개의 계약 332개 가운데 259개에 테스트가 있음을 확인했다. 나머지 73개는 보고서에 이름으로 남겼고 [백로그](../../roadmap/backlog.md#검증)에 연결했다. 제품 코드는 바꾸지 않았다.

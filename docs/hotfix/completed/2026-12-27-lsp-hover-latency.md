# Hotfix: 편집 뒤 LSP hover가 다섯 배 느려짐

상태: `completed` | 담당: `미정` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

여러 모듈로 된 프로젝트에서 파일을 편집한 직후의 hover가 약 6 ms에서 31 ms로, `didChange` 처리가 약 51 ms에서 82 ms로 느려졌다. 전체 회귀의 속도 검사 `beta2_mcp_and_lsp_latency_regression_10k`가 hover 상한 10 ms를 넘어 실패했다([보고서](../../reports/local-tests/latest.md)).

### 기대 동작

1만 줄 프로젝트의 hover 중앙값이 Release에서 10 ms 미만이다.

### 재현

```sh
cargo test --release -p avocet-cli --test release_editor_servers_and_vsix_e2e -- --ignored --nocapture beta2_mcp_and_lsp_latency_regression_10k
```

2026-12-27에 Windows x86-64(Intel Core i7-9700KF)에서 커밋별로 세 번씩 측정한 중앙값의 범위다. 마지막 행은 두 번 측정했다.

| 소스 | `didChange` (ms) | hover (ms) |
| --- | ---: | ---: |
| `8b13f0d` (직전 커밋) | 50.6–51.5 | 5.9–6.1 |
| `774960b` | 81.4–81.8 | 30.9–31.2 |
| `0742df1`에 입력 변경 횟수 출력을 더한 것 | 87.0–87.3 | 32.4–32.9 |
| 위에서 `collect_modules`의 되쓰기를 뺀 것 | 50.7–50.8 | 5.9–6.1 |

## 영향과 원인

- 영향받는 사용자·기능·타깃: 여러 파일을 연 편집기의 LSP 사용자. 컴파일 결과에는 영향이 없다. 같은 검사의 MCP 측정은 상한 안에 있다.
- 원인 판단: 같은 Salsa 입력을 두 함수가 서로 다른 값으로 번갈아 쓴다. [`server.rs`](../../../crates/avocet-lsp/src/server.rs)의 `deps_for`는 가져온 모듈의 `deps`를 비워(`None`) 저장하고, `collect_modules`는 채워서(`Some`) 다시 저장한다. 값이 매번 달라지므로 내용이 바뀌지 않은 모듈까지 다시 분석한다.
- 근거: 이 검사의 편집 20번 동안 `set_imports`가 1,560번 실행됐고, `Some`이 든 값과 들지 않은 값이 780번씩이었다. 되쓰기만 빼면 수정 전 속도로 돌아온다.
- 도입 시점: `774960b`([전이 레코드 불변식](2026-12-26-transitive-record-invariant.md)). 간접으로 가져온 레코드의 불변식을 검사하려고 되쓰기를 추가했다.
- 명세상 제한인지 구현 결함인지: 구현 결함.

## 범위

### 포함

- 패키지에 속하지 않은 파일의 의존성 입력을 한 형태로만 저장하기.
- 편집 뒤 바뀌지 않은 모듈을 다시 분석하지 않는지 확인하는 테스트.

### 제외

- 되쓰기를 단순히 없애는 것. 간접으로 가져온 레코드의 불변식이 LSP에서 다시 누락된다.

## 관련 계약과 설계

- 기준: [성능 목표](../../quality/performance-targets.md)
- 기존 회귀 테스트·사례: [`release_editor_servers_and_vsix_e2e.rs`](../../../crates/avocet-cli/tests/release_editor_servers_and_vsix_e2e.rs), [`lsp_protocol_tests.rs`](../../../crates/avocet-lsp/tests/lsp_protocol_tests.rs)의 전이 불변식 검사

## 수정 계획

1. [x] `deps_for`가 처음부터 간접 의존성을 채워 저장하도록 바꿀 수 있는지, 순환 가져오기를 어떻게 다룰지 확인한다. 패키지 경로의 `prepare_package_deps_all`은 이미 전체 의존성을 채운다.
2. [x] 한 입력에 한 형태만 저장하도록 고친다.
3. [x] 측정 시간에 의존하지 않도록, 편집 한 번에 다시 쓰는 입력의 수를 검사하는 테스트를 추가한다.
4. [x] MCP의 `deps_for`와 `module_closure`에도 같은 반복이 있는지 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 명령 | hover 중앙값 10 ms 미만, `8b13f0d`와 같은 수준 | 통과. 3회 측정에서 hover 2.3–2.4 ms, `didChange` 6.0–6.5 ms |
| 전이 불변식 | `cargo nextest run -p avocet-lsp -p avocet-mcp` | 통과 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 간접으로 가져온 레코드의 진단, 순환 가져오기, 편집 뒤의 진단 갱신.
- 실패 시 복구: 변경을 되돌린다. 현재 동작은 느리지만 진단은 올바르다.

## 결과

`deps_for`가 가져온 파일의 의존성을 먼저 준비하고 채운 형태로 한 번만 저장한다. `collect_modules`의 되쓰기는 없앴다. 간접으로 가져온 정의는 저장된 입력을 따라가므로 계속 검사한다. 설계는 [증분 네이티브 선택](../../design/tooling/incremental-native-selection.md#algorithms)에 적었다.

- **순환 가져오기:** 서로를 가져오는 파일들 사이의 가져오기에는 의존성을 넣지 않는다. 어느 파일에서 시작해도 형태가 같고 Salsa 질의가 순환하지 않는다. CLI는 이런 프로그램을 거부한다.
- **매니페스트 탐색:** 되쓰기만 없앤 상태의 hover는 9.2–9.8 ms였다. 요청마다 파일별로 되풀이하던 매니페스트 탐색을 디렉터리마다 한 번으로 줄여 2.3–2.4 ms가 됐다.
- **`didChange`:** 모든 의존성이 채워져 증분 네이티브 선택을 쓸 수 있으므로 `8b13f0d`의 약 51 ms보다도 빨라졌다.
- **MCP:** `deps_for`가 저장된 입력을 다시 쓰므로 같은 반복이 없다. 편집 한 번에 입력 하나만 바뀌는지 검사하는 테스트를 추가했다. 확인하다가 서로를 가져오는 파일에서 MCP가 패닉을 일으키는 기존 결함을 찾아 [별도 hotfix](../2026-12-27-mcp-cyclic-import-panic.md)로 등록했다.

관련 회귀도 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md)

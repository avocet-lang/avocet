# Hotfix: 오프라인 해석이 Git 의존성의 잠금 체크섬을 지움

상태: `completed` | 담당: `미정` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

Git 의존성이 있는 패키지에서 다음 두 가지가 일어난다.

- `--frozen`(`--locked --offline`)은 방금 `pkg lock`으로 만든 lockfile도 `LOCK_OUT_OF_DATE`로 거부한다.
- `--offline`은 성공하면서 `Avocet.lock`의 Git 체크섬을 빈 문자열로 덮어쓴다. 그 뒤에는 반대로 `--frozen`이 통과하고 `--locked`가 실패한다.

경로 의존성은 lockfile에 체크섬을 기록하지 않으므로 영향이 없다.

### 기대 동작

- 매니페스트와 잠긴 소스가 그대로면 `--frozen`이 성공한다.
- `--offline`은 바뀌지 않은 Git 의존성의 체크섬을 유지한다.
- 온라인과 오프라인 명령을 어떤 순서로 실행해도 `Avocet.lock`의 내용이 같다.

### 재현

Git 의존성 `dep` 하나를 `branch = "main"`으로 선언한 패키지 `app`에서 순서대로 실행한다. Windows x86-64의 `avocet` 0.1.7 개발 빌드에서 관찰했다.

| 순서 | 명령 | 종료 코드 | 실행 뒤 `dep`의 체크섬 |
| --- | --- | ---: | --- |
| 1 | `avocet pkg lock` | 0 | `sha256:9509…` |
| 2 | `avocet check --locked` | 0 | `sha256:9509…` |
| 3 | `avocet check --frozen` | 2, `LOCK_OUT_OF_DATE` | `sha256:9509…` |
| 4 | `avocet check --offline` | 0 | 빈 문자열 |
| 5 | `avocet check --frozen` | 0 | 빈 문자열 |
| 6 | `avocet check --locked` | 2, `LOCK_OUT_OF_DATE` | 빈 문자열 |
| 7 | `avocet pkg lock --check` | 0 | 빈 문자열 |
| 8 | `avocet pkg lock --check --verify-sources` | 1 | 빈 문자열 |
| 9 | `avocet check` | 0 | `sha256:9509…` |

## 영향과 원인

- 영향받는 사용자·기능·타깃: Git 의존성이 있는 패키지를 `--offline`이나 `--frozen`으로 해석하는 모든 명령. 타깃과는 관계없다. 체크섬이 지워진 lockfile을 커밋하면 다른 환경의 `--locked`가 실패한다. 온라인 명령을 `--locked` 없이 실행하면 체크섬이 돌아온다.
- 원인 판단: 오프라인 해석은 체크섬을 계산하지 않고 빈 문자열로 두는데, lockfile을 비교하고 쓰는 코드는 이 값을 실제 체크섬으로 다룬다.
- 근거: [`avocet-pkg`의 `lib.rs`](../../../crates/avocet-pkg/src/lib.rs)에서 `load_recursive`는 `Resolve::OfflineStrict`의 체크섬을 비우고, `to_lockfile`은 Git 패키지의 체크섬을 그대로 옮기며, `resolve_workspace_with_policy`는 그 결과를 기존 lockfile과 비교하거나 기록한다. `pkg lock --check`는 [CLI](../../../crates/avocet-cli/src/main.rs)가 비교 전에 기존 체크섬을 채워 넣어 실패하지 않는다.
- 명세상 제한인지 구현 결함인지: 구현 결함. [CLI 레퍼런스](../../reference/cli.md#공통-옵션)는 `--locked`가 해석 결과가 달라질 때만 실패한다고 정한다. 결함이 처음 들어온 커밋은 확인하지 않았다.

## 범위

### 포함

- `--offline`과 `--frozen`이 Git 의존성의 체크섬을 비교하고 기록하는 방식
- 체크섬이 이미 지워진 lockfile을 오프라인에서 만났을 때의 동작

### 제외

- LSP와 MCP가 쓰는 `resolve_workspace_offline`. lockfile을 쓰지 않으며, 해시하지 않는 현재 동작을 유지한다.
- `pkg lock --check`와 `--verify-sources`의 의미
- 작업 공간 빌드 캐시. [오프라인 빌드 캐시 수정](2026-12-27-offline-build-cache-stale-source.md)에서 해결했다.

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [패키지 관리자](../../design/tooling/package-manager.md), [CLI 레퍼런스](../../reference/cli.md#공통-옵션), [`avocet pkg` 가이드](../../guides/avocet-pkg.md)
- 기존 회귀 테스트·사례: [`packages_workspace_e2e.rs`](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs)의 `resolution_policy_flags_apply_to_every_package_graph_command*`는 의존성이 없는 패키지만 검사한다. `pkg_update_branch_advances_lock_and_keeps_old_snapshot`은 Git 의존성에서 `--frozen`과 `--locked --offline`의 결과가 같은지만 보고 성공 여부는 확인하지 않는다.

## 수정 계획

1. [x] 두 방식 중 하나를 정한다. (가) 출처와 SHA가 같으면 기존 lockfile의 체크섬을 이어 쓴다. (나) 오프라인에서도 로컬 Git 저장소로 체크섬을 계산한다. (가)는 비용이 없지만 snapshot 변조를 찾지 못하고, (나)는 변조를 찾지만 명령마다 Git을 실행하고 저장소가 cache에 있어야 한다.
2. [x] 체크섬이 비어 있는 기존 lockfile의 오프라인 동작을 정한다.
3. [x] `avocet-pkg`의 정책 해석을 고치고, 재현 표의 순서를 회귀 테스트로 추가한다.
4. [x] 오프라인 체크섬의 규칙을 패키지 관리자 설계에 적고, 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 재현 표의 1~8 | 모두 종료 코드 0이고 `Avocet.lock`의 바이트가 그대로임 | 통과. `offline_and_frozen_preserve_git_lock_checksum_across_commands` |
| 선언 변경 | 매니페스트를 바꾼 뒤 `--frozen` | `LOCK_OUT_OF_DATE`로 실패하고 lockfile을 쓰지 않음 | 통과. 같은 테스트와 `avocet-pkg` 단위 테스트 |
| 관련 회귀 | `cargo test -p avocet-pkg`, `cargo test -p avocet-cli --test packages_workspace_e2e --test packages_docs_registry_and_build_cache_e2e` | 모두 통과 | 통과(nextest 69건). Windows x86-64 |
| 포맷 검사 | `cargo fmt --check` | 통과 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 통과 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: `--locked`의 불일치 판정, lock v1에서 v2로의 이행, 빌드 캐시 지문. 해석 결과의 체크섬이 채워지면 캐시가 snapshot을 직접 해시하지 않으므로, (가)를 고르면 오프라인에서 고친 snapshot을 캐시가 놓칠 수 있다. `offline_builds_reuse_the_cache_until_a_package_source_changes`가 이를 검사한다.
- 실패 시 복구 또는 변경 되돌리기: 정책 해석의 변경을 되돌린다. 지워진 체크섬은 온라인에서 `avocet pkg lock`을 실행하면 복구된다.
- 배포 순서나 호환성 제약(해당 시): lockfile 형식은 바꾸지 않는다. [0.1.8-w10](../../roadmap/schedule-0.1.8.md)에 배정했으며 0.1.8 릴리스 검증보다 먼저 끝낸다.

## 결과

(가) 방식을 채택해 [`avocet-pkg`](../../../crates/avocet-pkg/src/lib.rs)의 `--offline`·`--frozen` 정책 해석을 수정하고 규칙을 [패키지 관리자 설계](../../design/tooling/package-manager.md#오프라인-잠금-체크섬)와 [작업 공간 빌드 캐시 설계](../../design/tooling/workspace-build-cache.md#algorithms)에 반영했다.

- `ResolvedPackage`에 `locked_checksum: Option<String>`을 분리해, 오프라인에서 이어 쓴 Git 체크섬을 `to_lockfile()` 보존용으로만 쓰고 검증된 내용 체크섬(`ResolvedPackage.checksum`)은 계속 비워 둔다. 이로써 작업 공간 빌드 캐시는 오프라인에서 디스크의 패키지·snapshot 파일을 직접 해시한다.
- lock v2에서 `source`, `rev`, `version`, `declaration_fingerprint`가 일치하고 유효한 `sha256:`(소문자 16진수 64자) 체크섬이 있을 때만 이어 쓴다. 체크섬이 비어 있거나 형식이 잘못된 lockfile, lock v1의 Git 의존성, 매니페스트 지문 불일치는 빈 값이나 v1 체크섬을 조용히 쓰지 않고 `LOCK_OUT_OF_DATE`로 실패하며 lockfile을 수정하지 않는다.
- `--frozen`(`Resolve::Frozen`)은 lockfile 누락이나 매니페스트의 Git 출처 변경에서도 `LOCK_OUT_OF_DATE`로 실패하고 lockfile을 쓰지 않는다. LSP/MCP용 `resolve_workspace_offline`과 `pkg lock --check`·`--verify-sources`의 의미는 유지했다.
- 단위 테스트(`offline_git_lock_checksum_*`)와 CLI E2E 회귀 테스트(`offline_and_frozen_preserve_git_lock_checksum_across_commands`, `offline_and_frozen_preserve_git_lock_checksum_in_workspace`), 빌드 캐시 테스트(`offline_builds_reuse_the_cache_until_a_package_source_changes`)의 초기 `pkg lock` 바이트 비교를 추가·보강했다.
- `cargo fmt --check`, `cargo clippy --offline -p avocet-pkg -p avocet-cli --all-targets -- -D warnings`, `python tools/check-docs.py`도 통과했다. Linux와 macOS, 전체 작업 공간 테스트는 실행하지 않았다.

남은 제한: `--offline`과 `--frozen`은 기존 lock v2의 Git 체크섬을 이어 쓰므로 snapshot 파일의 변조를 Git 객체와 대조하지 않는다(무결성 검증은 온라인 해석이나 `avocet pkg lock --check --verify-sources`를 사용한다).

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)

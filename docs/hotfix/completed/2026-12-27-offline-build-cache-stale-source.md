# Hotfix: 오프라인 빌드가 소스를 고친 뒤에도 이전 바이너리를 재사용함

상태: `completed` | 작성일: `2026-12-27` | 완료일: `2026-12-27`

## 문제

작업 공간에서 `avocet build --offline`이나 `avocet run --offline`을 실행하면 `.avo` 소스를 고친 뒤에도 `Reused cached [debug] build`를 출력하고 이전 바이너리를 썼다. `-o`로 새 경로에 빌드하면 수정이 반영됐다.

## 원인

오프라인 해석은 네트워크 접근과 해시 없이 끝나도록 패키지의 체크섬을 비워 둔다. 작업 공간 빌드 캐시는 이 체크섬만으로 소스 내용을 구분했으므로, 오프라인에서는 소스가 바뀌어도 입력 지문이 같았다.

## 수정

[`main.rs`](../../../crates/avocet-cli/src/main.rs)의 `workspace_build_cache`는 체크섬이 비어 있으면 디스크의 패키지 파일로 직접 계산한다. 계산하지 못하면 캐시를 쓰지 않고 빌드한다. 해석기와 lockfile 동작은 바꾸지 않았다. 지문의 규칙은 [작업 공간 빌드 캐시 설계](../../design/tooling/workspace-build-cache.md#algorithms)에 있다.

## 결과

| 확인 항목 | 근거 | 결과 |
| --- | --- | --- |
| 진입 패키지, 경로 의존 패키지, Git snapshot의 수정과 무변경 재사용, lockfile 유지 | [`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs)의 `offline_builds_reuse_the_cache_until_a_package_source_changes` | 수정 전 실패, 수정 후 통과 |
| 관련 회귀 | `packages_docs_registry_and_build_cache_e2e` 6, `packages_workspace_e2e` 22, `packages_object_cache_e2e` 12, `packages_library_build_e2e` 4, `cli_attributes_e2e` 20, `ffi_native_dependencies_e2e` 4 | 통과 |
| 실제 저장소 | `defect` 저장소의 사본에서 `src/report.avo`를 고친 뒤 `build --offline` | 다시 빌드하고 다음 실행은 재사용 |

Windows x86-64와 Linux x86-64(WSL)에서 확인했다. Linux에서는 snapshot의 폴더도 읽기 전용이라 테스트가 파일을 바꾸지 못했으므로, 테스트가 먼저 쓰기 권한을 주게 고쳤다. macOS와 전체 테스트는 실행하지 않았다.

## 남은 문제

같은 빈 체크섬이 Git 의존성의 lockfile 비교와 기록에도 쓰인다. [오프라인 해석이 Git 의존성의 잠금 체크섬을 지움](../2026-12-27-offline-git-lock-checksum.md)에서 다룬다.

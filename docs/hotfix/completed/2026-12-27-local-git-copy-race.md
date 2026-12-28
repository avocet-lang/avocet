# Hotfix: 로컬 Git 저장소를 복사하는 동안 파일이 바뀌면 의존성 해석이 실패함

상태: `completed` | 담당: `미정` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

로컬 경로의 Git 저장소를 의존성으로 쓰면, 해석할 때 원본의 `.git` 디렉터리를 파일 단위로 복사한다. 그 사이 다른 Git 프로세스가 파일을 지우면 해석이 실패한다. `git commit`은 `git maintenance run --auto --detach`를 백그라운드로 실행하므로, 커밋 직후의 해석에서도 일어날 수 있다.

원격 CI [52115126009](https://github.com/avocet-lang/avocet/actions/runs/52115126009)의 macOS 3/3 작업에서 `avocet-lsp`의 `lsp_refreshes_git_snapshot_on_the_next_request_after_lock_update`가 이 오류로 실패했다.

```text
failed to copy '…/shared-repo/.git/objects/maintenance.lock' to '…/repositories/shared/.git/objects/maintenance.lock': No such file or directory (os error 2)
```

### 기대 동작

원본 저장소에서 다른 Git 프로세스가 실행 중이어도 해석이 성공하고, 요청한 커밋의 내용을 얻는다.

### 재현

1. 로컬 Git 저장소 `dep`를 `branch = "main"`으로 선언한 패키지 `app`을 만든다.
2. 다른 스레드에서 `dep/.git/objects/maintenance.lock`의 생성과 삭제를 반복한다.
3. `app`에서 `avocet pkg lock`을 반복한다.

Windows x86-64의 개발 빌드에서 40회 중 1회가 위와 같은 오류(os error 2)로 실패했다. 2단계 없이 실행한 15회는 모두 성공했다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 로컬 경로의 Git 의존성을 온라인으로 해석하거나 갱신하는 모든 명령. 플랫폼과 관계없다. `https`와 `ssh` 의존성은 `git clone`을 쓰므로 영향이 없다.
- 원인 판단: [`avocet-pkg`의 `lib.rs`](../../../crates/avocet-pkg/src/lib.rs)에서 `clone_local_git_repo`가 부르는 `copy_dir_recursive`는 디렉터리 목록을 읽은 뒤 파일을 하나씩 복사한다. 그 사이 사라진 파일을 오류로 처리한다.
- 가설: 잠금 파일을 무시해도 충분하지 않다. 복사 중에 Git이 객체를 다시 묶으면 일부 객체가 빠진 사본이 생길 수 있다. 재현하지는 않았다.
- 명세상 제한인지 구현 결함인지: 구현 결함.

## 범위

### 포함

- 로컬 Git 저장소를 `.avocet/deps/repositories`로 가져오는 방식

### 제외

- `https`와 `ssh` 의존성, snapshot 생성과 체크섬
- [오프라인 해석의 체크섬 문제](../2026-12-27-offline-git-lock-checksum.md)
- 테스트에서만 `git maintenance`를 끄는 우회. 사용자의 실패가 남는다.

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [패키지 관리자](../../design/tooling/package-manager.md). 로컬 저장소를 가져오는 방법이 적혀 있지 않으므로 이 작업에서 추가한다.
- 기존 회귀 테스트·사례: `avocet-pkg` 단위 테스트의 `lock_v1_*`, [`packages_workspace_e2e.rs`](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs), [`lsp_package_dependency_tests.rs`](../../../crates/avocet-lsp/tests/lsp_package_dependency_tests.rs)

## 수정 계획

1. [x] 가져오는 방식을 정한다.

   | 방식 | 장점 | 확인할 점 |
   | --- | --- | --- |
   | (가) Git으로 가져온다(`git clone` 또는 `git fetch`) | Git이 객체의 일관성을 지킨다. 원격 의존성과 방식이 같다. | 어느 ref에서도 닿지 않는 커밋은 가져오지 않는다. Windows에서는 `sh.exe`를 실행한다. |
   | (나) 복사를 유지하고 사라진 파일을 건너뛴다 | 변경이 작다. | 불완전한 사본을 막지 못한다. |

   (가)를 권장한다. 현재 코드에는 MSYS 셸을 실행하지 않으려고 직접 복사한다는 주석이 있으므로, 그 이유가 아직 유효한지 먼저 확인한다.
2. [x] (가)를 고르면 브랜치가 강제로 옮겨진 뒤에도 잠긴 SHA를 찾는지 확인한다. 지금은 해석할 때마다 캐시를 지우고 원본 전체를 복사하므로, ref가 가리키지 않는 커밋도 원본에 남아 있으면 찾는다.
3. [x] `clone_local_git_repo`를 고치고, 쓰지 않게 된 복사 코드를 지운다.
4. [x] 회귀 테스트를 추가한다. 파일이 바뀌는 시점에 기대면 실패가 간헐적이므로, 원본의 잠금 파일이 캐시로 복사되지 않는지 검사한다.
5. [x] 패키지 관리자 설계와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 재현 절차를 200회 이상 | 실패 0회 | Windows에서 200회 중 0회. 캐시 재사용을 추가하기 전의 구현으로 실행했다. `git fetch` 부분은 그 뒤로 바뀌지 않았다 |
| 참조 종류 | 브랜치, 태그, 커밋, 참조 없음, 강제로 옮긴 브랜치의 잠긴 SHA | 수정 전과 같은 커밋을 얻음 | `local_git_dependency_resolves_every_reference_through_git` 통과 |
| 관련 회귀 | `cargo test -p avocet-pkg`, `cargo test -p avocet-cli --test packages_workspace_e2e`, `cargo test -p avocet-lsp --test lsp_package_dependency_tests` | 모두 통과 | Linux와 Windows에서 통과 |
| 원격 CI | Linux, macOS, Windows의 전체 테스트 | 통과 | 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 통과 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 잠긴 SHA의 복구, lock v1의 이행, `pkg update`, Windows의 해석 시간, 소유자가 다른 저장소(`safe.directory`).
- 실패 시 복구 또는 변경 되돌리기: `clone_local_git_repo`의 변경을 되돌린다. `.avocet/deps/repositories`는 다시 만들 수 있는 캐시다.

## 결과

(가)를 골라 [`avocet-pkg`](../../../crates/avocet-pkg/src/lib.rs)의 `clone_local_git_repo`를 `fetch_local_git_repo`로 바꾸고 `copy_dir_recursive`를 지웠다. 규칙은 [패키지 관리자 설계](../../design/tooling/package-manager.md#의존성-원본)에 있다.

- 잠긴 전체 SHA가 캐시에 있으면 원본을 읽지 않는다. 첫 구현은 매번 `git fetch`를 실행해 Linux에서 `warm_cached_git_resolution_does_not_start_network_git_commands`가 실패했다.
- `pkg update`는 원본을 한 번만 읽는다. 첫 구현은 두 번 읽어 Linux에서 `selected_update_preserves_unselected_sha_and_reuses_shared_git_ref_candidate`가 실패했다.
- 위 두 테스트는 Unix에서만 컴파일되므로 Windows 실행으로는 찾을 수 없었다.
- MSYS 셸을 피하려던 이유는 기록에서 찾지 못했다. Windows에서 관련 테스트는 모두 통과한다. 57 MB 저장소 하나를 가져오는 시간은 복사 6.4초, `git fetch` 7.4초였다(각 1회).

남은 제한: 소유자가 현재 사용자와 다른 로컬 저장소는 Git이 거부한다.

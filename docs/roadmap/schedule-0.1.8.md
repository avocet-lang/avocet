# 0.1.8 주간 일정 — 빌드·배포 도구와 패키지 의존성

## Objective

Windows 네이티브 빌드와 배포 도구를 개선하고, [RFC-0024](../rfcs/0024-package-resolution-and-update.md)의 패키지 의존성 해석·업데이트 계약을 구현하고 검증한다. patch 범위와 완료 조건은 [0.1 마일스톤](milestone-0.1.md#018--빌드와-배포-도구)에 둔다. 패키지 관리자의 현행 설계는 [패키지 관리자 설계](../design/tooling/package-manager.md)를 따른다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0024](../rfcs/0024-package-resolution-and-update.md) · [패키지 관리자 설계](../design/tooling/package-manager.md)
- [매니페스트 표준](../spec/package-manifest.ko.md) · [CLI 참조](../reference/cli.md) · [패키지 사용 안내](../guides/avocet-pkg.md)
- [릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

### 0.1.8-w1 — 현재 계약과 v1 복구 진단

- [x] resolver 호출 경로, lock 처리, 기존 `pkg add/remove/tree`와 LSP/MCP 분석 경로를 코드 및 기존 회귀 테스트에서 확인했다.
- [x] lock v1 fixture에서 기존 SHA가 복구되면 branch, tag, rev 선택을 유지해 lock v2로 이행한다. SHA가 없거나 복구되지 않으면 `LOCK_V1_RECOVERY_REQUIRED`를 내고, 가변 ref는 명시적 `pkg update`, 고정 tag/rev는 정확한 commit 복구 또는 manifest 변경을 안내한다. 다른 SHA는 수용하지 않는다.
  - 검증: `cargo test -p avocet-pkg`; v1 lock 회귀 테스트

### 0.1.8-w2 — 영속 journal과 강제 종료 복구

- [x] workspace lock, lock 원자 교체, recovery journal, pre/post lock-commit 프로세스 중단 복구 기반을 구현하고 Linux 단위·하위 프로세스 회귀를 통과했다.
- [x] journal 준비·활성화, manifest/lock의 임시 파일 생성·쓰기·sync·rename 전후, lock commit 및 finalize 실패와 복구 경로의 실패를 주입해 검증했다. pre-commit은 기존 pair 복원, atomic lock rename 뒤에는 새 pair 유지, 복구 실패는 journal 보존과 재시도로 확인했다.
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-cli --test pkg_workspace_e2e`

### 0.1.8-w3 — 프로세스 간 snapshot 수명과 격리

- [x] 프로세스 간 workspace lock과 자동 snapshot GC 미사용을 구현했다. 별도 update 프로세스가 lock을 갱신한 뒤에도 이전 commit snapshot이 남는 CLI 회귀를 통과했다.
- [x] 빌드·분석과 update를 실제로 겹쳐 실행해 기존 immutable snapshot의 사용 중 수명과 lock 범위를 검증했다. 빌드는 확보한 workspace snapshot을 캐시 확인과 컴파일에 재사용하고, update는 그래프·snapshot 게시 구간에서 lock을 얻은 뒤 기존 snapshot을 보존한다.
  - 검증: 동시 프로세스 CLI 회귀 테스트에서 update가 컴파일 중 완료되고, 빌드 결과가 old API를 사용하며 lock은 new SHA를 가리키고 old snapshot은 남는 것을 확인했다.

### 0.1.8-w4 — Git 보안 회귀

- [x] Git 설정·환경 주입 차단, 지원하지 않는 transport 및 인증 정보 입력 거부, stderr 비노출, filter/hook 차단, submodule/LFS/symlink 거부를 Linux 단위·CLI 회귀로 검증했다.
- [ ] 모든 보안 정책 경계와 경로 탈출을 플랫폼별로 검증하고 SSH host key·HTTPS certificate 검증을 포함한 전체 회귀를 완료한다.
  - [x] Git tree 상대 경로에서 `..`, 절대 경로, 역슬래시 기반 escape를 거부하는 Linux 단위 테스트를 추가했다.
  - [x] Windows에서 drive/UNC/device prefix와 대체 데이터 스트림 경로 거부, Git tree의 대체 스트림 및 symlink 거부, 대소문자를 섞은 `GIT_*` 설정 주입 차단을 검증했다.
  - [ ] 실제 SSH host-key 검증과 Windows 기본 Schannel의 HTTPS certificate 검증은 미완료다. 이 호스트에는 SSH 서버가 없고 Schannel은 인증서 검증 전 `SEC_E_NO_CREDENTIALS`로 실패했다.
  - [x] Windows의 로컬 TLS endpoint에서 시험용 Git 래퍼로 OpenSSL backend를 선택해 자체 서명 인증서 거부와 `GIT_SSL_NO_VERIFY` 주입 차단을 확인했다. 신뢰한 별도 테스트 클라이언트의 접속으로 endpoint를 확인했다. 기본 Schannel과 신뢰된 Git 연결은 검증하지 않았다.
  - 검증: 임시 로컬 Git fixture 기반 보안 테스트; Git stderr credential redaction 테스트; 로컬 TLS endpoint 수동 검증

### 0.1.8-w5 — Windows lock과 파일 교체

- [ ] Windows 프로세스 간 workspace lock과 원자 파일 교체를 빌드·실행 검증한다. 교체 실패와 프로세스 중단에서 최종 경로에 완전한 old 또는 new 파일이 남고 복구 진단이 정확한지 확인한다.
  - [x] Windows MSVC에서 프로세스 간 lock, 실제 파일 공유 충돌에 대한 제한 재시도와 기존 파일 보존, commit 전후 프로세스 중단 및 복구 진단을 확인했다.
  - [ ] Windows CI 전체 실행과 `cargo test -p avocet-pkg` 전체 결과는 아직 확인하지 않았다. 로컬 전체 테스트는 저장소 매니페스트 순회가 오래 걸려 중단했으며 나머지 테스트를 별도로 실행했다.
  - 검증: Windows에서 `cargo test -p avocet-pkg -- --skip every_manifest_in_the_repository_parses` 및 `cargo test -p avocet-cli --test pkg_workspace_e2e`; Windows CI 전체 실행은 후속 확인

### 0.1.8-w6 — 잠금 모드와 일반 CLI 계약

- [x] `--locked`, `--offline`, `--frozen`을 구현하고 lock 누락·오래됨, offline cache miss 및 `--frozen`과 `--locked --offline` 동등 동작의 CLI E2E를 통과했다.
- [x] `--locked`, `--offline`, `--frozen`을 `check`, `build`, `run`, `test`, `doc`, `pkg tree`, `pkg lock`에서 검증했다. 손상 lock, lock 불일치, 소스 cache miss/무결성, 미완료 트랜잭션 및 의존성 충돌 진단을 확인했고 정상 warm-cache build에서 `clone`, `fetch`, `ls-remote`가 실행되지 않음을 확인했다.
- [ ] Git 의존성이 있으면 `--frozen`이 유효한 lockfile을 거부하고 `--offline`이 체크섬을 지운다. 위 검증은 이 경우의 성공 여부를 확인하지 않았다. w10에서 고친다.
  - 검증: CLI 단위·E2E 테스트; `cargo test -p avocet-cli --test pkg_workspace_e2e`

### 0.1.8-w7 — 최소 변경 업데이트와 결과 보고

- [x] 선택 update에서 동일 저장소/ref 후보 SHA 재사용, dry-run lock/snapshot 불변, 변경 패키지의 이전·새 SHA 출력과 변경 없음 보고를 구현하고 로컬 Git E2E로 확인했다.
- [x] 전체·공유 전이 update의 최소 변경, 충돌 오류와 동일 저장소/ref 다중 경로 후보 일치를 직접 검증했다.
  - [x] 선택 update 중 같은 저장소/ref를 공유하는 두 전이 경로를 검증했다. 첫 경로 해석 뒤 원격 branch를 이동시켜도 두 번째 경로가 같은 후보 SHA를 재사용했고 선택되지 않은 패키지의 SHA는 유지됐다.
  - [x] 같은 fixture에서 전체 update가 도달 가능한 shared/other 가변 Git ref를 모두 현재 SHA로 갱신하는 것도 확인했다.
  - [x] 공유 패키지의 두 참조 branch가 다른 SHA로 이동하면 `conflicting package` 오류를 내고 기존 lock을 보존하는 것을 확인했다.
  - 검증: 로컬 Git 다중 의존성 fixture; update dry-run 전후 lock/snapshot byte 비교

### 0.1.8-w8 — LSP/MCP 제한 분석

- [x] LSP/MCP에서 lock 누락·오래됨·필요 snapshot cache miss 상태의 Git 의존성은 고르지 않고 import 진단으로 제한 분석한다. lock·매니페스트를 바꾸지 않으며, lock 갱신은 다음 요청 경계에서 새 immutable snapshot으로 반영한다.
- [ ] LSP/MCP가 lock 누락, lock 오래됨, snapshot cache miss를 일반 import 오류와 구분해 원인과 해결 명령을 진단한다(PKG-4). 원인이 해소되면 다음 분석에서 진단이 사라지는 것도 확인한다.
  - 검증: 각 백엔드의 Git package fixture에서 세 제한 상태, lock/source 불변, 업데이트 후 다음 분석 요청의 old/new snapshot 선택을 확인했다.
  - 검증: `cargo test -p avocet-lsp`; `cargo test -p avocet-mcp`

### 0.1.8-w9 — add/remove 복구와 통합 실패 행렬

- [x] add의 의존성 해석 실패 시 manifest와 lock 복구, journal의 lock 교체 전·후 프로세스 중단 복구를 회귀 검증했다.
- [x] remove 실패, 두 파일 교체 사이 장애, 복구 실패 및 journal 손상 진단을 검증하고 `LOCK_OUT_OF_DATE`와 `TRANSACTION_INCOMPLETE`를 구분했다.
  - [x] remove 실패에서 기존 manifest/lock 복원과 journal 제거를 CLI E2E로 확인했다.
  - [x] lock commit 전·후 프로세스 중단, 복구 실패 후 journal 유지 및 재시도 복구를 패키지 단위 회귀로 확인했다.
  - [x] journal 손상/복구 실패 진단은 `TRANSACTION_INCOMPLETE`, 정상 manifest 변경과 stale lock은 `LOCK_OUT_OF_DATE`로 구분했다.
  - 검증: CLI 정상·경계·실패 E2E; `git diff --check`

### 0.1.8-w10 — 오프라인 잠금 체크섬 수정 (PKG-1)

- [x] Git 의존성이 있는 패키지에서 `--frozen`이 유효한 lockfile을 받아들이고 `--offline`이 체크섬을 지우지 않게 고친다. [hotfix 계획](../hotfix/completed/2026-12-27-offline-git-lock-checksum.md)의 완료 조건을 통과한다.
  - 선행 조건: 없음. w11~w13과 독립적이지만 w14의 릴리스 검증보다 먼저 끝낸다.
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-cli --test packages_workspace_e2e --test packages_docs_registry_and_build_cache_e2e`

### 0.1.8-w11 — Rust 없는 Windows 네이티브 빌드 (TOOL-5)

- [ ] Windows 배포 패키지가 `rustc`를 실행하지 않고 런타임을 링크한다. Rust가 없는 환경과 다른 버전의 `rustc`가 있는 환경에서 Debug와 Release 빌드를 확인한다.
- [ ] MSVC 링커와 Windows SDK 라이브러리의 탐색을 별도 모듈로 만들고 기존 `lib.exe` 탐색을 합친다. [0.1.10-w2](schedule-0.1.10.md#0110-w2--도구-체인-탐색-pkg-7)가 이 모듈에 `cl.exe`와 헤더 탐색을 더한다.
- [ ] [설치 안내](../guides/installation.md)와 [기술 부채](technical-debt.md)의 `rustc` 조건을 결과에 맞게 고친다.
  - 선행 조건: 없음
  - 검증: `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-cli --test packages_library_build_e2e`; Rust를 `PATH`에서 뺀 Windows에서 배포 패키지로 빌드·실행

### 0.1.8-w12 — 실행 파일 크기와 링크 시간 (TOOL-1, TOOL-2)

- [ ] 개발 트리의 링커가 런타임을 수정 시각이 아니라 빌드 프로필로 고르게 한다. 측정값이 달라지므로 아래 두 항목보다 먼저 고친다. Debug와 Release 런타임의 수정 순서를 바꿔도 선택이 같은지 회귀 테스트로 확인하고, [기술 부채](technical-debt.md)를 갱신한다.
- [ ] 사용하지 않는 런타임을 링크에서 제외해 `println`만 쓰는 실행 파일을 1 MB 이하로 만든다.
- [ ] 작은 파일의 Debug 링크 시간을 150 ms 이하로 줄인다.
- [ ] 측정 환경과 결과를 보고서에 남긴다.
  - 선행 조건: w11. 링크 방식이 바뀌면 크기와 시간을 다시 재야 한다.
  - 검증: `cargo test -p avocet-codegen-cranelift`; 실행 파일 크기와 링크 시간의 측정 보고서; 네이티브 빌드 회귀

### 0.1.8-w13 — 일반 CI의 배포 패키지 스모크 (TOOL-3)

- [ ] 릴리스 workflow에서만 실행하던 배포 패키지 스모크를 일반 CI에서 실행한다.
- [ ] Windows 스모크는 Rust를 찾을 수 없는 환경에서 네이티브 빌드까지 확인한다.
  - 선행 조건: w11, w12. 최종 링크 방식과 패키지 구성을 검사한다.
  - 검증: 일반 CI 실행 결과

### 0.1.8-w14 — 릴리스 검증

- [x] 인라인 클로저의 `return`(LANG-9)을 구현하고 리스트 연산의 평가 계약 회귀(LANG-8)를 추가해 통과한다. 근거: [RFC-0017의 검증](../rfcs/0017-functional-iteration-and-early-termination.md#verification)
- [ ] w4, w5, w8의 남은 항목을 포함해 앞 주차의 완료 근거를 확인하고 공통 릴리스 기준을 통과한다.
- [x] 현재 Linux 환경에서 `avocet-pkg`, CLI package E2E, LSP, MCP 테스트와 CLI check를 실행했다. Windows와 TOOL-1~3·TOOL-5 검증은 완료하지 않았다.
  - 선행 조건: w1~w13
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-cli -- --test-threads=1`; `cargo test -p avocet-lsp`; `cargo test -p avocet-mcp`; `cargo check -p avocet-cli`; `python tools/check-docs.py`

## Acceptance Criteria

- [ ] PKG-1~5, TOOL-1~3·TOOL-5와 LANG-8·LANG-9가 [마일스톤](milestone-0.1.md#작업-정의-및-완료-조건)의 명령·측정 근거와 연결된다.
- [ ] journal 강제 종료 복구, 프로세스 간 snapshot 수명, Git 보안, Windows lock 및 원자 교체의 정상·경계·실패 회귀가 통과한다.
- [ ] `--locked`, `--offline`, `--frozen`, 선택 update, LSP/MCP 제한 분석, Lock v1 복구 진단의 계약이 구현·사용 안내·참조 문서에서 일치한다.
- [ ] 변경한 설계·명세·CLI 문서를 구현과 대조하고 `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 확인한다.
- [ ] 환경에서 실행할 수 없는 플랫폼 검증과 미완료 기준은 근거 및 후속 작업을 기록하고 완료로 표시하지 않는다.

## Status

진행 중이다. lock v2 resolver, lock v1 SHA 복구·명시적 복구 진단, journal/CLI 잠금 모드, 선택·전체 update, LSP/MCP offline 제한 분석이 회귀 검증됐다. Git의 플랫폼별 SSH/TLS 검증, Windows lock/원자 교체, 전용 LSP/MCP lock 원인 진단, Git 의존성의 오프라인 체크섬 수정, Windows 패키지와 TOOL-1~3·TOOL-5의 완료 근거가 남아 있다. 환경에서 실행할 수 없는 항목은 해당 주차에 사유를 기록한다. 2026-12-28에 w10을 의존성 순서에 따라 w10~w14로 나눴다.

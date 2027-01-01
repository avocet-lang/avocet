# 0.1.8 주간 일정 — 빌드·배포 도구와 패키지 의존성

## Objective

Windows 네이티브 빌드와 배포 도구를 개선하고, [RFC-0024](../rfcs/0024-package-resolution-and-update.md)의 패키지 의존성 해석·업데이트 계약을 구현하고 검증한다. [RFC-0032](../rfcs/0032-tag-based-git-dependencies.md)의 태그 기반 Git 의존성과 [RFC-0029](../rfcs/0029-native-build-support.md)의 C 소스 빌드 1단계와 C++ 지원을 함께 배포한다. patch 범위와 완료 조건은 [0.1 마일스톤](milestone-0.1.md#018--빌드와-배포-도구)에 둔다. 패키지 관리자의 현행 설계는 [패키지 관리자 설계](../design/tooling/package-manager.md)를, C 소스 빌드의 내부 구조는 [네이티브 빌드 설계](../design/tooling/native-build.md)를 따른다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0024](../rfcs/0024-package-resolution-and-update.md) · [패키지 관리자 설계](../design/tooling/package-manager.md)
- [RFC-0032](../rfcs/0032-tag-based-git-dependencies.md) · [ADR-0034](../adr/0034-tag-based-git-dependencies.md) · [RFC-0029](../rfcs/0029-native-build-support.md) · [ADR-0027](../adr/0027-declarative-native-builds.md) · [작업 공간 빌드 캐시](../design/tooling/workspace-build-cache.md) · [FFI 설계](../design/runtime/ffi.md)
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
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-cli --test packages_workspace_e2e`

### 0.1.8-w3 — 프로세스 간 snapshot 수명과 격리

- [x] 프로세스 간 workspace lock과 자동 snapshot GC 미사용을 구현했다. 별도 update 프로세스가 lock을 갱신한 뒤에도 이전 commit snapshot이 남는 CLI 회귀를 통과했다.
- [x] 빌드·분석과 update를 실제로 겹쳐 실행해 기존 immutable snapshot의 사용 중 수명과 lock 범위를 검증했다. 빌드는 확보한 workspace snapshot을 캐시 확인과 컴파일에 재사용하고, update는 그래프·snapshot 게시 구간에서 lock을 얻은 뒤 기존 snapshot을 보존한다.
  - 검증: 동시 프로세스 CLI 회귀 테스트에서 update가 컴파일 중 완료되고, 빌드 결과가 old API를 사용하며 lock은 new SHA를 가리키고 old snapshot은 남는 것을 확인했다.

### 0.1.8-w4 — Git 보안 회귀

- [x] Git 설정·환경 주입 차단, 지원하지 않는 transport 및 인증 정보 입력 거부, stderr 비노출, filter/hook 차단, submodule/LFS/symlink 거부를 Linux 단위·CLI 회귀로 검증했다.
- [ ] 모든 보안 정책 경계와 경로 탈출을 플랫폼별로 검증하고 SSH host key·HTTPS certificate 검증을 포함한 전체 회귀를 완료한다.
  - [x] Git tree 상대 경로에서 `..`, 절대 경로, 역슬래시 기반 escape를 거부하는 Linux 단위 테스트를 추가했다.
  - [x] Windows에서 drive/UNC/device prefix와 대체 데이터 스트림 경로 거부, Git tree의 대체 스트림 및 symlink 거부, 대소문자를 섞은 `GIT_*` 설정 주입 차단을 검증했다.
  - [x] 로컬 TLS 서버로 HTTPS 인증서 검증을 [`transport_tests.rs`](../../crates/avocet-pkg/src/git/transport_tests.rs)에서 자동으로 검사한다. 신뢰한 CA로는 접속되고, 신뢰하지 않은 CA와 다른 호스트 이름은 거부되며, `GIT_SSL_NO_VERIFY`로 우회할 수 없다. Windows의 기본 Schannel과 Linux에서 통과했다. Windows에서 GitHub 접속과 만료·자체 서명 인증서의 거부도 수동으로 확인했다. 이전의 `SEC_E_NO_CREDENTIALS`는 제한된 권한의 샌드박스에서만 났다.
  - [x] 실제 `sshd`로 SSH host key 검증을 검사한다. 모르는 키와 바뀐 키는 거부하고, 등록한 키로는 태그와 커밋을 받으며, `GIT_SSH_COMMAND`로 우회할 수 없다. Linux는 자동 테스트다. Windows는 Git for Windows의 OpenSSH 9.9 클라이언트로 WSL의 `sshd`에 접속해 수동으로 확인했다. macOS에서는 확인하지 않았다.
  - [x] 태그를 읽을 때 현재 폴더의 `.git/config`가 적용되어 인증서 검증을 끄거나 주소를 바꾸거나 `core.sshCommand`를 실행할 수 있던 결함을 찾아 고쳤다. 같은 테스트가 수정 전에 실패하고 수정 후에 통과한다. [설계](../design/tooling/package-manager.md#invariants)
  - [ ] 위 자동 테스트를 CI에서 통과한다. Linux 작업은 `AVOCET_TEST_REQUIRE_SSHD`로 건너뛰지 못하게 한다.
  - [x] Windows의 로컬 TLS endpoint에서 시험용 Git 래퍼로 OpenSSL backend를 선택해 자체 서명 인증서 거부와 `GIT_SSL_NO_VERIFY` 주입 차단을 확인했다. 신뢰한 별도 테스트 클라이언트의 접속으로 endpoint를 확인했다. 기본 Schannel과 신뢰된 Git 연결은 검증하지 않았다.
  - 검증: `cargo test -p avocet-pkg`. Git stderr의 credential redaction과 TLS·SSH 서버 테스트를 포함한다

### 0.1.8-w5 — Windows lock과 파일 교체

- [x] Windows 프로세스 간 workspace lock과 원자 파일 교체를 빌드·실행 검증한다. 교체 실패와 프로세스 중단에서 최종 경로에 완전한 old 또는 new 파일이 남고 복구 진단이 정확한지 확인한다.
  - [x] Windows MSVC에서 프로세스 간 lock, 실제 파일 공유 충돌에 대한 제한 재시도와 기존 파일 보존, commit 전후 프로세스 중단 및 복구 진단을 확인했다.
  - [x] `8c8a92e`의 [CI 실행](https://github.com/avocet-lang/avocet/actions/runs/52792533795)에서 Windows 전체 테스트가 통과했다. 로컬에서 중단했던 `every_manifest_in_the_repository_parses`를 포함해 `avocet-pkg`의 모든 테스트가 실행됐다.
  - 검증: Windows에서 `cargo test -p avocet-pkg -- --skip every_manifest_in_the_repository_parses` 및 `cargo test -p avocet-cli --test packages_workspace_e2e`; Windows CI 전체 실행

### 0.1.8-w6 — 잠금 모드와 일반 CLI 계약

- [x] `--locked`, `--offline`, `--frozen`을 구현하고 lock 누락·오래됨, offline cache miss 및 `--frozen`과 `--locked --offline` 동등 동작의 CLI E2E를 통과했다.
- [x] `--locked`, `--offline`, `--frozen`을 `check`, `build`, `run`, `test`, `doc`, `pkg tree`, `pkg lock`에서 검증했다. 손상 lock, lock 불일치, 소스 cache miss/무결성, 미완료 트랜잭션 및 의존성 충돌 진단을 확인했고 정상 warm-cache build에서 `clone`, `fetch`, `ls-remote`가 실행되지 않음을 확인했다.
- [x] Git 의존성이 있으면 `--frozen`이 유효한 lockfile을 거부하고 `--offline`이 체크섬을 지우던 결함을 [w10](#018-w10--오프라인-잠금-체크섬-수정-pkg-1)에서 고쳤다.
  - 검증: CLI 단위·E2E 테스트; `cargo test -p avocet-cli --test packages_workspace_e2e`

### 0.1.8-w7 — 최소 변경 업데이트와 결과 보고

- [x] 선택 update에서 동일 저장소/ref 후보 SHA 재사용, dry-run lock/snapshot 불변, 변경 패키지의 이전·새 SHA 출력과 변경 없음 보고를 구현하고 로컬 Git E2E로 확인했다.
- [x] 전체·공유 전이 update의 최소 변경, 충돌 오류와 동일 저장소/ref 다중 경로 후보 일치를 직접 검증했다.
  - [x] 선택 update 중 같은 저장소/ref를 공유하는 두 전이 경로를 검증했다. 첫 경로 해석 뒤 원격 branch를 이동시켜도 두 번째 경로가 같은 후보 SHA를 재사용했고 선택되지 않은 패키지의 SHA는 유지됐다.
  - [x] 같은 fixture에서 전체 update가 도달 가능한 shared/other 가변 Git ref를 모두 현재 SHA로 갱신하는 것도 확인했다.
  - [x] 공유 패키지의 두 참조 branch가 다른 SHA로 이동하면 `conflicting package` 오류를 내고 기존 lock을 보존하는 것을 확인했다.
  - 검증: 로컬 Git 다중 의존성 fixture; update dry-run 전후 lock/snapshot byte 비교

### 0.1.8-w8 — LSP/MCP 제한 분석

- [x] LSP/MCP에서 lock 누락·오래됨·필요 snapshot cache miss 상태의 Git 의존성은 고르지 않고 import 진단으로 제한 분석한다. lock·매니페스트를 바꾸지 않으며, lock 갱신은 다음 요청 경계에서 새 immutable snapshot으로 반영한다.
- [x] LSP/MCP가 lock 누락, lock 오래됨, snapshot cache miss를 일반 import 오류와 구분해 원인과 해결 명령을 진단한다(PKG-4). 원인이 해소되면 다음 분석에서 진단이 사라지는 것도 확인한다.
  - 결과: Windows에서 두 서버의 각 상태와 복구 후 재분석, lock·소스 불변을 확인했다. 캐시만 복구할 때도 같은 lock으로 진단이 사라진다. Linux와 macOS의 이번 변경은 아직 실행하지 않았다.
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
  - 선행 조건: 없음. w11~w23과 독립적이지만 w24의 릴리스 검증보다 먼저 끝낸다.
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-cli --test packages_workspace_e2e --test packages_docs_registry_and_build_cache_e2e`

### 0.1.8-w11 — Rust 없는 Windows 네이티브 빌드 (TOOL-5)

- [x] Windows 배포 패키지가 `rustc`를 실행하지 않고 런타임을 링크한다. Rust가 없는 환경과 다른 버전의 `rustc`가 있는 환경에서 Debug와 Release 빌드를 확인한다.
- [x] MSVC 링커와 Windows SDK 라이브러리의 탐색을 별도 모듈로 만들고 기존 `lib.exe` 탐색을 합친다. [w16](#018-w16--도구-체인-탐색-pkg-7)가 이 모듈에 `cl.exe`와 헤더 탐색을 더한다.
- [x] [설치 안내](../guides/installation.md)와 [기술 부채](technical-debt.md)의 `rustc` 조건을 결과에 맞게 고친다.
  - 결과: Windows 배포 ZIP을 풀어 Rust와 gcc가 없는 PATH와 실패하는 가짜 `rustc`에서 각각 Debug·LLVM Release의 출력·종료 코드·트랩을 확인했다. MSVC로 만든 `libsmoke.a`를 `-l smoke`로 링크했으며 가짜 `rustc`는 호출되지 않았다. Cranelift 테스트 57개와 CLI 패키지·FFI 회귀 42개가 통과했다. Cranelift의 속도 테스트 2개는 실행하지 않았다.
  - 단일 `println` 측정(Windows x86-64, Rust 1.101.0, MSVC 14.52, Release 런타임, 각 1회): 기존 `rustc` 링크는 Debug 6,637,056바이트·527.46 ms, Release 6,637,056바이트·515.99 ms였다. 압축을 푼 새 배포본은 Debug 450,560바이트·194.58 ms, Release 450,560바이트·205.52 ms였다. 시간은 `--verbose`의 링크 단계이며 반복 측정이 아니다. w12 목표의 판정은 아직 하지 않았다.
  - 선행 조건: 없음
  - 검증: `cargo test -p avocet-codegen-cranelift`; `cargo nextest run -p avocet-cli -E 'binary(/^(packages_library_build|native_build|ffi_.*)_e2e$/)'`; `python tools/package-release.py x86_64-pc-windows-msvc --offline --smoke`

### 0.1.8-w12 — 실행 파일 크기와 링크 시간 (TOOL-1, TOOL-2)

- [x] 개발 트리의 링커가 런타임을 수정 시각이 아니라 빌드 프로필로 고르게 한다. 측정값이 달라지므로 아래 두 항목보다 먼저 고친다. Debug와 Release 런타임의 수정 순서를 바꿔도 선택이 같은지 회귀 테스트로 확인하고, [기술 부채](technical-debt.md)를 갱신한다.
- [x] 사용하지 않는 런타임을 링크에서 제외해 `println`만 쓰는 실행 파일을 1 MB 이하로 만든다.
- [x] 작은 파일의 Debug 링크 시간을 150 ms 이하로 줄인다.
- [x] 측정 환경과 결과를 보고서에 남긴다.
  - 결과: 배포 패키지로 만든 `println` 실행 파일은 Windows에서 435,712바이트, Linux에서 625,400바이트다. Debug 링크 시간의 중앙값은 Windows `link.exe` 117.1 ms, `lld-link` 104.4 ms, Linux `ld.lld` 120.3 ms, GNU ld 147.2 ms다([보고서](../reports/benchmarks/0.1.8-w12-native-link.md)). 관련 테스트는 Windows에서 두 링커로 각각 160개, Linux(WSL)에서 127개가 통과했다. 크기는 배포 패키지 스모크가 계속 검사한다. macOS는 CI에서 확인하지 않았다.
  - 선행 조건: w11. 링크 방식이 바뀌면 크기와 시간을 다시 재야 한다.
  - 검증: `cargo test -p avocet-codegen-cranelift`; 실행 파일 크기와 링크 시간의 측정 보고서; 네이티브 빌드 회귀

### 0.1.8-w13 — 일반 CI의 배포 패키지 스모크 (TOOL-3)

- [ ] 릴리스 workflow에서만 실행하던 배포 패키지 스모크를 일반 CI에서 실행한다.
- [ ] Windows 스모크는 Rust를 찾을 수 없는 환경에서 네이티브 빌드까지 확인한다.
  - 진행: [`ci.yml`](../../.github/workflows/ci.yml)에 Linux, macOS, Windows의 `package-smoke` 작업을 추가했다. Windows 스모크는 PATH에서 Rust와 gcc를 뺀 상태로 `link.exe`를, 실패하는 가짜 `rustc`를 둔 상태로 자동 선택한 링커를 써서 Debug와 Release를 빌드한다. 같은 검사를 `python tools/run-local-tests.py package`로 실행해 Windows와 Linux(WSL)에서 통과했다. [첫 CI 실행](https://github.com/avocet-lang/avocet/actions/runs/53147350180)에서 Linux는 통과했고 Windows는 실패했다. CI의 `CARGO_TERM_COLOR=always`가 `cargo` 출력에 색상 코드를 넣어 시스템 라이브러리 목록의 비교가 틀어졌다. 릴리스 workflow도 같은 설정이다. 수정한 도구가 같은 설정의 로컬 Windows에서 통과했으며, CI에서 세 플랫폼이 통과하면 완료로 표시한다.
  - 선행 조건: w11, w12. 최종 링크 방식과 패키지 구성을 검사한다.
  - 검증: 일반 CI 실행 결과

### 0.1.8-w14 — 태그 기반 Git 의존성 (PKG-11)

- [x] `branch`와 `rev`를 거부하고 태그 형식, 버전 순서, 최고 버전 선택을 구현한다.
- [x] lock v3에 태그와 커밋을 기록하고 v2와 v1을 이행한다. `--locked`, `--offline`, `--frozen`은 이행하지 않고 실패한다.
- [x] 저장소 캐시를 없애고, 커밋 하나를 받아 `snapshots/<이름>@<태그>/`에 게시한다. 스냅샷 변조를 온라인과 오프라인에서 모두 찾는다.
- [x] 스냅샷을 읽는 프로세스의 공유 잠금과 교체하는 프로세스의 배타 잠금, 강제 종료 뒤의 복구를 구현한다.
- [x] `pkg update`가 새 태그와 옮겨진 태그를 구분해 처리하고 결과를 표시한다.
- [x] LSP와 MCP가 새 캐시를 읽고 파일을 쓰거나 네트워크에 접근하지 않는다.
- [x] 매니페스트 표준의 영문·한국어판, CLI 레퍼런스와 안내서를 갱신한다.
  - 선행 조건: w10. 배포는 w15~w21과 함께 한다.
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-cli --test packages_workspace_e2e --test packages_docs_registry_and_build_cache_e2e`; `cargo test -p avocet-lsp --test lsp_package_dependency_tests`; `cargo test -p avocet-mcp --test mcp_native_deps_tests`
  - 결과: 위 테스트가 Windows와 Linux(WSL)에서 통과했다. `8c8a92e`의 [CI 실행](https://github.com/avocet-lang/avocet/actions/runs/52792533795)에서는 LSP와 MCP 테스트를 포함해 Windows, Linux, macOS에서 통과했다. `todo`에서 C 소스를 빌드한 뒤에도 스냅샷이 바뀌지 않는 것은 w22에서 확인했다.

### w15~w22의 순서

| 작업 | 먼저 끝나야 하는 작업 | 이유 |
| --- | --- | --- |
| w16 | w11 | MSVC와 Windows SDK 탐색 모듈을 확장한다. |
| w20의 활성화 | w15~w19 | 캐시 검증과 원자적 게시 없이 빌드를 허용하지 않는다. |
| w20의 Git 패키지 검증 | w14 | 빌드하는 동안 스냅샷의 공유 잠금을 유지한다. |
| w22 | w14 | `terminal`을 버전 태그로 사용한다. |

w15~w21은 2026-12-31에 한 변경으로 구현했다. 캐시 검증 없이 빌드하는 중간 상태는 없었다. w11보다 먼저 진행해 탐색 모듈 `msvc.rs`를 이 변경에서 만들었고, w11에서 `rustc` 없이 링크하도록 완성했다.

`native_build_e2e`는 이 patch에서 새로 만드는 CLI 테스트다. 별도 표시가 없으면 Windows와 Linux에서 모두 실행한다. 0.1.9에서 배포할 툴체인 헤더의 처리는 [0.1.9-w3](schedule-0.1.9.md#019-w3--매개변수-투영과-헤더-배포-ffi-13)에 있다.

### 0.1.8-w15 — 선언 파싱과 검증 (PKG-6)

- [x] `[[native.build]]`의 모든 키를 파싱하고, 필수 키 누락, 모르는 키와 값, 잘못된 이름, 미지원 `cpp`·`static`을 줄 번호와 함께 거부한다.
- [x] 대상 플랫폼의 항목을 고르고 패키지 경로 규칙, 소스 존재, 라이브러리 이름 충돌을 검사한다.
- [x] 선언이 직렬화 왕복에서 유지되고, 선언이 없는 기존 매니페스트의 직렬화 결과와 declaration fingerprint가 바뀌지 않는다.
  - 검증: `cargo test -p avocet-pkg`
  - 결과: Windows와 Linux(WSL)에서 통과했다.

### 0.1.8-w16 — 도구 체인 탐색 (PKG-7)

- [x] Windows에서 `INCLUDE`와 `LIB`가 없는 일반 셸과 개발자 명령 프롬프트 모두 MSVC와 Windows SDK를 찾는다. 여러 버전에서 올바른 버전을 고르고 불완전한 SDK를 건너뛴다.
- [x] w11의 탐색 모듈에 `cl.exe`와 헤더 탐색을 더하고, 정적 라이브러리 빌드 회귀를 통과한다.
- [x] Linux에서 `AVOCET_CC`와 `cc`를 순서대로 찾는다.
- [x] 도구 누락, 낮은 버전, 다른 아키텍처를 `NATIVE_TOOLCHAIN_UNAVAILABLE`로 보고한다.
  - 검증: `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-cli --test packages_library_build_e2e`; PowerShell, `cmd`, Git Bash에서 탐색 확인
  - 결과: Windows에서 두 테스트가 통과했다. 세 셸과 Visual Studio 2022 x64 개발자 명령 프롬프트에서 빌드했고, x86 명령 프롬프트에서는 `NATIVE_TOOLCHAIN_UNAVAILABLE`이 나왔다.

### 0.1.8-w17 — C 공유 라이브러리 빌드 (PKG-7)

- [x] 셸 없이 컴파일러와 링커를 호출해 Debug와 Release 공유 라이브러리를 만든다. 옵션을 바꾸는 환경 변수가 결과에 영향을 주지 않는다.
- [x] Windows DLL이 두 프로필에서 `/MD`를 쓰고 import library를 만들며, `user32`가 필요한 DLL을 링크한다.
- [x] Linux 라이브러리에 `soname`이 있고, 정의되지 않은 심볼이 링크 오류가 된다.
- [x] 이름이 같은 소스, 공백과 한글이 있는 경로, 컴파일·링크 실패의 진단을 확인한다.
  - 검증: `cargo test -p avocet-cli`; `dumpbin /dependents`와 `readelf -d`로 산출물 확인
  - 결과: `native_build` 단위 테스트와 `native_build_e2e`가 Windows와 Linux(WSL)에서 통과했다. DLL의 의존 라이브러리는 `dumpbin` 대신 테스트가 import 표를 읽어 확인한다. Linux에서는 단위 테스트를 Clang 18로도 실행했다.

### 0.1.8-w18 — 헤더 추적과 캐시 키 (PKG-8)

- [x] MSVC JSON과 GCC·Clang 의존 파일을 해석한다. 의존 정보를 얻지 못한 빌드는 실패한다.
- [x] 입력이 같으면 컴파일러를 실행하지 않고, 소스, 직접·간접 헤더, 옵션, 도구, 먼저 검색되는 새 헤더의 변경마다 다시 빌드한다.
- [x] 의존 패키지 밖의 헤더를 읽으면 `NATIVE_INPUT_OUTSIDE_PACKAGE`로 실패한다.
  - 검증: `cargo test -p avocet-cli`; 컴파일러 실행 횟수를 확인하는 회귀 테스트
  - 결과: w17과 같은 테스트가 통과했다. 실행 횟수를 세는 대신 결과를 재사용했는지와 만든 라이브러리의 반환값을 확인한다. 도구 변경은 Linux에서 확인했다.

### 0.1.8-w19 — 게시와 동시 실행 (PKG-8)

- [x] 완성한 산출물만 원자적으로 게시하고, 같은 입력의 동시 빌드는 결과 하나를 공유한다.
- [x] 컴파일 중, 게시 직전, 게시 직후의 강제 종료 뒤에도 다음 빌드가 성공한다.
- [x] 산출물이나 `build-info.json`이 손상되면 다시 빌드한다. 빌드 중 입력이 바뀌면 게시하지 않는다.
- [x] Git 스냅샷과 path 패키지의 소스 디렉터리가 변하지 않고, 변조한 스냅샷은 `SOURCE_INTEGRITY`를 유지한다.
  - 검증: `cargo test -p avocet-cli`의 네이티브 빌드 모듈 테스트. 다중 프로세스와 장애 주입을 포함한다. CLI 명령을 통한 확인은 w20에서 한다.
  - 결과: w17과 같은 테스트가 통과했다. 2026-12-31에 산출물 경로에서 해시를 빼고, 디렉터리 게시를 잠금으로 보호하는 파일 교체로 바꿨다. 교체 중 강제 종료와 사용 중인 라이브러리의 교체 대기를 테스트에 추가했다.

### 0.1.8-w20 — `build`와 `run` 통합 (PKG-6, PKG-9)

- [x] Git·path 패키지의 `build`와 `run`이 Cranelift Debug와 LLVM Release에서 같은 결과를 낸다. 실행 파일과 공유 라이브러리를 다른 디렉터리로 옮겨도 실행된다.
- [x] 라이브러리 패키지의 `build`가 C 소스를 빌드하고 C 오류를 보고하며 산출물 경로를 출력한다.
- [x] C 소스나 헤더만 바꿔도 작업 공간 빌드 캐시가 빗나가고, 바뀐 것이 없으면 적중한다.
- [x] w19의 동시 빌드, 강제 종료, 손상 복구를 `build` 명령으로 다시 확인한다.
- [x] `-l`과 헤더에서 추론한 라이브러리 이름이 생성한 라이브러리와 충돌하지 않고, 기존 `[native]` 패키지의 동작이 유지된다.
- [x] 기능을 활성화하는 변경에서 [매니페스트 표준](../spec/package-manifest.ko.md)의 영문·한국어판을 함께 갱신한다. 이 항목까지 마쳐야 PKG-6이 완료된다.
  - 검증: `cargo test -p avocet-cli --test native_build_e2e`; `cargo test -p avocet-cli --test ffi_native_dependencies_e2e`
  - 결과: 두 테스트가 Windows와 Linux(WSL)에서 통과했다.

### 0.1.8-w21 — `test`와 도구 계약 (PKG-9)

- [x] `test`의 JIT가 생성한 라이브러리를 절대 경로로 읽고, 이름이 같은 시스템 라이브러리로 대신하지 않는다.
- [x] `check`, `doc`, `pkg`, `--emit-obj`, LSP, MCP, WASM 빌드가 컴파일러를 실행하지 않는다.
- [x] macOS와 크로스 컴파일 대상은 `NATIVE_TARGET_UNSUPPORTED`를 보고한다. 적용되는 선언이 없으면 기존처럼 빌드된다.
- [x] `--offline`, `--locked`, `--frozen`에서 네이티브 빌드가 동작한다.
- [x] CLI 레퍼런스와 안내서에 명령별 동작, 오류, 필요한 도구, Visual C++ 재배포 가능 패키지, 캐시 삭제 방법을 적는다.
  - 검증: `cargo test -p avocet-cli --test native_build_e2e`; `cargo test -p avocet-lsp`; `cargo test -p avocet-mcp`; macOS CI
  - 결과: `native_build_e2e`는 Windows와 Linux(WSL)에서, LSP와 MCP 테스트는 Windows에서 통과했다. `8c8a92e`의 [CI 실행](https://github.com/avocet-lang/avocet/actions/runs/52792533795)에서 macOS를 포함한 세 플랫폼의 `targets_that_cannot_be_built_are_reported`가 통과했다.

### 0.1.8-w22 — `terminal` 이전과 릴리스 검증 (PKG-10)

- [x] `terminal`의 별도 브랜치에서 새 선언으로 옮기고 `build`와 `test`를 통과한다. 이 커밋에 시험판 태그를 만든다. 최소 Avocet 버전을 `README.md`에 적는다.
- [x] `todo`가 시험판 태그를 Git 의존성으로 사용해 `build`, `run`, `test`를 수동 빌드 단계 없이 통과한다. TUI의 화면, 키 입력과 클립보드도 확인한다.
- [x] `terminal`의 처음 빌드와 캐시 적중 시간, 선언이 없는 작업 공간의 빌드 시간 변화를 측정한다.
- [x] 결과를 보고서에 남기고 설계 문서의 구현 상태를 근거에 맞게 갱신한다.
- [x] Avocet 0.1.8을 배포한 뒤 `terminal`의 기본 브랜치에 병합하고 정식 버전 태그를 만든다. 이전 Avocet은 새 선언을 읽지 못하므로 먼저 병합하지 않는다.
  - 결과: 두 플랫폼에서 배포 패키지로 `terminal`의 `build`·`test`와 `todo`의 `build`·`run`·`test`가 통과했고, TUI의 화면·키 입력·클립보드를 가상 터미널에서 확인했다. 시간과 미확인 항목은 [보고서](../reports/release-validation/0.1.8-w22-terminal-and-todo.md)에 있다. 최소 Avocet 버전은 `terminal`의 `README.md`에 적었다.
  - 계획과 다른 점: 별도 브랜치와 시험판 태그를 거치지 않고 2026-12-31에 `terminal`의 기본 브랜치와 `v0.1.2` 태그로 먼저 푸시했다. 2027-01-01에 `v0.1.8`을 배포했고, 이 배포본으로 `todo`가 빌드되고 테스트를 통과하는 것을 확인했다. 0.1.7 이하는 `terminal` `v0.1.2`를 읽지 못한다.
  - 검증: 공통 릴리스 기준의 전체 테스트; 실제 Git 의존성으로 두 플랫폼에서 실행

### 0.1.8-w23 — C++ 소스 빌드 (PKG-12)

- [x] `language = "cpp"`, C++ 확장자와 표준을 파싱하고, 언어와 맞지 않는 소스와 표준을 거부한다.
- [x] C와 C++ 소스를 한 라이브러리로 만들고 [ADR-0035](../adr/0035-cpp-in-native-builds.md)의 규칙대로 런타임을 연결한다.
- [x] 필요한 언어의 컴파일러만 찾고, C++ 컴파일러가 바뀌면 C++ 라이브러리만 다시 빌드한다.
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-codegen-cranelift --lib`; `cargo test -p avocet-cli --bin avocet native_build`; `cargo test -p avocet-cli --test native_build_e2e`
  - 결과: 2026-12-31에 Windows(MSVC 14.52)와 Linux(WSL, GCC 13.3)에서 통과했다. 네이티브 빌드 모듈 테스트는 Linux의 Clang에서도 통과했다. `8c8a92e`의 [CI 실행](https://github.com/avocet-lang/avocet/actions/runs/52792533795)도 Windows와 Linux에서 통과했다. macOS는 C++ 빌드를 지원하지 않는다. 이전 MSVC에서는 실행하지 않았다.

### 0.1.8-w24 — 릴리스 검증

- [x] 인라인 클로저의 `return`(LANG-9)을 구현하고 리스트 연산의 평가 계약 회귀(LANG-8)를 추가해 통과한다. 근거: [RFC-0017의 검증](../rfcs/0017-functional-iteration-and-early-termination.md#verification)
- [ ] w4의 남은 항목을 포함해 앞 주차의 완료 근거를 확인하고 공통 릴리스 기준을 통과한다.
- [x] 당시 Linux 환경에서 `avocet-pkg`, CLI package E2E, LSP, MCP 테스트와 CLI check를 실행했다. 이 실행에서는 Windows와 TOOL-1~3·TOOL-5를 검증하지 않았다.
  - 선행 조건: w1~w23
  - 검증: `cargo test -p avocet-pkg`; `cargo test -p avocet-cli -- --test-threads=1`; `cargo test -p avocet-lsp`; `cargo test -p avocet-mcp`; `cargo check -p avocet-cli`; `python tools/check-docs.py`

## Acceptance Criteria

- [ ] PKG-1~12, TOOL-1~3·TOOL-5와 LANG-8·LANG-9가 [마일스톤](milestone-0.1.md#작업-정의-및-완료-조건)의 명령·측정 근거와 연결된다.
- [ ] journal 강제 종료 복구, 프로세스 간 snapshot 수명, Git 보안, Windows lock 및 원자 교체의 정상·경계·실패 회귀가 통과한다.
- [ ] `--locked`, `--offline`, `--frozen`, 선택 update, LSP/MCP 제한 분석, Lock v1 복구 진단의 계약이 구현·사용 안내·참조 문서에서 일치한다.
- [ ] [RFC-0032](../rfcs/0032-tag-based-git-dependencies.md#verification)와 [RFC-0029](../rfcs/0029-native-build-support.md#verification)의 검증 항목을 Windows와 Linux에서 통과한다.
- [ ] 변경한 설계·명세·CLI 문서를 구현과 대조하고 `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 확인한다.
- [ ] 환경에서 실행할 수 없는 플랫폼 검증과 미완료 기준은 근거 및 후속 작업을 기록하고 완료로 표시하지 않는다.

## Status

진행 중이다. w1~w3, w5~w12, w14~w23을 완료했다. 2026-12-31의 `8c8a92e`는 [CI 실행](https://github.com/avocet-lang/avocet/actions/runs/52792533795)에서 Windows, Linux, macOS의 전체 테스트를 통과했다. 다음이 남아 있다.

- w4: 인증서·host key 자동 테스트의 CI 통과
- w13: 일반 CI에서 배포 패키지 스모크의 통과 확인
- w24: 릴리스 검증

2027-01-01에 다른 프로젝트에서 먼저 쓸 수 있게 위 작업을 남긴 채 `8c8a92e`에 `v0.1.8` 태그를 만들었다. 태그 이후에 끝낸 작업은 이 태그의 배포본에 들어 있지 않다. 환경에서 실행할 수 없는 항목은 해당 주차에 사유를 기록한다.

변경 이력: 2026-12-28에 w10을 의존성 순서에 따라 w10~w14로 나눴다. 2026-12-30에 RFC-0032를 w14로 추가하고 0.1.10에 있던 RFC-0029를 w15~w22로 옮겼다. 2026-12-31에 C++ 지원을 w23으로 추가하고 릴리스 검증을 w24로 바꿨다.

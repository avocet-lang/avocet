---
title: 패키지 관리자
id: DESIGN-TOOL-001
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-30
related: [RFC-0024, RFC-0032, ADR-0034, DESIGN-RT-001, ARCH-COMP-001, DESIGN-TOOL-005]
---

# 패키지 관리자

## Overview

`avocet-pkg`는 매니페스트를 읽고 의존성을 해석해 잠금 파일과 빌드 입력을 만든다. CLI와 언어 서버가 함께 사용한다. `Avocet.toml`의 키와 오류는 [매니페스트 표준](../../spec/package-manifest.ko.md)이 정한다.

## Invariants

- 같은 매니페스트와 의존 소스는 같은 잠금 파일을 만든다.
- 온라인, 오프라인, 편집기 해석은 모두 `Avocet.lock`의 커밋만 쓴다. 커밋을 고르는 것은 잠금 항목이 없거나 선언과 다를 때, 그리고 `pkg update`뿐이다. 캐시의 메타데이터는 커밋을 고르는 근거가 아니다.
- `Avocet.lock`에서 읽은 커밋, 태그, 체크섬은 형식을 확인한 뒤에만 Git 인자나 경로로 쓴다.
- `ResolvedPackage.checksum`은 이번 해석에서 실제 파일로 계산한 값만 담는다. 계산하지 않았으면 비워 두며, 잠금 파일의 값을 옮겨 적지 않는다.
- 스냅샷의 파일이 잠긴 체크섬과 다르면 온라인과 오프라인에서 모두 `SOURCE_INTEGRITY`로 실패한다. 스냅샷을 자동으로 고치거나 지우지 않는다.
- 사용 중인 스냅샷은 교체하지 않는다. 해석 결과(`ResolvedWorkspace`)가 살아 있는 동안 공유 잠금을 유지한다.
- 실패한 해석은 잠금 파일과 게시된 스냅샷을 바꾸지 않는다.
- 내용이 같은 잠금 파일은 다시 쓰지 않는다. Git이 CRLF로 체크아웃한 파일도 내용이 같은 것으로 본다.
- 작업 공간 잠금은 CLI의 해석, `add`, `remove`, `update`에서 그래프 처리와 잠금 파일 게시를 보호한다.
- LSP와 MCP는 같은 해석기로 잠금 파일과 캐시만 읽는다. 파일을 쓰거나 네트워크에 접근하지 않으며, 잠금 항목이나 스냅샷이 없을 때 Git 의존성을 임의로 고르지 않는다. 해석기는 선언한 패키지와 의존성별로 원인을 남기고 두 서버가 `use` 위치에 같은 진단을 낸다. 잠금 파일 누락은 `E4033`, 선언과 다른 잠금은 `E4034`, 사용할 스냅샷이 없으면 `E4035`다. 다음 분석에서 잠금 파일과 스냅샷 메타데이터의 변경을 반영한다.
- Git 실행은 system/global 설정, `GIT_*` 설정 주입, credential helper, hook 및 미지원 transport를 제한한다. Git LFS와 symlink를 거부한다.
- Git은 현재 폴더에서 저장소를 찾지 않는다. 저장소가 필요 없는 명령은 `GIT_DIR`를 널 장치로 두고, 나머지는 `git_in`이 지정한 임시 저장소만 쓴다. 현재 폴더의 `.git/config`가 적용되면 `http.sslVerify`, `url.*.insteadOf`, `core.sshCommand`로 인증서 검증을 끄거나 주소를 바꾸거나 명령을 실행할 수 있기 때문이다.
- HTTPS 인증서와 SSH host key의 검증은 Git과 OpenSSH의 기본 동작을 그대로 쓰며 끄는 옵션을 제공하지 않는다. system 설정을 읽지 않으므로 Windows에서는 설치할 때 고른 백엔드와 관계없이 Git의 기본 백엔드인 Schannel과 Windows 인증서 저장소를 쓴다. 사용자의 `~/.ssh/config`는 적용된다.
- Git tree 경로는 package root 밖을 가리킬 수 없으며 Windows에서는 대체 데이터 스트림을 가리키는 콜론 경로도 거부한다. Windows의 대소문자를 구분하지 않는 환경 변수 이름을 고려해 `GIT_*` 주입을 제거한다.
- 의존 패키지의 `[native]` 경로는 자기 디렉터리 밖을 가리킬 수 없다.
- 레지스트리에 게시한 버전은 바뀌지 않는다.

## Algorithms

### 의존성 원본

경로, Git(버전 태그), [로컬 디렉터리 레지스트리](../../reference/local-package-registry.md)를 지원한다. 레지스트리는 인덱스의 이름, 버전, 체크섬을 확인한 뒤 경로 의존성으로 추가한다.

### Git 의존성

선언, 태그 형식, 명령별 동작과 그 이유는 [RFC-0032](../../rfcs/0032-tag-based-git-dependencies.md)와 [매니페스트 표준](../../spec/package-manifest.ko.md#4-dependencies)이 정한다. 여기서는 구현 구조를 설명한다.

| 모듈 | 역할 |
| --- | --- |
| [`version_tag.rs`](../../../crates/avocet-pkg/src/version_tag.rs) | 태그 형식 검사, 버전 순서, 가장 높은 정식 버전 선택 |
| [`git_dependency.rs`](../../../crates/avocet-pkg/src/git_dependency.rs) | 선언과 잠금 항목으로 태그와 커밋을 고르고 소스를 제공 |
| [`git.rs`](../../../crates/avocet-pkg/src/git.rs) | 제한된 환경에서 Git 실행, 태그 목록과 커밋 하나 받기, Git 객체에서 파일 꺼내기 |
| [`snapshot.rs`](../../../crates/avocet-pkg/src/snapshot.rs) | 스냅샷의 준비, 검증, 게시, 교체와 메타데이터 |
| [`file_lock.rs`](../../../crates/avocet-pkg/src/file_lock.rs) | 운영체제의 공유·배타 파일 잠금 |

**선택.** 잠금 항목의 출처와 태그가 선언과 맞으면 그 커밋을 쓰고 원격에 묻지 않는다. 맞지 않으면 원격 태그를 읽는다. 한 번의 해석에서 저장소마다 태그를 한 번만 읽으므로, 해석하는 동안 원격이 바뀌어도 같은 저장소를 쓰는 모든 선언이 같은 상태를 본다. 여러 선언이 같은 커밋을 고르면 소스를 한 번만 준비한다.

**해석 모드.** `Resolve`가 네트워크 사용, 파일 쓰기, 소스 검증 여부를 정한다.

| 모드 | 네트워크 | 스냅샷 검증 | 잠금 항목이 없거나 다를 때 |
| --- | --- | --- | --- |
| 일반 명령, `pkg lock` | 필요할 때 | 예 | 태그를 골라 잠금 파일을 갱신 |
| `--locked` | 필요할 때 | 예 | `LOCK_OUT_OF_DATE` |
| `--offline` | 없음 | 예 | `SOURCE_UNAVAILABLE` |
| `--frozen` | 없음 | 예 | `LOCK_OUT_OF_DATE` |
| `pkg lock --check` | 없음 | `--verify-sources`일 때 | 오류 또는 종료 코드 1 |
| LSP, MCP | 없음 | 아니요 | 의존성을 해석하지 않고 원인과 복구 명령을 진단 |

**받기.** `staging/`의 임시 저장소에 커밋 ID로 그 커밋 하나를 받는다. 서버가 거부하면 그 커밋을 가리키는 것으로 확인된 태그를, 그래도 없으면 모든 ref를 받는다. 파일은 체크아웃하지 않고 `git cat-file --batch`로 꺼내므로 필터와 hook이 실행되지 않는다. 로컬 경로의 저장소도 파일을 복사하지 않고 `git fetch`로 받는다. 다른 Git 프로세스가 원본의 `.git`을 바꾸는 중일 수 있기 때문이다.

**게시.** 새 소스는 `staging/`에 있는 상태로 전체 그래프를 해석한다. 해석이 끝나면 다음 순서로 확정한다.

1. 교체할 스냅샷의 배타 잠금을 얻는다. 제한 시간 안에 얻지 못하면 `SNAPSHOT_IN_USE`로 끝낸다.
2. `Avocet.lock`을 원자적으로 교체한다. 이 시점에 변경이 확정된다.
3. 메타데이터를 지우고, 이전 스냅샷을 `staging/`으로 옮기고, 새 스냅샷을 옮긴 뒤 메타데이터를 쓴다.
4. 배타 잠금을 놓고 공유 잠금을 얻는다. `staging/`에 있던 경로를 게시된 경로로 바꾼다.

메타데이터를 마지막에 쓰므로, 중간에 끝난 게시는 메타데이터가 없는 상태로 남고 다음 온라인 명령이 잠긴 커밋을 다시 받는다. `staging/`에 남은 폴더는 작업 공간 잠금을 얻은 다음 명령이 지운다.

**스냅샷 잠금의 수명.** CLI는 `ResolvedWorkspace`를 명령이 끝날 때까지, `run`과 `test`에서는 프로그램이 끝날 때까지 유지한다. LSP와 MCP는 분석하는 동안만 잠금을 유지한다. 다시 분석할 때 메타데이터의 변경을 확인하고, 바뀌었으면 의존성을 다시 읽는다.

**체크섬.** 파일의 상대 경로, 실행 권한, 원본 바이트로 계산한다. Windows의 파일 시스템에는 실행 권한이 없으므로 Git에서 읽은 권한을 메타데이터의 `executables`에 기록해 쓴다. 그래서 같은 커밋의 체크섬은 모든 플랫폼에서 같다.

**이전 잠금 파일.** v2와 v1은 온라인에서만 v3로 바꾼다. 잠긴 커밋은 유지하고, 매니페스트에 태그가 없으면 그 커밋을 가리키는 가장 높은 태그를 기록한다. 그런 태그가 없으면 실패하고 잠금 파일을 바꾸지 않는다.

### 공개 모듈

패키지는 여러 파일의 모듈을 가질 수 있다. 다른 패키지에는 `[package].exports`에 적은 하위 모듈만 보인다. 규칙은 [명세](../../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위)에 있다.

### 네이티브 라이브러리 전파

1. 의존 그래프 전체의 `[native]`를 모은다.
2. 패키지마다 공통 설정 뒤에 빌드 대상 플랫폼의 표를 합친다. 호스트가 아니라 대상이 기준이다.
3. 의존하는 패키지를 의존 대상보다 앞에 두고, 중복은 처음 위치만 남긴다.
4. CLI의 `-I`, `-l`, `-L`을 뒤에 붙인다. 같은 이름은 CLI가 우선한다.

`run`과 `test`는 모은 라이브러리 경로를 실행할 때의 탐색 경로에 추가한다. `build`는 `runtime-files`를 산출물 옆에 복사하고, 이름이 같고 내용이 다른 파일이 있으면 오류로 끝낸다. `[[native.build]]`의 파싱과 경로 검증도 이 크레이트가 맡지만 컴파일러는 실행하지 않는다. C 소스의 빌드는 [네이티브 빌드](native-build.md)에 있다.

## Testing and Verification

| 검사하는 내용 | 테스트 |
| --- | --- |
| 태그 선택, 태그 이동, 잠금 파일 이행, 변조 탐지, 교체 중 강제 종료, 동시 실행 | [`git_dependency/tests.rs`](../../../crates/avocet-pkg/src/git_dependency/tests.rs) |
| Git 실행 제한, 커밋 ID를 거부하는 저장소, 경로와 파일 형식 거부 | [`git/tests.rs`](../../../crates/avocet-pkg/src/git/tests.rs) |
| 로컬 TLS 서버와 `sshd`로 하는 인증서·host key 거부, 환경 변수와 현재 폴더의 Git 설정으로 하는 우회 차단 | [`git/transport_tests.rs`](../../../crates/avocet-pkg/src/git/transport_tests.rs) |
| CLI의 온라인·오프라인·잠금 모드, 갱신 결과 표시, 실행 중인 프로그램의 스냅샷 잠금 | [`packages_workspace_e2e.rs`](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs) |
| 빌드 캐시와 스냅샷 변조 | [`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs) |
| LSP와 MCP의 읽기 전용 해석과 갱신된 의존성 반영 | [`lsp_package_dependency_tests.rs`](../../../crates/avocet-lsp/tests/lsp_package_dependency_tests.rs), [`mcp_native_deps_tests.rs`](../../../crates/avocet-mcp/tests/mcp_native_deps_tests.rs) |
| `[native]` 전파 | [`ffi_native_dependencies_e2e.rs`](../../../crates/avocet-cli/tests/ffi_native_dependencies_e2e.rs) |

매니페스트 표준의 예제는 `avocet-pkg` 단위 테스트가 파싱한다.

## Implementation Status

[`avocet-pkg`](../../../crates/avocet-pkg/src/lib.rs)에 구현되어 있다. TOML 파서와 SHA-256도 이 크레이트에 있어 외부 의존성이 없다. 테스트만 TLS 서버로 `rustls`를 쓴다.

## Known Limitations

원격 레지스트리, 인증, 버전 범위 해석, 동시 게시를 지원하지 않는다. 소유자가 현재 사용자와 다른 로컬 Git 저장소는 Git이 거부하며, 사용자의 `safe.directory` 설정은 적용되지 않는다. 사용하지 않는 스냅샷은 자동으로 지우지 않는다. 작업 공간마다 캐시가 따로 있어 같은 패키지를 여러 번 저장한다. LSP와 MCP는 스냅샷 파일의 변조를 검사하지 않는다.

## Related Documents

[네이티브 빌드](native-build.md) · [FFI](../runtime/ffi.md) · [매니페스트 표준](../../spec/package-manifest.ko.md) · [다중 파일 모듈의 설계 비교](../../archive/historical-plans/multi-file-package-modules-plan.md)

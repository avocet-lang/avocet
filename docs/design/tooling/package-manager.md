---
title: 패키지 관리자
id: DESIGN-TOOL-001
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-28
related: [DESIGN-RT-001, ARCH-COMP-001, DESIGN-TOOL-005]
---

# 패키지 관리자

## Overview

`avocet-pkg`는 매니페스트를 읽고 의존성을 해석해 잠금 파일과 빌드 입력을 만든다. CLI와 언어 서버가 함께 사용한다. `Avocet.toml`의 키와 오류는 [매니페스트 표준](../../spec/package-manifest.ko.md)이 정한다.

## Invariants

- 같은 매니페스트와 의존 소스는 같은 잠금 파일을 만든다.
- lock v2와 기존 SHA 재사용, Git tree/blob 원본 바이트 snapshot, 실제 snapshot 내용·파일 집합 검증을 구현했다. Workspace transaction lock은 CLI resolve/update/add/remove의 그래프 처리와 lock 게시를 보호한다. RFC-0024의 전체 CLI 모드 및 다중 프로세스 복구 검증은 진행 중이다.
- lock v1의 Git SHA를 복구할 수 있으면 해당 SHA를 유지해 v2로 이행한다. SHA를 복구할 수 없으면 `LOCK_V1_RECOVERY_REQUIRED`를 낸다. 가변 branch/default ref는 명시적 `pkg update`를 안내하고, 고정 tag/rev는 정확한 commit 복구나 매니페스트의 명시적 ref 변경을 안내한다. 이동 tag나 다른 SHA를 자동 수용하지 않는다.
- `--offline`과 `--frozen`은 lock v2에서 출처(`source`), 커밋 SHA(`rev`), 버전과 매니페스트 지문(`declaration_fingerprint`)이 일치하고 유효한 `sha256:`(64자 소문자 16진수) 체크섬이 있는 Git 의존성에 한해 기존 lockfile의 체크섬을 `Avocet.lock` 보존용으로 이어 쓴다.
- 오프라인에서 이어 쓴 체크섬은 검증된 내용 체크섬(`ResolvedPackage.checksum`)으로 취급하지 않고 별도 필드(`locked_checksum`)에 보관해 `to_lockfile()`에서만 사용한다. 따라서 [작업 공간 빌드 캐시](workspace-build-cache.md)는 오프라인에서 디스크의 패키지·snapshot 파일을 직접 해시한다.
- 기존 lockfile의 Git 체크섬이 비어 있거나 유효하지 않거나, lock v1의 Git 의존성을 오프라인으로 해석하려 하면 빈 값이나 v1 체크섬을 조용히 쓰지 않고 `LOCK_OUT_OF_DATE`로 실패하며 lockfile을 수정하지 않는다(복구할 SHA가 없는 v1 항목은 `LOCK_V1_RECOVERY_REQUIRED`를 유지한다).
- `--frozen`은 lockfile이 없거나 매니페스트·출처·SHA·선언 지문이 기존 lockfile과 다르면 체크섬을 이어 쓰지 않고 `LOCK_OUT_OF_DATE`로 실패하며 lockfile을 쓰지 않는다.
- LSP/MCP는 공통 offline resolver로 lock/cache만 읽고, lock 누락·오래됨·snapshot cache miss에서 Git 의존성을 임의 선택하지 않는다. `use`가 unresolved 상태로 남아 일반 import 진단에 나타나며, lock/cache 원인을 별도 진단 코드로 표시하는 기능은 남아 있다.
- Git 실행은 system/global 설정, `GIT_*` 설정 주입, credential helper, hook 및 미지원 transport를 제한한다. Git LFS와 symlink를 거부한다. Git 실행의 모든 플랫폼 보안 회귀 검증은 진행 중이다.
- Git tree 경로는 package root 밖을 가리킬 수 없으며 Windows에서는 대체 데이터 스트림을 가리키는 콜론 경로도 거부한다. Windows의 대소문자를 구분하지 않는 환경 변수 이름을 고려해 `GIT_*` 주입을 제거한다.
- 의존 패키지의 `[native]` 경로는 자기 디렉터리 밖을 가리킬 수 없다.
- 레지스트리에 게시한 버전은 바뀌지 않는다.

## Algorithms

### 의존성 원본

경로, Git(브랜치·태그·커밋), [로컬 디렉터리 레지스트리](../../reference/local-package-registry.md)를 지원한다. 레지스트리는 인덱스의 이름, 버전, 체크섬을 확인한 뒤 경로 의존성으로 추가한다.

로컬 경로의 Git 저장소도 파일을 복사하지 않고 `git fetch`로 가져온다. 다른 Git 프로세스가 원본의 `.git`에서 파일을 만들거나 지우는 중일 수 있기 때문이다. 잠긴 전체 SHA가 캐시에 있으면 원본을 읽지 않는다. 그 밖에는 캐시 저장소를 새로 만들어 원본의 모든 ref와 `HEAD`를 한 번에 받고, `pkg update`도 그 ref에서 커밋을 고른다. 요청한 커밋을 가리키는 ref가 없으면 원본에서 그 커밋을 찾아 따로 받는다. 그래서 브랜치를 강제로 옮긴 뒤에도 커밋이 원본에 남아 있으면 잠긴 SHA를 쓸 수 있다.

### 오프라인 잠금 체크섬

`--offline`과 `--frozen`은 네트워크와 로컬 Git 저장소 실행 없이 `.avocet/deps/snapshots/`만 읽는다. 이때 Git 의존성의 `Avocet.lock` 체크섬은 다음 규칙으로 다룬다.

1. 기존 `Avocet.lock`이 `lockfile_version = 2`이고, 해당 Git 패키지의 `source`, `rev`, `version`, `declaration_fingerprint`가 모두 현재 해석 결과와 같으며 기존 `checksum`이 유효한 `sha256:`(소문자 16진수 64자)이면, 그 값을 `ResolvedPackage.locked_checksum`에 이어 써 `to_lockfile()`의 비교와 기록에 사용한다.
2. `ResolvedPackage.checksum`은 실제 소스나 Git blob으로 검증한 값만 담는다. 오프라인에서는 비워 두므로 빌드 캐시가 이어 쓴 체크섬을 검증된 내용 해시로 오인하지 않고 디스크 파일을 직접 해시한다.
3. 기존 `Avocet.lock`의 Git 체크섬이 비어 있거나 형식이 잘못되었거나, 출처·SHA·매니페스트 지문이 달라졌거나, lock v1 파일에 Git 의존성이 있으면 이어 쓰지 않는다. `--offline`과 `--frozen` 모두 빈 체크섬이나 v1 체크섬을 조용히 만들지 않고 `LOCK_OUT_OF_DATE`로 실패해 온라인 `avocet pkg lock`을 안내하며 lockfile을 수정하지 않는다. 단, `--offline`(잠금 미고정)에서 매니페스트의 Git 출처가 lock에 없는 경우에는 기존처럼 `SOURCE_UNAVAILABLE`을 내고, `--frozen`에서는 `LOCK_OUT_OF_DATE`를 낸다. lockfile에 일치하는 출처와 SHA가 있는데 snapshot 디렉터리만 없으면 `--offline`과 `--frozen` 모두 `SOURCE_UNAVAILABLE`을 낸다.
4. 온라인 `avocet pkg lock`이나 일반 `avocet check`는 체크섬이 비어 있는 기존 lock v2 파일에서도 잠긴 SHA를 유지한 채 Git tree/blob 체크섬을 다시 계산해 복구한다.

LSP와 MCP가 호출하는 `resolve_workspace_offline`은 lockfile을 쓰지 않으므로 해시나 이어 쓰기를 수행하지 않는다. `pkg lock --check`와 `--verify-sources`의 기존 계약도 유지한다.

### 공개 모듈

패키지는 여러 파일의 모듈을 가질 수 있다. 다른 패키지에는 `[package].exports`에 적은 하위 모듈만 보인다. 규칙은 [명세](../../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위)에 있다.

### 네이티브 라이브러리 전파

1. 의존 그래프 전체의 `[native]`를 모은다.
2. 패키지마다 공통 설정 뒤에 빌드 대상 플랫폼의 표를 합친다. 호스트가 아니라 대상이 기준이다.
3. 의존하는 패키지를 의존 대상보다 앞에 두고, 중복은 처음 위치만 남긴다.
4. CLI의 `-I`, `-l`, `-L`을 뒤에 붙인다. 같은 이름은 CLI가 우선한다.

`run`과 `test`는 모은 라이브러리 경로를 실행할 때의 탐색 경로에 추가한다. `build`는 `runtime-files`를 산출물 옆에 복사하고, 이름이 같고 내용이 다른 파일이 있으면 오류로 끝낸다.

## Testing and Verification

[`packages_workspace_e2e.rs`](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs)의 온라인·오프라인·잠금 회귀(`offline_and_frozen_preserve_git_lock_checksum_across_commands` 등), `avocet-pkg`의 `lock_v1_*`, `offline_git_lock_checksum_*`, `transaction_failure_injection_covers_replace_and_recovery_boundaries` 회귀, [`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs)의 `offline_builds_reuse_the_cache_until_a_package_source_changes`, [`ffi_native_dependencies_e2e.rs`](../../../crates/avocet-cli/tests/ffi_native_dependencies_e2e.rs)가 검사한다. 매니페스트 표준의 예제는 `avocet-pkg` 단위 테스트가 파싱한다.

## Implementation Status

[`avocet-pkg`](../../../crates/avocet-pkg/src/lib.rs)에 구현되어 있다. TOML 파서와 SHA-256도 이 크레이트에 있어 외부 의존성이 없다.

## Known Limitations

원격 레지스트리, 인증, 버전 범위 해석, 동시 게시를 지원하지 않는다. 소유자가 현재 사용자와 다른 로컬 Git 저장소는 Git이 거부하며, 사용자의 `safe.directory` 설정은 적용되지 않는다. `--offline`과 `--frozen`은 기존 lock v2의 Git 체크섬을 이어 쓰므로 snapshot 파일의 변조를 Git 객체와 대조하지 않는다(무결성 검증은 온라인 해석이나 `avocet pkg lock --check --verify-sources`로 수행한다; 작업 공간 빌드 캐시는 디스크 파일을 직접 해시하므로 오프라인에서 수정된 snapshot을 놓치지 않는다).

## Related Documents

[네이티브 빌드(미구현)](native-build.md) · [FFI](../runtime/ffi.md) · [매니페스트 표준](../../spec/package-manifest.ko.md) · [다중 파일 모듈의 설계 비교](../../archive/historical-plans/multi-file-package-modules-plan.md)

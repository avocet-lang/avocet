---
title: 패키지 관리자
id: DESIGN-TOOL-001
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-27
related: [DESIGN-RT-001, ARCH-COMP-001]
---

# 패키지 관리자

## Overview

`avocet-pkg`는 매니페스트를 읽고 의존성을 해석해 잠금 파일과 빌드 입력을 만든다. CLI와 언어 서버가 함께 사용한다. `Avocet.toml`의 키와 오류는 [매니페스트 표준](../../spec/package-manifest.ko.md)이 정한다.

## Invariants

- 같은 매니페스트와 의존 소스는 같은 잠금 파일을 만든다.
- lock v2와 기존 SHA 재사용, Git tree/blob 원본 바이트 snapshot, 실제 snapshot 내용·파일 집합 검증을 구현했다. Workspace transaction lock은 CLI resolve/update/add/remove의 그래프 처리와 lock 게시를 보호한다. RFC-0024의 전체 CLI 모드 및 다중 프로세스 복구 검증은 진행 중이다.
- lock v1의 Git SHA를 복구할 수 있으면 해당 SHA를 유지해 v2로 이행한다. SHA를 복구할 수 없으면 `LOCK_V1_RECOVERY_REQUIRED`를 낸다. 가변 branch/default ref는 명시적 `pkg update`를 안내하고, 고정 tag/rev는 정확한 commit 복구나 매니페스트의 명시적 ref 변경을 안내한다. 이동 tag나 다른 SHA를 자동 수용하지 않는다.
- LSP/MCP는 공통 offline resolver로 lock/cache만 읽고, lock 누락·오래됨·snapshot cache miss에서 Git 의존성을 임의 선택하지 않는다. `use`가 unresolved 상태로 남아 일반 import 진단에 나타나며, lock/cache 원인을 별도 진단 코드로 표시하는 기능은 남아 있다.
- Git 실행은 system/global 설정, `GIT_*` 설정 주입, credential helper, hook 및 미지원 transport를 제한한다. Git LFS와 symlink를 거부한다. Git 실행의 모든 플랫폼 보안 회귀 검증은 진행 중이다.
- Git tree 경로는 package root 밖을 가리킬 수 없으며 Windows에서는 대체 데이터 스트림을 가리키는 콜론 경로도 거부한다. Windows의 대소문자를 구분하지 않는 환경 변수 이름을 고려해 `GIT_*` 주입을 제거한다.
- 의존 패키지의 `[native]` 경로는 자기 디렉터리 밖을 가리킬 수 없다.
- 레지스트리에 게시한 버전은 바뀌지 않는다.

## Algorithms

### 의존성 원본

경로, Git(브랜치·태그·커밋), [로컬 디렉터리 레지스트리](../../reference/local-package-registry.md)를 지원한다. 레지스트리는 인덱스의 이름, 버전, 체크섬을 확인한 뒤 경로 의존성으로 추가한다.

로컬 경로의 Git 저장소도 파일을 복사하지 않고 `git fetch`로 가져온다. 다른 Git 프로세스가 원본의 `.git`에서 파일을 만들거나 지우는 중일 수 있기 때문이다. 잠긴 전체 SHA가 캐시에 있으면 원본을 읽지 않는다. 그 밖에는 캐시 저장소를 새로 만들어 원본의 모든 ref와 `HEAD`를 한 번에 받고, `pkg update`도 그 ref에서 커밋을 고른다. 요청한 커밋을 가리키는 ref가 없으면 원본에서 그 커밋을 찾아 따로 받는다. 그래서 브랜치를 강제로 옮긴 뒤에도 커밋이 원본에 남아 있으면 잠긴 SHA를 쓸 수 있다.

### 공개 모듈

패키지는 여러 파일의 모듈을 가질 수 있다. 다른 패키지에는 `[package].exports`에 적은 하위 모듈만 보인다. 규칙은 [명세](../../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위)에 있다.

### 네이티브 라이브러리 전파

1. 의존 그래프 전체의 `[native]`를 모은다.
2. 패키지마다 공통 설정 뒤에 빌드 대상 플랫폼의 표를 합친다. 호스트가 아니라 대상이 기준이다.
3. 의존하는 패키지를 의존 대상보다 앞에 두고, 중복은 처음 위치만 남긴다.
4. CLI의 `-I`, `-l`, `-L`을 뒤에 붙인다. 같은 이름은 CLI가 우선한다.

`run`과 `test`는 모은 라이브러리 경로를 실행할 때의 탐색 경로에 추가한다. `build`는 `runtime-files`를 산출물 옆에 복사하고, 이름이 같고 내용이 다른 파일이 있으면 오류로 끝낸다.

## Testing and Verification

[`packages_workspace_e2e.rs`](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs), `avocet-pkg`의 `lock_v1_*`, `transaction_failure_injection_covers_replace_and_recovery_boundaries` 회귀, [`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs), [`ffi_native_dependencies_e2e.rs`](../../../crates/avocet-cli/tests/ffi_native_dependencies_e2e.rs)가 검사한다. 매니페스트 표준의 예제는 `avocet-pkg` 단위 테스트가 파싱한다.

## Implementation Status

[`avocet-pkg`](../../../crates/avocet-pkg/src/lib.rs)에 구현되어 있다. TOML 파서와 SHA-256도 이 크레이트에 있어 외부 의존성이 없다.

## Known Limitations

원격 레지스트리, 인증, 버전 범위 해석, 동시 게시를 지원하지 않는다. 소유자가 현재 사용자와 다른 로컬 Git 저장소는 Git이 거부하며, 사용자의 `safe.directory` 설정은 적용되지 않는다.

## Related Documents

[네이티브 빌드(미구현)](native-build.md) · [FFI](../runtime/ffi.md) · [매니페스트 표준](../../spec/package-manifest.ko.md) · [다중 파일 모듈의 설계 비교](../../archive/historical-plans/multi-file-package-modules-plan.md)

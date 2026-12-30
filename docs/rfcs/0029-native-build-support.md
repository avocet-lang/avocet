# RFC-0029: 패키지의 C 소스 빌드

- **상태:** Accepted
- **작성일:** 2026-12-26
- **승인일:** 2026-12-26
- **관련 구성 요소:** `avocet-pkg`, CLI, FFI, 네이티브 링커, 작업 공간 빌드 캐시
- **관련 문서:** [ADR-0027](../adr/0027-declarative-native-builds.md), [네이티브 빌드 설계](../design/tooling/native-build.md), [RFC-0024](0024-package-resolution-and-update.md), [매니페스트 표준](../spec/package-manifest.ko.md), [패키지 관리자 설계](../design/tooling/package-manager.md), [작업 공간 빌드 캐시](../design/tooling/workspace-build-cache.md), [FFI 설계](../design/runtime/ffi.md)

> **일부 변경됨 (2026-12-31):** 배포 전에 캐시 경로에서 해시를 빼고, 입력이 바뀌면 이전 결과를 교체하도록 바꿨고, 3단계의 C++를 앞당겨 지원했다. 본문은 승인 당시의 기록으로 남기며, 다른 부분은 [네이티브 빌드 설계](../design/tooling/native-build.md)가 우선한다. 표에 없는 내용은 그대로 유효하다.
>
> | 이 문서의 내용 | 지금의 규칙 |
> | --- | --- |
> | `<빌드 키>/<결과 키>/` 디렉터리와 그 안의 `build-info.json` | [디스크 배치](../design/tooling/native-build.md#디스크-배치) |
> | 빌드 키별 잠금, 디렉터리의 원자적 게시, 게시한 결과를 고치지 않는 규칙 | [빌드와 게시](../design/tooling/native-build.md#빌드와-게시), [잠금](../design/tooling/native-build.md#잠금) |
> | 이전 결과를 정리하지 않는 규칙, `pkg update` 뒤 이전·새 커밋의 산출물 공존 | 라이브러리마다 마지막 결과 하나만 남긴다. |
> | `language = "cpp"`의 거부와 3단계의 C++ | 지원한다. [ADR-0035](../adr/0035-cpp-in-native-builds.md), [매니페스트 표준](../spec/package-manifest.ko.md#6-nativebuild) |

## Summary

패키지가 `Avocet.toml`의 `[[native.build]]`에 C 소스를 선언하면, `avocet build`·`run`·`test`가 이를 공유 라이브러리로 빌드해 프로그램에 연결한다. 산출물은 패키지 소스 밖의 `.avocet/build/native/`에 둔다. RFC-0024의 불변 스냅샷 계약과 무결성 검사는 바꾸지 않는다.

첫 버전은 다음만 지원한다.

| 항목 | 첫 버전 | 이후 |
| --- | --- | --- |
| 언어 | C | C++ |
| 라이브러리 종류 | 공유 라이브러리(`shared`) | 정적 라이브러리(`static`) |
| 플랫폼 | Windows MSVC, Linux GNU | macOS |
| 대상 | 호스트 | 크로스 컴파일 |

패키지가 제공하는 빌드 스크립트는 실행하지 않는다. 언어의 문법과 타입 시스템은 바뀌지 않는다.

## Motivation

[`[native]`](../spec/package-manifest.ko.md#5-native)는 이미 만들어진 라이브러리만 참조한다. C 소스만 배포하는 패키지는 Git 의존성으로 쓸 수 없다. 실제로 `terminal` 패키지에서 다음 두 오류를 모두 피할 방법이 없다.

| 스냅샷의 `native/lib` | 결과 |
| --- | --- |
| 없음 | `[native] lib-dirs entry 'native/lib' is not an existing directory` |
| `native/build.bat`로 생성함 | `SOURCE_INTEGRITY: immutable snapshot file set differs from Git tree` |

무결성 검사는 올바르게 동작한다. 빠진 것은 산출물을 소스 밖에서 만들고 연결하는 절차다.

## Proposed Design

### 불변조건

1. 네이티브 빌드는 패키지 소스 디렉터리에 파일을 쓰지 않는다. Git과 path 패키지에 똑같이 적용한다.
2. `SOURCE_INTEGRITY` 검사에는 예외를 두지 않는다. `.gitignore`에 있는 파일도 마찬가지다.
3. 패키지는 실행할 명령, 컴파일러, 임의의 컴파일러 옵션을 지정할 수 없다.
4. 완성되지 않았거나 입력이 다른 산출물은 사용하지 않는다.
5. 네이티브 빌드는 네트워크에 접근하지 않고 `Avocet.lock`을 바꾸지 않는다.
6. 생성한 라이브러리는 이름 검색이 아니라 절대 경로로 연결하고 읽는다.

### 매니페스트

`[[native.build]]` 항목 하나가 공유 라이브러리 하나를 정의한다. `[package]`가 있는 매니페스트에만 쓸 수 있다.

| 키 | 타입 | 필수 | 의미 |
| --- | --- | --- | --- |
| `name` | 문자열 | 예 | 라이브러리 이름. 영문자나 `_`로 시작하고 영문자, 숫자, `_`, `-`만 쓴다. |
| `language` | 문자열 | 예 | `"c"` |
| `kind` | 문자열 | 예 | `"shared"` |
| `sources` | 문자열 배열 | 예 | 컴파일할 `.c` 파일. 비어 있을 수 없고 glob은 지원하지 않는다. |
| `include-dirs` | 문자열 배열 | 아니요 | C 소스를 컴파일할 때 헤더를 찾는 디렉터리 |
| `defines` | 문자열 배열 | 아니요 | `"NAME"` 또는 `"NAME=VALUE"` 매크로 |
| `standard` | 문자열 | 아니요 | `"c11"`(기본값) 또는 `"c17"` |
| `libs` | 문자열 배열 | 아니요 | **이 공유 라이브러리**에 링크할 시스템 라이브러리 이름. 경로 구분자를 쓸 수 없다. |
| `platforms` | 문자열 배열 | 아니요 | 적용할 플랫폼(`windows`, `linux`, `macos`). 생략하면 모든 플랫폼에 적용한다. |

- `language = "cpp"`와 `kind = "static"`은 아직 지원하지 않는다는 오류로 거부한다. 그 밖의 알 수 없는 키와 값도 오류다.
- 경로는 매니페스트 디렉터리를 기준으로 해석한다. [기존 경로 규칙](../spec/package-manifest.ko.md#54-경로)대로 작업 공간 구성원이 아닌 패키지는 자기 디렉터리 밖을 가리킬 수 없다.
- 플랫폼마다 설정이 다르면 이름이 같은 항목을 나누어 쓴다. 한 플랫폼에 이름이 같은 항목이 둘 이상 적용되면 오류다.

`terminal`의 선언은 다음과 같다.

```toml
[native]
include-dirs = ["native"]

[[native.build]]
name = "terminal_native"
language = "c"
kind = "shared"
platforms = ["windows"]
sources = ["native/terminal_native.c"]
libs = ["kernel32", "user32"]

[[native.build]]
name = "terminal_native"
language = "c"
kind = "shared"
platforms = ["linux"]
sources = ["native/terminal_native.c"]
```

### 기존 `[native]`와의 관계

| 설정 | 용도 |
| --- | --- |
| `[native] include-dirs` | `use c`가 헤더를 찾는 위치 |
| `[[native.build]] include-dirs` | C 소스를 컴파일할 때 헤더를 찾는 위치 |
| `[native] libs` | 최종 프로그램에 링크할 라이브러리 |
| `[[native.build]] libs` | 생성하는 공유 라이브러리에 링크할 라이브러리 |

두 `include-dirs`는 서로 전파하지 않는다. 라이브러리 내부 헤더를 `use c`에 노출하지 않기 위해서다.

생성한 라이브러리는 링크 입력과 실행 파일 옆에 복사할 파일로 자동 등록한다. `lib-dirs`, `runtime-files`, `[native] libs`에 다시 적지 않는다. `use c "terminal_native.h"`가 뜻하는 `terminal_native`처럼 헤더에서 추론한 이름이 같은 패키지의 빌드 항목과 같으면 생성한 라이브러리를 뜻하며, 이름으로 다시 링크하지 않는다. 다른 헤더에서 추론한 라이브러리는 그대로 둔다. 명령행의 `-l`도 생성한 라이브러리를 대체하지 않는다.

한 패키지에서 사전 빌드 라이브러리와 `[[native.build]]`를 함께 쓸 수 있다.

### 명령별 동작

| 명령 | 네이티브 빌드 |
| --- | --- |
| `build`(실행 패키지), `run` | 선택한 프로필로 수행하고 최종 프로그램에 링크 |
| `build`(라이브러리 패키지) | 선택한 프로필로 수행. 최종 링크는 하지 않음 |
| `test` | Debug 프로필로 수행한 뒤 JIT가 공유 라이브러리를 읽음 |
| `build --emit-obj` | 하지 않음. 링크하지 않은 Avocet 오브젝트 하나만 만드는 옵션이므로 선언만 검사 |
| `check`, `doc` | 하지 않음. `check`는 선언과 소스 경로를 검사 |
| `pkg` 하위 명령, LSP, MCP | 하지 않음 |
| WASM 대상 | 하지 않음. `[native]`처럼 적용하지 않고 `use c`는 기존 타깃 진단을 보고 |

`avocet build`는 실행 파일만 만드는 명령이 아니라 **패키지의 빌드 가능한 구성 요소를 모두 빌드하는 명령**이다. 따라서 라이브러리 패키지의 C 오류도 그 패키지를 빌드할 때 드러난다.

라이브러리 패키지의 정적 아카이브에는 지금처럼 Avocet 모듈의 오브젝트만 넣는다. 공유 라이브러리는 아카이브에 합치거나 옆에 복사하지 않고 네이티브 캐시에 게시하며, `build`가 그 경로를 출력한다. `runtime-files`를 실행 파일 빌드에서만 복사하는 현재 동작과 같다.

의존 그래프에서 대상 플랫폼에 적용되는 모든 항목을 빌드한다. `--offline`, `--locked`, `--frozen`에서도 빌드할 수 있다.

`build`와 `run`의 처리 순서는 다음과 같다.

1. 의존성을 해석하고 Git 스냅샷을 검증한다.
2. 대상 플랫폼에 적용되는 선언을 검증한다.
3. 네이티브 캐시를 확인하고, 없는 산출물을 빌드해 게시한다.
4. 산출물을 네이티브 계획에 넣고 작업 공간 빌드 캐시를 확인한다.
5. 필요하면 Avocet 소스를 컴파일하고, 실행 패키지는 링크하고 라이브러리 패키지는 아카이브를 만든다.
6. 실행 패키지는 공유 라이브러리를 실행 파일 옆에 복사한다.

`test`는 1~3단계 뒤에 JIT를 실행한다. `native_plan`은 지금처럼 파일을 만들지 않는 조회로 유지하고 3단계를 별도 작업으로 두어, 분석 도구가 빌드를 시작하지 않게 한다.

### 도구 체인

| 호스트 | 컴파일러와 링커 | 찾는 순서 |
| --- | --- | --- |
| Windows MSVC | `cl.exe`, `link.exe` | 개발자 환경, 설치된 Visual Studio([탐색 규칙](#windows-도구-체인-탐색)) |
| Linux GNU | GCC 또는 Clang | `AVOCET_CC`, `cc` |

- `AVOCET_CC`는 기존 링크와 같이 Windows에서 쓰지 않는다.
- 도구가 없으면 찾은 위치와 설치 방법을 알리고 실패한다. 다른 도구 체인으로 바꾸지 않는다.
- 호스트가 아닌 대상이나 macOS에 적용되는 항목이 있으면 지원하지 않는다는 오류를 낸다.
- 옵션을 몰래 바꾸는 `CL`, `_CL_`, `LINK`, `_LINK_`, `CPATH`, `C_INCLUDE_PATH`, `LIBRARY_PATH`는 자식 프로세스에서 제거한다.

Avocet이 정하는 옵션은 다음과 같다.

| 용도 | Windows MSVC | Linux GNU |
| --- | --- | --- |
| Debug | `/Od /Z7` | `-O0 -g` |
| Release | `/O2` | `-O2` |
| 표준 | `/std:c11`, `/std:c17` | `-std=c11`, `-std=c17` |
| 공유 라이브러리 | `/LD`, import library 생성 | `-shared -fPIC`, `-Wl,-soname,lib<name>.so` |
| 정의되지 않은 심볼 | 링커 기본 동작으로 오류 | `-Wl,--no-undefined`로 오류 |
| C 런타임 | 두 프로필 모두 `/MD` | 도구 체인 기본값 |

`NDEBUG`는 자동으로 정의하지 않는다.

소스는 하나씩 컴파일하고 오브젝트 이름에 순번을 붙인다. 서로 다른 디렉터리의 같은 파일 이름이 충돌하지 않는다. Windows에서는 소스가 `__declspec(dllexport)`로 심볼을 내보내야 하며, 내보낸 심볼이 없으면 오류다.

#### Windows 도구 체인 탐색

일반 셸에서도 추가 설정 없이 동작해야 한다. 다음 순서로 찾고, 처음 성립한 방법만 쓴다.

1. **개발자 환경:** `VCToolsInstallDir`, `INCLUDE`, `LIB`가 모두 있으면 그대로 쓴다. `VSCMD_ARG_TGT_ARCH`가 호스트 아키텍처와 다르면 오류다. 셋 중 일부만 있으면 개발자 환경으로 보지 않고 2번으로 간다.
2. **설치된 도구:** 다음을 조합해 `INCLUDE`와 `LIB`를 새로 만든다. 현재 셸의 `INCLUDE`와 `LIB`는 섞지 않는다.

| 구성 요소 | 찾는 방법 |
| --- | --- |
| Visual Studio | `%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe`로 호스트 아키텍처의 C++ 도구가 있는 최신 정식 설치를 찾는다. Build Tools도 포함한다. |
| MSVC | 그 설치의 `VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt`에 적힌 버전 |
| Windows SDK | 레지스트리 `Microsoft\Windows Kits\Installed Roots`의 `KitsRoot10`에서 필요한 구성 요소가 모두 있는 가장 높은 버전. 버전은 문자열이 아니라 숫자로 비교한다. |

- SDK는 `ucrt`·`um`·`shared` 헤더와 호스트 아키텍처의 `ucrt`·`um` 라이브러리가 모두 있어야 한다. 일부 구성 요소만 있는 SDK 디렉터리는 건너뛴다.
- 최소 버전은 `/std:c11`을 지원하는 Visual Studio 2019 16.8이다.
- `PATH`에 있는 `cl.exe`는 찾지 않는다. `PATH`에는 Git Bash의 `link.exe`처럼 이름이 같은 다른 프로그램이 있을 수 있으므로 `cl.exe`와 `link.exe`는 같은 MSVC 디렉터리의 절대 경로로 실행한다.
- `vcvarsall.bat` 같은 배치 파일은 실행하지 않는다.
- 찾지 못하면 `NATIVE_TOOLCHAIN_UNAVAILABLE`로 빠진 구성 요소, 확인한 위치, 설치할 Visual Studio 워크로드를 알린다.
- `build --verbose`는 선택한 MSVC와 SDK의 버전과 경로를 출력한다.

#### Windows C 런타임과 배포

Debug와 Release 모두 `/MD`를 쓴다. 매니페스트로 바꿀 수 없다.

- Avocet 실행 파일은 이미 동적 C 런타임(`VCRUNTIME140.dll`, UCRT)에 의존한다. `/MD`는 같은 런타임을 쓰므로 새로운 종류의 설치 요구를 추가하지 않는다.
- Debug도 `/MDd`를 쓰지 않는다. 디버그 런타임은 재배포할 수 없고 Avocet 런타임과 다른 힙을 쓴다. 최적화와 디버그 정보만 프로필에 따라 바꾼다.
- 배포 대상 PC에는 빌드에 쓴 MSVC 이상의 Microsoft Visual C++ 재배포 가능 패키지가 필요하다. UCRT는 Windows 10부터 운영체제에 포함된다.
- `avocet build`는 C 런타임 DLL을 복사하지 않는다. 패키지가 만든 공유 라이브러리만 복사하며, 재배포 패키지 설치는 배포자가 맡는다. 빌드 안내서에 이 요구를 적는다.
- `/MT`로 만든 기존 사전 빌드 라이브러리는 계속 쓸 수 있다. 런타임이 다른 라이브러리끼리 메모리를 할당하고 해제하지 않도록, 할당한 라이브러리가 해제 함수도 제공해야 한다.

이 절차는 Cranelift와 LLVM 백엔드보다 앞서 한 번 수행한다. 두 백엔드는 같은 산출물을 연결한다.

### 산출물 위치

산출물은 의존 패키지가 아니라 **작업 공간 루트**에 둔다.

```text
<작업 공간 루트>/.avocet/build/native/
├── locks/
├── staging/
└── terminal/
    └── x86_64-pc-windows-msvc-release/
        └── <빌드 키>/
            └── <결과 키>/
                ├── build-info.json
                ├── terminal_native.dll
                └── terminal_native.lib
```

디렉터리에는 SHA-256 키의 앞 16자를 쓴다. `build-info.json`에 전체 키를 기록하고, 사용하기 전에 비교한다. 이 배치는 내부 구현이며 공개 API가 아니다.

### 캐시

어떤 헤더를 읽는지는 컴파일해야 알 수 있으므로 키를 두 단계로 나눈다.

**빌드 키**는 컴파일 전에 아는 입력으로 계산한다.

- 캐시 형식 번호와 `[[native.build]]` 항목
- 패키지 식별자. Git은 URL과 전체 커밋 SHA, path는 정규화한 절대 경로
- `sources`의 내용, 소스와 `include-dirs` 디렉터리에 있는 파일 이름 목록
- 대상 트리플, 프로필, 실제 컴파일·링크 옵션
- 컴파일러와 링커의 경로, 크기, 수정 시각, 버전, SDK 경로

파일 이름 목록은 기존 헤더보다 먼저 검색되는 새 헤더를 감지하기 위한 것이다.

**결과 키**는 빌드 키와 컴파일러가 보고한 의존 헤더로 계산한다. 의존 헤더는 GCC와 Clang에서 `-MD`, MSVC에서 `/sourceDependencies`의 JSON으로 얻는다. `/showIncludes`의 출력은 Visual Studio의 표시 언어에 따라 달라지므로 쓰지 않는다. Windows 경로는 대소문자를 구분하지 않고 비교한다. 패키지의 헤더는 내용 해시로, 시스템 헤더는 경로·크기·수정 시각으로 기록한다.

캐시를 확인할 때는 같은 빌드 키의 `build-info.json`을 읽어 기록된 헤더와 산출물 해시를 현재 파일과 비교한다. 모두 같으면 재사용한다. 맞는 결과가 없으면 빌드한다.

의존 헤더는 패키지 경로 규칙을 만족하거나 도구 체인·SDK·시스템 헤더 디렉터리에 있어야 한다. `#include "../../x.h"`로 의존 패키지 밖의 파일을 읽은 빌드는 게시하지 않고 실패한다.

시스템 라이브러리의 내용 변경은 추적하지 않는다. 산출물은 공유 라이브러리를 이름으로 참조하며, SDK 변경은 빌드 키에 반영된다.

### 게시와 동시 실행

1. 빌드 키별 운영체제 파일 잠금을 얻고 캐시를 다시 확인한다. 잠금은 프로세스가 끝나면 풀린다.
2. 같은 볼륨의 `staging/`에서 빌드한다.
3. 소스와 패키지 헤더를 다시 해시한다. 빌드 중에 바뀌었으면 게시하지 않고 다시 실행하라는 오류를 낸다. Git 스냅샷이 바뀌었으면 `SOURCE_INTEGRITY`를 보고한다.
4. 중간 파일을 지우고 산출물 해시와 `build-info.json`을 쓴다.
5. 결과 디렉터리를 원자적 이름 변경으로 게시한다.

게시한 결과는 고치지 않는다. 손상된 결과는 `staging/`으로 옮긴 뒤 다시 빌드하고, 사용 중이라 옮길 수 없으면 경로를 알리고 실패한다. 네이티브 빌드 중에는 RFC-0024의 workspace lock을 잡지 않는다.

RFC-0024와 같은 이유로 자동 정리는 하지 않는다. `.avocet/build/native/`는 언제든 다시 만들 수 있으므로, 이를 쓰는 Avocet 프로세스가 없을 때 통째로 지울 수 있다.

### 작업 공간 빌드 캐시

현재 [작업 공간 빌드 캐시](../design/tooling/workspace-build-cache.md)는 적중하면 컴파일과 링크를 건너뛴다. C 코드 변경을 놓치지 않도록 네이티브 캐시를 먼저 확인하고, 각 산출물의 결과 키와 해시를 작업 공간 빌드의 입력 지문에 넣는다. 지문의 형식 문자열도 올린다.

### 링크와 실행

- Windows는 import library, Linux는 `.so`의 절대 경로를 링커에 전달한다. Linux 산출물에는 `soname`이 있으므로 실행 파일에 캐시의 절대 경로가 남지 않는다.
- JIT는 생성한 라이브러리를 절대 경로로 읽는다.
- `build`와 `run`은 기존 [`runtime-files`](../spec/package-manifest.ko.md#56-실행-시) 절차로 공유 라이브러리를 실행 파일 옆에 복사한다. Linux 실행 파일은 `$ORIGIN`에서도 라이브러리를 찾는다.
- 의존 그래프에서 생성한 라이브러리끼리, 또는 생성한 라이브러리와 `runtime-files`의 파일 이름이 같으면 두 패키지 이름을 밝히고 실패한다. Windows에서는 대소문자를 구분하지 않는다.

### 오류

| 코드 | 상황 |
| --- | --- |
| `NATIVE_TOOLCHAIN_UNAVAILABLE` | 컴파일러, 링커, SDK를 찾지 못했거나 버전·아키텍처가 맞지 않음 |
| `NATIVE_TARGET_UNSUPPORTED` | 지원하지 않는 플랫폼이나 크로스 컴파일 |
| `NATIVE_BUILD_FAILED` | 컴파일이나 링크 실패. 패키지, 항목, 도구의 출력을 함께 표시 |
| `NATIVE_INPUT_CHANGED` | path 패키지의 입력이 빌드 중에 바뀜 |
| `NATIVE_INPUT_OUTSIDE_PACKAGE` | 허용되지 않은 위치의 헤더를 읽음 |
| `NATIVE_NAME_CONFLICT` | 라이브러리 파일 이름 충돌 |

선언의 오류는 다른 매니페스트 오류처럼 파일과 줄을 표시한다.

### 보안

Avocet은 셸을 거치지 않고 인자 배열로 컴파일러와 링커를 실행한다. 의존성 해석과 업데이트가 패키지 코드를 실행하지 않는다는 RFC-0024의 규칙도 유지한다.

이 기능은 샌드박스가 아니다. 생성한 라이브러리는 프로그램과 같은 권한으로 실행된다. `build-info.json`의 해시는 손상과 실수로 인한 변경을 찾기 위한 것이며, 해시까지 함께 바꾸는 공격은 막지 못한다.

### 구현 순서

| 단계 | 범위 | 완료 조건 |
| --- | --- | --- |
| 1 | 매니페스트, Windows·Linux C 공유 라이브러리, 캐시와 원자적 게시, `build`·`run`·`test`, 작업 공간 캐시 | `terminal` 자체의 `build`·`test`와, 이를 Git 의존성으로 쓰는 앱의 `build`·`run`·`test`가 두 플랫폼에서 성공 |
| 2 | 정적 라이브러리 | [미해결 질문](#unresolved-questions)의 JIT·CRT 규칙 결정 |
| 3 | C++, macOS | C++ 런타임 링크 규칙 결정 |

1단계의 항목은 함께 배포한다. 캐시 검증이나 원자적 게시 없이 먼저 활성화하지 않는다. 구현할 때는 매니페스트 표준의 영문·한국어판과 관련 설계 문서를 같은 변경에서 고친다.

## Compatibility

- `[[native.build]]`가 없는 패키지의 동작은 바뀌지 않는다.
- 이전 Avocet은 이 표를 `unsupported section`으로 거부한다. 이 기능을 쓰는 패키지는 필요한 최소 Avocet 버전을 문서에 밝혀야 한다. 이미 lock된 이전 커밋은 `pkg update` 전까지 계속 사용된다.
- lock 형식은 바뀌지 않는다. 새 항목은 매니페스트 직렬화와 declaration fingerprint에 포함한다. 항목이 없으면 직렬화 결과가 같으므로 기존 fingerprint도 유지된다.
- `terminal`은 `native/lib`를 가리키는 `lib-dirs`와 `runtime-files`, 그리고 `[native]`·`[native.windows]`의 `libs`를 제거해야 한다. 존재하지 않는 `lib-dirs`는 계속 오류다.
- `terminal`의 `build.bat`는 `/MT`를 쓴다. 이 기능으로 옮기면 `/MD`로 바뀌어 DLL에 Visual C++ 재배포 가능 패키지가 필요하지만, Avocet 실행 파일에도 이미 필요하다.
- 스냅샷 안에서 `build.bat`를 실행하라는 안내는 제거한다. 이미 산출물이 생긴 스냅샷은 지우고 다시 받아야 한다.

## Alternatives

| 대안 | 채택하지 않은 이유 |
| --- | --- |
| 플랫폼별 바이너리를 Git에 커밋 | 현재도 가능하며 계속 지원한다. 저장소가 커지고 소스와 바이너리의 일치를 확인하기 어렵다. |
| 무결성 검사에서 `.gitignore`나 `native/lib` 제외 | 검증하지 않은 라이브러리가 연결되고 실행될 수 있다. |
| `build.bat`, `build.sh`, `build.rs` 방식의 스크립트 | 의존성이 빌드 중 임의 코드를 실행하고, 입력을 알 수 없어 캐시를 신뢰하기 어렵다. |
| CMake, Make, Meson 연동 | 추가 도구가 필요하고 스크립트와 같은 문제가 있다. |
| Avocet에 C 컴파일러 포함 | 설치는 쉬워지지만 배포 크기와 유지 비용이 크고 시스템 SDK가 여전히 필요하다. |
| Windows에서 `/MT` 사용 | DLL만 보면 배포가 쉽지만 Avocet 실행 파일은 여전히 동적 런타임이 필요하다. 라이브러리마다 별도의 힙과 런타임 상태도 생긴다. |
| 라이브러리 패키지의 `build`에서 C 빌드 생략 | 빨라지지만 패키지 작성자가 C 오류를 늦게 발견하고, `build`의 의미가 패키지 종류에 따라 달라진다. |
| `vcvarsall.bat` 실행 후 환경 읽기 | 셸 실행과 출력 해석이 필요하고 느리다. |
| 처음부터 정적 라이브러리와 C++ 지원 | JIT, CRT, C++ 런타임 규칙이 더 필요하지만 `terminal` 문제 해결에는 필요하지 않다. |

## Unresolved Questions

승인 전에 결정할 질문은 없다. 다음은 후속 단계에서 정한다.

1. JIT는 정적 라이브러리를 읽을 수 없다. `static` 항목을 `test`에서는 공유 라이브러리로도 빌드할 것인가?
2. 정적 라이브러리의 CRT 설정과 `libs`를 최종 링크에 어떻게 전파할 것인가?
3. 매니페스트에 최소 Avocet 버전을 선언하는 키를 둘 것인가?
4. 사용 중인 산출물을 피해 캐시를 정리하는 명령을 둘 것인가?

범용 빌드 스크립트, 외부 빌드 시스템, 소스 생성기, 크로스 컴파일, 원격 캐시, 빌드 샌드박스는 별도의 RFC에서 다룬다.

## Verification

Windows MSVC와 Linux GNU에서 다음을 자동 테스트로 확인한다.

| 항목 | 기대 결과 |
| --- | --- |
| Git·path 의존성 | `build`, `run`, `test` 성공. 소스 디렉터리는 변하지 않음 |
| Debug·Release | Cranelift와 LLVM에서 같은 실행 결과 |
| 시스템 라이브러리 | `user32`가 필요한 DLL을 링크하고 실행 |
| 라이브러리 패키지 `build` | C 소스를 빌드하고 오류를 보고. 아카이브에는 Avocet 오브젝트만 포함 |
| 일반 PowerShell, `cmd`, Git Bash | `INCLUDE`·`LIB` 없이 MSVC와 SDK를 찾아 빌드 |
| 여러 Visual Studio와 SDK, 불완전한 SDK | 규칙대로 선택하고 불완전한 SDK는 건너뜀 |
| 영어가 아닌 Visual Studio | 의존 헤더를 같은 방식으로 기록 |
| Windows C 런타임 | Debug·Release DLL 모두 `VCRUNTIME140.dll`에 의존하고 디버그 런타임에는 의존하지 않음 |
| 입력이 같은 재빌드 | 컴파일러를 실행하지 않음 |
| 소스, 직접·간접 헤더, 옵션, 도구 변경 | 네이티브 라이브러리와 작업 공간 산출물 갱신 |
| 먼저 검색되는 헤더 추가 | 캐시를 재사용하지 않음 |
| 동시 빌드, 강제 종료 | 불완전한 산출물을 사용하지 않음 |
| 산출물 손상 | 감지하고 다시 빌드 |
| 스냅샷 변조 | `SOURCE_INTEGRITY` 유지 |
| `pkg update` | 이전·새 커밋의 산출물 공존 |
| 패키지 밖 헤더, 이름 충돌, 미지원 대상, 도구 없음 | 해당 오류 보고 |
| `cpp`, `static` | 지원하지 않는다는 오류 |
| `check`, `doc`, LSP, MCP, `--emit-obj` | 컴파일러를 실행하지 않음 |
| 실행 파일과 공유 라이브러리를 다른 디렉터리로 이동 | 실행 성공 |
| 기존 `[native]` 패키지 | [`ffi_native_dependencies_e2e.rs`](../../crates/avocet-cli/tests/ffi_native_dependencies_e2e.rs) 통과 |

마지막으로 `terminal`을 실제 Git 의존성으로 쓰는 `todo` 앱을 두 플랫폼에서 빌드하고 실행한다.

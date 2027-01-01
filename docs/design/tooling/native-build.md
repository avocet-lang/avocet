---
title: 패키지 C 소스의 네이티브 빌드
id: DESIGN-TOOL-006
type: design
status: active
implementation: partial
since: v0.1.8
last-reviewed: 2026-12-31
related: [RFC-0024, RFC-0029, ADR-0027, DESIGN-TOOL-001, DESIGN-TOOL-005, DESIGN-RT-001]
---

# 패키지 C 소스의 네이티브 빌드

## Overview

의존 그래프의 `[[native.build]]` 항목을 공유 라이브러리로 만들어 AOT 링크, `run`, JIT 테스트에 전달한다. 의존성 해석과 작업 공간 빌드 캐시 확인 사이에서 동작한다.

```text
의존성 해석·스냅샷 검증
  → 선언 선택·검증
  → 도구 체인 탐색
  → 네이티브 캐시 확인 → (없으면) 컴파일·링크·게시
  → 작업 공간 빌드 캐시 확인
  → Avocet 컴파일·링크 또는 JIT
```

매니페스트 키, 명령별 동작, 오류 코드, 호환성은 [RFC-0029](../../rfcs/0029-native-build-support.md)가 정했고, 지금의 계약은 [매니페스트 표준](../../spec/package-manifest.ko.md#6-nativebuild)과 [CLI 레퍼런스](../../reference/cli.md#네이티브-빌드)에 있다. 이 문서는 내부 구조와 알고리즘을 정한다.

## Goals and Non-goals

- Git과 path 패키지를 같은 절차로 빌드한다.
- 입력이 같으면 컴파일러를 실행하지 않는다.
- 동시 실행과 강제 종료가 불완전한 산출물을 남겨도 사용하지 않는다.
- 정적 라이브러리, macOS, 크로스 컴파일, 외부 라이브러리의 탐색과 내려받기, 코드 생성, 이전 결과의 보존은 대상이 아니다.

## Invariants

1. 패키지 소스 디렉터리에 쓰지 않는다. 컴파일러의 출력 경로와 작업 디렉터리는 모두 `staging/` 아래다.
2. CLI의 `build`, `run`, `test`만 네이티브 빌드를 시작한다. `avocet-pkg`, LSP, MCP에는 컴파일러를 실행하는 코드가 없다.
3. `native_plan`은 파일을 만들지 않는 조회다.
4. 공유 잠금을 쥔 채 전체 키, 의존 헤더, 산출물 해시를 확인하고 사용한다. 배타 잠금을 쥔 명령만 결과를 바꾸며, 파일은 덮어쓰지 않고 이름 변경으로 교체한다.
5. 빌드 키와 실제 컴파일러 호출은 같은 `ToolInvocation` 값에서 만든다. 키에 없는 옵션이나 환경 변수를 전달하지 않는다.
6. 생성한 라이브러리는 절대 경로로만 연결하고 읽는다.
7. 네이티브 빌드 중에는 workspace lock을 잡지 않는다.
8. 네이티브 결과가 바뀌면 작업 공간 빌드 캐시도 빗나간다.
9. Cranelift와 LLVM은 같은 `BuiltLibrary` 목록을 받는다.

## Data Structures

### 구성 요소

| 위치 | 책임 |
| --- | --- |
| `avocet-pkg`의 `native/build.rs` | `[[native.build]]` 파싱, 직렬화, 플랫폼 선택, 경로와 파일 이름 검증 |
| `avocet-codegen-cranelift`의 `msvc.rs` | MSVC와 Windows SDK 탐색. 정적 아카이브에 쓰는 `lib.exe`도 이 모듈이 찾는다. |
| `avocet-cli`의 `native_build.rs` | 키 계산, 컴파일러 실행. 하위 모듈 `tools.rs`(도구와 명령행), `headers.rs`(의존 헤더), `cache.rs`(확인과 게시) |
| `FfiLinkOptions` | 생성한 라이브러리를 링커와 JIT에 전달 |

도구 탐색을 링커가 있는 크레이트에 두는 이유는 `lib.exe` 탐색과 규칙이 갈라지지 않게 하기 위해서다. 실행 코드를 CLI에 두어 불변조건 2를 크레이트 경계로 지킨다.

### 주요 타입

```rust
// avocet-pkg: 매니페스트에 적힌 값
pub struct NativeBuildSpec {
    pub name: String,
    pub language: NativeLanguage,   // C, Cpp
    pub kind: NativeLibraryKind,    // Shared
    pub sources: Vec<String>,
    pub include_dirs: Vec<String>,
    pub defines: Vec<String>,
    pub standard: NativeStandard,   // C11, C17, Cpp17, Cpp20
    pub libs: Vec<String>,
    pub platforms: Vec<TargetOs>,   // 비어 있으면 모든 플랫폼
}

// avocet-pkg: 대상 플랫폼에 적용되고 경로를 검증한 항목
pub struct NativeBuildUnit {
    pub package: String,
    pub source_id: NativeSourceId,  // Git { url, rev } 또는 Path { root }
    pub package_root: PathBuf,
    pub confined: bool,             // 작업 공간 구성원이 아니면 true
    pub sources: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    pub spec: NativeBuildSpec,
}

// 링커와 JIT가 받는 결과
pub struct BuiltLibrary {
    pub package: String,
    pub name: String,
    pub link_path: PathBuf,         // Windows: .lib, Linux: .so
    pub runtime_path: PathBuf,      // Windows: .dll, Linux: .so
    pub result_key: String,
    pub digest: String,             // 두 파일을 포함한 SHA-256
}
```

`NativeSpec`은 `builds: Vec<NativeBuildSpec>`을, `NativePlan`은 `built: Vec<BuiltLibrary>`를 갖는다. `FfiLinkOptions::built`는 이름과 두 경로만 담은 `NativeLibraryFiles`의 목록이다. 코드 생성 크레이트가 `avocet-pkg`에 의존하지 않기 때문이다. 항목이 없는 매니페스트의 직렬화 결과는 이 기능이 없을 때와 같다.

### 디스크 배치

```text
<작업 공간 루트>/.avocet/build/native/
├── locks/<트리플>-<프로필>.lock
├── staging/<트리플>-<프로필>/<번호>/
│   ├── work/                  도구의 작업 디렉터리와 중간 파일
│   └── old/                   교체한 이전 파일
└── <패키지>/<트리플>-<프로필>/
    ├── <이름>.build-info.json
    └── 산출물
```

한 패키지의 여러 라이브러리는 같은 디렉터리를 쓴다. 의존 그래프 안에서 산출물의 파일 이름은 겹치지 않는다. 경로에 트리플이 있으므로 한 작업 공간을 Windows와 WSL에서 함께 써도 결과가 섞이지 않는다.

RFC-0029가 승인될 때의 배치는 경로에 빌드 키와 결과 키를 넣었다. 배포 전에 지금의 배치로 바꿨다.

| 기준 | 해시가 있는 경로 | 지금의 배치 |
| --- | --- | --- |
| 경로 | 어느 결과가 최신인지 알아보기 어렵다. | 항상 같으므로 디버거와 배포 스크립트에 적을 수 있다. |
| 디스크 | C 소스를 고칠 때마다 쌓인다. | 라이브러리마다 마지막 결과 하나다. |
| 이전 입력으로 되돌리기 | 재사용한다. | 다시 컴파일한다. |
| 동시 실행 | 다른 결과를 만드는 명령은 서로 기다리지 않는다. | 결과를 바꾸는 명령은 그 결과를 쓰는 명령을 기다린다. |

결과가 최신인지 확인하는 방법은 같다. 키를 경로 대신 기록 파일에서 비교할 뿐이다.

`<이름>.build-info.json`은 다음을 담는다.

| 필드 | 내용 |
| --- | --- |
| `format` | 캐시 형식 번호. 처음은 1 |
| `build_key`, `result_key` | 전체 SHA-256 |
| `package`, `name`, `source` | 진단에 쓰는 식별 정보 |
| `tools` | 컴파일러와 링커의 경로와 버전 |
| `package_headers` | 경로와 내용 SHA-256 |
| `system_headers` | 절대 경로, 크기, 수정 시각 |
| `artifacts` | 파일 이름, 역할(`runtime`, `import`, `symbols`), SHA-256 |

패키지 헤더 경로는 패키지 안이면 루트 기준 상대 경로, 밖이면 절대 경로다.

## Algorithms

### 선언 선택과 검증

1. 파서는 모르는 키, 필수 키 누락, 잘못된 이름과 매크로를 줄 번호와 함께 거부한다. `static`은 미지원 오류로 구분한다. 키의 순서는 자유이므로 언어와 `sources`, `standard`가 맞는지는 항목을 다 읽은 뒤 확인한다.
2. 대상 플랫폼에 적용되는 항목을 의존하는 패키지가 앞에 오는 순서로 모은다.
3. 항목이 있으면 대상이 지원하는 호스트인지 확인한다. 항목이 없으면 도구 체인도 찾지 않는다.
4. 기존 `[native]`와 같은 경로 해석 함수로 소스와 `include-dirs`를 확인한다.
5. 생성할 파일 이름을 서로, 그리고 `runtime-files`와 비교한다. Windows에서는 대소문자를 구분하지 않는다.

`check`는 호스트 플랫폼을 기준으로 이 절차의 1, 2, 4, 5번만 수행한다.

### 도구 체인

탐색 규칙과 컴파일 옵션은 [RFC-0029](../../rfcs/0029-native-build-support.md#도구-체인)가 정한다. 탐색 결과는 다음을 갖는다.

- 언어마다 컴파일러와 링커의 절대 경로, 크기, 수정 시각, 버전
- 자식 프로세스에 줄 환경 변수
- 시스템 헤더 디렉터리 목록

MSVC의 버전은 도구 디렉터리의 버전 번호다. `cl.exe`를 실행하지 않으므로 캐시에 적중한 빌드는 컴파일러 프로세스를 시작하지 않는다. 최소 버전도 이 번호로 확인한다. GNU에서는 `--version`과 `-dumpmachine`, 링커의 `--version`의 첫 줄을 그대로 키에 쓴다. 대상 아키텍처가 호스트와 다르면 `NATIVE_TOOLCHAIN_UNAVAILABLE`이다. 탐색은 명령마다 한 번 한다.

항목이 쓰는 언어의 컴파일러만 찾는다. 항목의 언어는 `language`와 각 소스의 확장자로 정한다. MSVC는 한 `cl.exe`가 두 언어를 맡고, GNU는 C에 `AVOCET_CC`나 `cc`, C++에 `AVOCET_CXX`나 `c++`를 쓴다. 링크는 `language`의 컴파일러가 맡으므로 C++ 라이브러리에는 C++ 런타임이 자동으로 연결된다. 키에는 그 항목이 쓰는 도구만 넣어, C++ 항목이 생겨도 C 라이브러리는 다시 빌드하지 않는다.

RFC에 없는 세부는 다음과 같이 정했다.

| 항목 | 결정 | 이유 |
| --- | --- | --- |
| MSVC 소스 인코딩 | `/utf-8`을 붙인다. | 붙이지 않으면 빌드하는 PC의 코드 페이지로 읽어 결과가 달라진다. |
| MSVC의 C++ 옵션 | `/TP /EHsc /permissive- /Zc:__cplusplus`를 붙인다. | 예외, 표준을 벗어난 코드의 거부, `__cplusplus`의 값이 GCC·Clang과 같아진다. |
| MSVC의 C++20 | Visual Studio 2019 16.11(도구 14.29.30133)보다 오래되면 `NATIVE_TOOLCHAIN_UNAVAILABLE`로 거부한다. | 이전 `cl`은 모르는 `/std` 값을 경고만 하고 C++14로 컴파일한다. |
| Windows 링크 | `cl /LD` 대신 `link.exe /DLL`을 직접 실행한다. | 링커도 정해진 절대 경로와 인자로만 실행한다. |
| Windows Debug 정보 | `/DEBUG`로 `.pdb`를 만들어 캐시에 함께 게시한다. 실행 파일 옆에는 복사하지 않는다. | `/Z7`의 디버그 정보는 오브젝트에만 있어 링크할 때 버려진다. |
| 추가로 제거하는 변수 | `CPLUS_INCLUDE_PATH`, `LD_RUN_PATH`, `DEPENDENCIES_OUTPUT`, `SUNPRO_DEPENDENCIES`, `CCC_OVERRIDE_OPTIONS` | 산출물이나 의존 파일을 바꾼다. |
| 유지하는 변수 | `GCC_EXEC_PREFIX`, `COMPILER_PATH`. 값을 키에 넣는다. | GCC가 자기 구성 요소를 찾는 데 필요하다. |

`ToolInvocation`은 프로그램, 인자, 환경, 작업 디렉터리로 이루어진다. 부모 환경을 물려받되 RFC가 정한 변수를 제거하고, Windows에서는 `INCLUDE`와 `LIB`를 탐색 결과로 바꾼다. 셸은 쓰지 않는다.

### 키

SHA-256에 각 필드를 `길이 + 바이트`로 넣어 경계가 모호하지 않게 한다. 목록은 개수를 먼저 넣는다.

빌드 키의 입력 순서는 다음과 같다.

1. 도메인 문자열 `AVOCET-NATIVE-BUILD`와 형식 번호
2. `source_id`와 항목의 정규화한 직렬화
3. 각 소스의 경로와 내용 해시. 순서는 선언 순서
4. 소스가 있는 디렉터리와 `include-dirs`의 하위 파일 경로를 바이트 순으로 정렬한 목록
5. 대상 트리플, 프로필
6. 항목이 쓰는 언어의 도구 식별 정보와 모든 `ToolInvocation`. 출력은 작업 디렉터리 기준의 상대 경로이므로 `staging/`의 위치는 키에 들어가지 않는다.

4번은 `.git`, `.avocet`, `target`을 제외한다. 파일 내용이 아니라 이름만 넣는다. 읽은 헤더의 내용은 결과 키가 맡는다.

결과 키는 빌드 키와 정렬한 `package_headers`, `system_headers`로 계산한다.

### 캐시 확인

`probe(빌드 키)`는 다음을 모두 만족할 때만 게시된 라이브러리를 돌려준다. 아니면 이유를 구분하지 않고 다시 빌드한다.

1. `<이름>.build-info.json`을 해석할 수 있고 형식 번호와 전체 빌드 키가 같다.
2. 기록한 모든 헤더의 해시 또는 크기·수정 시각이 현재 파일과 같다.
3. 모든 산출물이 있고 해시가 같다.

### 빌드와 게시

1. 공유 잠금을 얻고 모든 항목을 `probe`한다. 모두 적중하면 잠금과 함께 결과를 돌려준다.
2. 공유 잠금을 놓고 배타 잠금을 얻어 항목마다 다시 `probe`한다. 기다리는 동안 다른 프로세스가 만들었을 수 있다. 빗나간 항목만 3~9번으로 빌드한다. 끝나면 배타 잠금을 놓고 1번으로 돌아간다. 두 잠금 사이에 다른 프로세스가 결과를 바꿨을 수 있기 때문이다.
3. 이 대상과 프로필의 `staging/`에 남은 디렉터리를 지우고 새로 만든다. 배타 잠금을 쥐고 있으므로 남은 것은 끝난 프로세스의 것이다.
4. 소스를 하나씩 `<순번>.obj` 또는 `<순번>.o`로 컴파일하고 의존 헤더를 모은다.
5. 의존 헤더를 정규화해 패키지 헤더와 시스템 헤더로 나눈다. 어느 쪽도 아니고 `confined`이면 `NATIVE_INPUT_OUTSIDE_PACKAGE`로 실패한다. 구성원 패키지면 절대 경로의 패키지 헤더로 기록한다.
6. 공유 라이브러리를 링크한다. Windows에서 import library가 없으면 내보낸 심볼이 없다는 오류를 낸다.
7. 빌드 키를 다시 계산하고 패키지 헤더의 크기와 수정 시각을 컴파일 전에 기록한 값과 비교한다. 소스나 `include-dirs`의 디렉터리 밖에 있어 미리 기록하지 못한 헤더는 빌드 시작 이후에 수정됐는지 확인한다. 하나라도 바뀌었으면 게시하지 않는다. path 패키지는 `NATIVE_INPUT_CHANGED`, Git 패키지는 `SOURCE_INTEGRITY`다.
8. 산출물과 새 기록을 `work/`에서 sync한다.
9. 이전 기록과 산출물을 차례로 `old/`로 옮기고, 새 산출물과 새 기록을 차례로 결과 경로로 옮긴다. 기록이 먼저 없어지고 마지막에 생기므로, 중간에 끝난 교체는 1번에서 빗나간다.

실패하면 자신의 `staging/` 디렉터리를 지운다. 강제 종료로 남은 디렉터리와, Windows에서 프로그램이 읽고 있어 지우지 못한 이전 DLL은 다음에 라이브러리를 빌드할 때 지운다. 잠금은 `avocet-pkg`의 workspace lock이 쓰는 운영체제 파일 잠금을 재사용한다.

#### 잠금

잠금은 라이브러리마다가 아니라 대상과 프로필마다 하나다. 라이브러리마다 두면 두 명령이 서로가 쥔 라이브러리를 기다리는 교착이 생길 수 있다.

| 명령 | 공유 잠금을 놓는 때 |
| --- | --- |
| `build`(실행 패키지), `run` | 라이브러리를 실행 파일 옆에 복사한 뒤. 그 뒤에는 복사본만 쓴다. |
| `build`(라이브러리 패키지), `test` | 프로세스가 끝날 때. JIT가 결과 경로의 파일을 읽은 채 실행한다. |

1초 안에 잠금을 얻지 못하면 기다린다는 안내를 표준 오류로 한 번 출력하고 계속 기다린다.

항목은 순서대로 빌드한다. 병렬 빌드는 측정으로 필요가 확인될 때 추가한다.

### 의존 헤더

| 도구 | 방법 |
| --- | --- |
| MSVC | `/sourceDependencies <파일>`이 쓰는 JSON의 `Data.Includes` |
| GCC, Clang | `-MD -MF <파일>`의 규칙에서 대상과 소스를 뺀 경로. `\` 줄 연결과 이스케이프한 공백, `$$`를 해석 |

시스템 헤더 디렉터리는 항목이 쓰는 언어마다 구해 합친다. GNU의 C++ 표준 헤더는 C 컴파일러의 검색 목록에 없기 때문이다.

의존 파일이 없거나 해석할 수 없으면 빌드를 실패로 처리한다. 추적하지 못한 산출물을 게시하지 않기 위해서다.

## Interfaces and Contracts

### 작업 공간 빌드

네이티브 빌드는 `workspace_build_cache`보다 먼저 실행한다. `BuiltLibrary` 목록을 `NativePlan`에 넣어 [작업 공간 빌드 캐시](workspace-build-cache.md)와 컴파일에 같은 값을 전달하며, 컴파일 중에 계획을 다시 만들어 이 목록을 잃지 않게 한다. 각 항목의 `result_key`와 `digest`를 입력 지문에 넣고 지문의 형식 문자열을 올린다.

`runtime_path`는 `runtime_files`와 같은 복사 절차를 거친다. 복사는 임시 파일에 쓴 뒤 이름을 바꾸므로, 이전 라이브러리를 읽은 채 실행 중인 Linux 프로그램의 파일을 덮어쓰지 않는다. 라이브러리 패키지는 복사하지 않고 경로를 출력한다. 복사한 뒤에는 계획의 `runtime_path`를 복사본으로 바꾸므로 `run`이 시작한 프로그램의 검색 경로에 캐시 디렉터리가 들어가지 않는다.

### 링크와 JIT

- 헤더에서 추론한 라이브러리 이름이 같은 패키지의 `BuiltLibrary::name`과 같으면 그 import의 `link`를 비운다. `[native] libs`가 추론한 이름을 대체하는 현재 위치에서 함께 처리한다.
- 링커는 `link_path`를 일반 입력 파일로 받는다. `-L`이나 `-l`로 바꾸지 않는다.
- `built`가 비어 있지 않으면 Linux 실행 파일에 `$ORIGIN` rpath를 넣는다.
- JIT는 `runtime_path`를 먼저 읽고 심볼을 찾는다. 읽지 못하면 이름 검색으로 대신하지 않고 실패한다.
- 명령행의 `-l`이 있어도 `built`는 항상 링크한다.

## Error Handling and Edge Cases

- 컴파일과 링크 오류는 `NATIVE_BUILD_FAILED` 뒤에 패키지, 항목 이름, 도구의 표준 출력과 표준 오류를 붙인다. MSVC는 오류를 표준 출력에 쓰므로 둘 다 필요하다. UTF-8이 아닌 출력은 Windows에서 시스템 코드 페이지로 해석한다. 한국어 Visual Studio의 메시지도 읽을 수 있다.
- 성공한 빌드의 컴파일러 경고는 표준 오류로 보여 준다. 캐시에 적중하면 다시 출력하지 않는다. `run --error-format ai-json`은 표준 오류의 첫 줄이 보고서여야 하므로 C 경고와 잠금 안내를 출력하지 않는다.
- 서로 다른 디렉터리에 이름이 같은 소스가 있어도 순번 때문에 오브젝트가 충돌하지 않는다.
- 잠금을 쥐지 않은 프로그램이 캐시의 DLL을 읽고 있어도 이름을 바꿀 수 있어 교체를 막지 않는다. 그 프로그램은 옮겨진 이전 파일을 계속 쓴다. 실행 파일 옆의 DLL을 바꾸지 못하면 기존 복사 오류로 끝난다.
- Windows 경로는 구분자와 대소문자를 정규화해 비교하지만, 진단에는 원래 경로를 보여 준다.
- `.avocet/build/native/`를 지우면 다음 빌드가 모두 다시 만든다.

## Backend-specific Considerations

네이티브 빌드는 백엔드를 구분하지 않는다. Debug와 Release는 C 최적화 옵션만 다르다. WASM 대상은 이 절차 전체를 건너뛴다.

## Performance Considerations

- 적중한 빌드도 소스와 패키지 헤더를 해시하고 시스템 헤더의 메타데이터를 확인한다. `windows.h`를 쓰는 `terminal`은 의존 헤더가 132개였다(MSVC 14.52, SDK 10.0.26100.0).
- `[[native.build]]`가 없는 작업 공간에는 도구 탐색이나 파일 검사를 추가하지 않는다.
- `terminal`의 라이브러리 하나를 최적화하지 않은 개발용 `avocet`으로 잰 시간이다. Release로 만든 `avocet`의 측정과 보고서는 [0.1.8-w22](../../roadmap/schedule-0.1.8.md#018-w22--terminal-이전과-릴리스-검증-pkg-10)에 남아 있다.

| 플랫폼 | 처음 빌드 | 적중 |
| --- | --- | --- |
| Windows 11, MSVC 14.52, SDK 10.0.26100 | 415 ms | 66 ms |
| Linux(WSL), GCC 13.3 | 257 ms | 11 ms |

## Testing and Verification

완료 기준은 [RFC-0029의 검증 표](../../rfcs/0029-native-build-support.md#verification)다. 이전·새 커밋의 산출물이 공존하는지 대신, 새 커밋의 산출물로 교체되는지를 확인한다.

| 확인하는 내용 | 테스트 |
| --- | --- |
| 파싱, 직렬화 왕복, 기존 직렬화 유지, 플랫폼 선택, 경로와 이름 충돌 | [`native.rs`](../../../crates/avocet-pkg/src/native.rs)의 단위 테스트 |
| 여러 버전의 MSVC와 SDK, 불완전한 SDK, 개발자 환경, 없는 도구 | [`msvc.rs`](../../../crates/avocet-codegen-cranelift/src/msvc.rs)의 단위 테스트 |
| 키의 변화, 간접 헤더와 먼저 검색되는 헤더, 패키지 밖 헤더, 손상, 빌드 중 입력 변경, 교체를 포함한 단계별 강제 종료, 여러 프로세스, 사용 중인 라이브러리의 교체 대기, 옵션 변수 제거, 도구 출력, 의존 파일 해석, C++와 C를 섞은 라이브러리, C++ 표준, 공유 C++ 런타임 | [`native_build/tests.rs`](../../../crates/avocet-cli/src/native_build/tests.rs) |
| Git·path 패키지의 `build`·`run`·`test`, 두 프로필, 다른 디렉터리로 옮긴 실행, 라이브러리 패키지, 작업 공간 캐시, 다른 C·C++ 컴파일러, C++ 패키지, 동시 실행, 스냅샷 불변, 이름 충돌, 미지원 대상, 컴파일러를 쓰지 않는 명령 | [`native_build_e2e.rs`](../../../crates/avocet-cli/tests/native_build_e2e.rs) |
| 기존 `[native]` 패키지 | [`ffi_native_dependencies_e2e.rs`](../../../crates/avocet-cli/tests/ffi_native_dependencies_e2e.rs) |

도구 체인이 없는 컴퓨터에서는 C 소스를 빌드하는 테스트를 건너뛴다. `AVOCET_TEST_REQUIRE_NATIVE=1`이면 건너뛰지 않고 실패한다.

## Implementation Status

RFC-0029의 1단계와 3단계의 C++를 구현했다. Windows x86-64(MSVC 14.52)와 Linux x86-64(GCC 13.3)에서 위 테스트가 통과했고, `native_build/tests.rs`는 Linux의 Clang에서도 통과했다. macOS의 `NATIVE_TARGET_UNSUPPORTED`는 CI에서 확인했다. 다음은 아직 확인하지 않았다.

- 배포한 `terminal`을 Git 의존성으로 쓰는 `todo`의 실행([0.1.8-w22](../../roadmap/schedule-0.1.8.md#018-w22--terminal-이전과-릴리스-검증-pkg-10))
- ARM64 Windows와 Linux 호스트
- C++20을 지원하지 않는 이전 MSVC에서의 실제 거부. 버전 비교만 단위 테스트로 확인했다.

주요 코드는 다음과 같다.

- [`native/build.rs`](../../../crates/avocet-pkg/src/native/build.rs): `NativeBuildSpec`, `native_builds`
- [`native_build.rs`](../../../crates/avocet-cli/src/native_build.rs): `build_native_libraries`, `check_target`
- [`main.rs`](../../../crates/avocet-cli/src/main.rs): `resolve_native_plan`, `workspace_build_cache`, `copy_runtime_files`
- [`msvc.rs`](../../../crates/avocet-codegen-cranelift/src/msvc.rs): `find_msvc_toolchain`, `find_msvc_lib_exe`
- [`linker.rs`](../../../crates/avocet-codegen-cranelift/src/linker.rs), [`jit/symbols.rs`](../../../crates/avocet-codegen-cranelift/src/jit/symbols.rs): 만든 라이브러리의 링크와 로드

## Known Limitations

- 외부 라이브러리를 찾거나 내려받지 않고, 빌드 중에 코드를 생성하지 않으며, 파일마다 다른 옵션을 줄 수 없다. CMake로 여러 라이브러리를 묶는 `gui`는 아직 이 방식으로 옮길 수 없다.
- 작업 공간 구성원이 아닌 패키지는 도구 체인의 기본 검색 목록에 없는 시스템 헤더(예: `/usr/include/freetype2`)를 `include-dirs`로 지정할 수 없다.
- 시스템 라이브러리의 내용 변경과, 시스템 디렉터리에 새로 생겨 먼저 검색되는 헤더는 감지하지 않는다.
- 크기와 수정 시각이 같은 시스템 헤더의 내용 변경은 감지하지 않는다.
- 파일 목록이 키에 들어가므로 C 소스와 같은 디렉터리에 관련 없는 파일을 추가해도 다시 빌드한다.
- 라이브러리마다 마지막 결과만 남긴다. 이전 소스로 되돌리거나 버전이 다른 두 브랜치를 오가면 다시 컴파일한다.
- 테스트가 끝나지 않으면, C 소스가 바뀐 다른 명령이 계속 기다린다.
- 선언에서 뺀 패키지나 라이브러리의 결과는 자동으로 지우지 않는다.

## Related Documents

[RFC-0029](../../rfcs/0029-native-build-support.md) · [ADR-0027](../../adr/0027-declarative-native-builds.md) · [ADR-0035](../../adr/0035-cpp-in-native-builds.md) · [패키지 관리자](package-manager.md) · [작업 공간 빌드 캐시](workspace-build-cache.md) · [FFI](../runtime/ffi.md) · [매니페스트 표준](../../spec/package-manifest.ko.md)

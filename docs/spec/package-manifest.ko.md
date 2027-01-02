# `Avocet.toml` 매니페스트 표준

이 문서는 Avocet 패키지와 작업 공간의 매니페스트인 `Avocet.toml`의 모든 표와 키를 정의한다. 값 타입, 기본값, 경로 해석, 패키지 간 설정 병합, 매니페스트 오류를 다룬다. 영문판은 [`manifest.md`](package-manifest.md)다. `Avocet.lock`은 이 표준의 범위 밖이며 형식이 바뀌지 않는다.

## 1. 파일 형식

`Avocet.toml`은 TOML 1.0의 부분집합이다.

- 표 `[name]`과 `[native.windows]`, `[dependencies.json]` 같은 점 표기 표.
- 표 배열은 `[[native.build]]`만 쓸 수 있다. 머리글마다 새 항목이 시작된다.
- `key = value`. 값은 큰따옴표 기본 문자열(`"text"`, 이스케이프 `\"`, `\\`, `\n`, `\r`, `\t`), 문자열 배열(`["a", "b"]`, 여러 줄과 끝 쉼표 허용), 인라인 표(`{ path = "../ui" }`, 의존성에만 사용) 중 하나다.
- 문자열 밖의 `#`은 주석을 시작한다.

정수, 불리언, 리터럴 문자열(`'...'`), 그 밖의 표 배열, 표 밖의 최상위 키는 표준에 없으며 거부한다.

매니페스트는 `[package]`나 `[workspace]` 중 하나 이상을 정의한다. `[dependencies]`, `[native]`, `[[native.build]]`를 더 둘 수 있다. 그 밖의 표는 오류다.

## 2. `[package]`

| 키 | 타입 | 기본값 | 의미 |
| :--- | :--- | :--- | :--- |
| `name` | 문자열 | 필수 | 패키지 이름. `std`와 `std.`으로 시작하는 이름은 표준 라이브러리가 쓰므로 거부한다. 다른 패키지는 이 이름으로 의존한다. 모듈 이름은 `-`를 `_`로 바꾼 패키지 이름이다. 한 의존 그래프의 두 패키지가 같은 모듈 이름이 되면 오류다. |
| `version` | 문자열 | `"0.1.0"` | 패키지 버전. `Avocet.lock`에 기록한다. |
| `edition` | 문자열 | `"2026"` | 언어 판. |
| `entry` | 문자열 | `src/main.avo`, 없으면 `src/lib.avo` | 매니페스트 디렉터리 기준의 진입 파일. 파일이 있어야 한다. |
| `exports` | 문자열 배열 | `[]` | 다른 패키지가 `use`할 수 있는 하위 모듈. 진입 파일 디렉터리 기준의 모듈 경로로 쓴다(`"amounts"`는 `src/amounts.avo`, `"geo.shapes"`는 `src/geo/shapes.avo`). 각 마디는 문자나 `_`로 시작하고 문자·숫자·`_`로 이어진다. |

```toml
[package]
name = "pricing"
version = "0.2.0"
entry = "src/lib.avo"
exports = ["amounts", "geo.shapes"]
```

## 3. `[workspace]`

| 키 | 타입 | 기본값 | 의미 |
| :--- | :--- | :--- | :--- |
| `members` | 문자열 배열 | `[]` | 매니페스트 디렉터리 기준의 구성원 패키지 디렉터리. 각 디렉터리에 `[package]`가 있는 `Avocet.toml`이 있어야 한다. |
| `default-member` | 문자열 | 없음 | `--package` 없이 `build`·`run`이 쓰는 구성원. 디렉터리나 패키지 이름으로 쓴다. `default_member`도 같은 뜻으로 받는다. |

`[workspace]`와 `[package]`를 함께 둔 매니페스트는 루트 디렉터리 자체도 구성원으로 만든다. `check`와 `test`는 모든 구성원을 다룬다. 구성원의 의존성은 해석하지만 구성원은 아니다.

```toml
[workspace]
members = ["ui", "counter"]
default-member = "counter"
```

## 4. `[dependencies]`

각 키는 의존 패키지 이름이다. 값은 버전 문자열이나 인라인 표다. `[dependencies.<name>]`은 같은 키를 갖는 인라인 표와 같다.

| 키 | 타입 | 의미 |
| :--- | :--- | :--- |
| `path` | 문자열 | 선언한 매니페스트 디렉터리 기준의 패키지 디렉터리. |
| `git` | 문자열 | Git 저장소 URL. 버전 태그가 가리키는 커밋을 패키지로 쓴다. 캐시에 저장하는 위치는 이 표준의 범위 밖이다. |
| `tag` | 문자열 | `git` 저장소의 버전 태그. 생략하면 의존성을 처음 잠글 때 가장 높은 정식 버전 태그를 고른다. |
| `version` | 문자열 | 버전 요구. 버전만 있는 의존성은 중앙 레지스트리용으로 예약되어 있으며, 레지스트리를 사용할 수 있게 될 때까지 거부한다. |

의존성에는 `path`나 `git`이 필요하다. 의존 패키지의 매니페스트는 키와 같은 패키지 이름을 선언해야 한다.

버전 태그는 `MAJOR.MINOR.PATCH` 또는 `MAJOR.MINOR.PATCH-시험판`이며 앞에 `v`를 붙일 수 있다(`v1.2.0`, `0.1.4`, `v0.1.5-rc.1`). 시험판에는 ASCII 영문 소문자, 숫자, `-`, `.`을 쓴다. 버전 순서는 [Semantic Versioning 2.0.0](https://semver.org/)을 따른다. 그 밖의 `tag`는 오류다. 시험판은 `tag`에 적었을 때만 선택한다. 가장 높은 버전에 `v1.2.0`과 `1.2.0` 태그가 모두 있으면 `tag`로 하나를 지정해야 한다.

`Avocet.lock`은 선택한 태그와 커밋을 기록하고, 이후의 빌드는 태그가 옮겨져도 그 커밋을 쓴다. 태그의 버전이 그 커밋의 `[package].version`과 다르면 경고한다. `branch`와 `rev` 키는 오류다.

```toml
[package]
name = "app"

[dependencies]
ui = { path = "../ui" }
json = { git = "https://example.com/json.git", tag = "v1.2.0" }

[dependencies.geo]
path = "vendor/geo"
```

## 5. `[native]`

`[native]`는 패키지의 `use c` import가 필요로 하는 네이티브 라이브러리를 기술한다. 빌드는 해석된 의존 그래프에 있는 모든 패키지의 `[native]` 설정을 모으므로, 애플리케이션은 직접·전이 의존성의 설정을 다시 적지 않는다. 이 설정은 이미 있는 라이브러리를 가리킨다. C 소스로 라이브러리를 만들려면 [`[[native.build]]`](#6-nativebuild)를 쓴다.

### 5.1 키

| 키 | 타입 | 기본값 | 의미 |
| :--- | :--- | :--- | :--- |
| `libs` | 문자열 배열 | 설정 안 함 | `-l`처럼 이름으로 쓰는 링크 라이브러리(`"sqlite3"`는 Windows에서 `sqlite3.lib`, `libsqlite3.dll.a` 또는 `libsqlite3.a`, 그 밖에서는 `libsqlite3.so`·`.dylib`·`.a`). 이름에는 경로 구분자가 없고 비어 있지 않다. `[]`를 포함해 설정하면, 이 패키지의 `use c` 헤더가 뜻하는 라이브러리(`sqlite3.h`이면 `sqlite3`)를 대체한다. |
| `lib-dirs` | 문자열 배열 | `[]` | 링커가 탐색하는 디렉터리. `run`, `test`, JIT도 여기서 라이브러리를 읽는다. |
| `include-dirs` | 문자열 배열 | `[]` | `use c "header.h"`를 가져오는 파일의 디렉터리 다음에 탐색하는 디렉터리. `check`, 언어 서버, MCP 서버도 사용한다. |
| `runtime-files` | 문자열 배열 | `[]` | `build`가 산출물 옆에 복사하는 파일(가져오기 라이브러리에 대응하는 DLL 등). `run`과 `test`는 이 파일이 있는 디렉터리에서도 라이브러리를 읽는다. |

키는 하이픈으로 쓴다. `lib_dirs` 같은 밑줄 표기는 오류다.

### 5.2 플랫폼 표

`[native.windows]`, `[native.linux]`, `[native.macos]`는 같은 키를 받는다. 빌드는 `[native]`와 호스트가 아닌 **빌드 대상** 플랫폼의 표를 쓴다.

| 대상 트리플에 포함된 문자열 | 표 |
| :--- | :--- |
| `windows` | `[native.windows]` |
| `linux` | `[native.linux]` |
| `apple`, `darwin`, `macos` | `[native.macos]` |
| 그 밖 | 없음: `[native]`만 사용 |

`check --target <TRIPLE>`과 `build --target <TRIPLE>`은 지정한 타깃을 따르며, `--target`을 생략한 `check`와 `test`, `run`의 대상은 호스트다. 다른 플랫폼 이름은 오류다.

### 5.3 병합

한 패키지 안에서 각 목록은 `[native]` 항목 다음에 플랫폼 표 항목을 이어 붙인다. 다시 나오는 항목은 버리고 처음 위치를 남긴다. `libs`는 두 표 중 하나라도 설정하면 설정한 것으로 본다.

### 5.4 경로

`lib-dirs`, `include-dirs`, `runtime-files`의 경로는 현재 디렉터리나 작업 공간 루트가 아니라 그 경로를 선언한 매니페스트의 디렉터리를 기준으로 해석한다. `/`는 모든 플랫폼에서 쓸 수 있고 절대 경로도 허용한다.

작업 공간 구성원이 아닌 패키지(`path`·`git` 의존성)는 자신의 디렉터리 밖을 가리킬 수 없다. `..`를 해석한 뒤 모든 경로가 패키지 디렉터리 안에 있어야 하며, 그렇지 않으면 빌드가 실패한다. 작업 공간 구성원과 루트 패키지는 시스템 디렉터리를 포함해 어디든 가리킬 수 있다.

빌드 대상 플랫폼의 `lib-dirs`·`include-dirs` 항목은 존재하는 디렉터리, `runtime-files` 항목은 존재하는 파일이어야 한다. 다른 플랫폼 표의 항목은 검사하지 않는다.

### 5.5 전파와 순서

빌드는 직접·전이 의존성을 포함한 해석된 그래프의 모든 패키지에서 병합된 설정을 모은다. 각 목록은 정적 링커가 요구하는 순서에 따라, 의존하는 패키지를 의존 대상보다 앞에 둔다. 여러 패키지에서 반복되는 항목은 처음 위치를 남긴다.

명령행 옵션은 매니페스트 설정 뒤에 붙는다.

- `-L DIR`과 `-I DIR`은 `lib-dirs`와 `include-dirs` 뒤에 붙는다.
- `-l NAME`은 `libs` 뒤에 붙고, 모든 패키지의 헤더가 뜻하는 라이브러리를 대체한다.
- 명령행 항목이 매니페스트 항목과 같으면 명령행 위치가 우선한다. 매니페스트 쪽 항목을 버린다.

두 패키지의 `runtime-files`에 파일 이름이 같은 항목이 있으면 내용도 같아야 한다. 다르면 `build`가 두 패키지 이름을 밝히고 실패한다.

### 5.6 실행 시

- `build`는 모든 `runtime-files` 항목을 산출물 디렉터리에 복사한다. Linux와 macOS에서는 실행 파일이 자신의 디렉터리(`$ORIGIN`, `@executable_path`)에서도 라이브러리를 찾는다.
- `run`은 `lib-dirs`와 `runtime-files` 디렉터리를 `PATH`(Windows), `LD_LIBRARY_PATH`(Linux), `DYLD_LIBRARY_PATH`(macOS)에 더해 프로그램을 시작한다.
- `test`와 그 밖의 JIT 실행은 같은 디렉터리에서 라이브러리를 읽는다. Windows에서는 읽은 DLL이 의존하는 라이브러리를 그 DLL의 디렉터리에서도 찾는다.

### 5.7 네이티브 링크가 없는 대상

`wasm32-wasip2`에는 네이티브 링크가 없다. `[native]`는 적용되지 않고, `use c` import는 기존처럼 타깃 진단을 보고한다.

### 5.8 예

헤더, 가져오기 라이브러리, DLL을 함께 배포하는 바인딩 패키지:

```toml
[package]
name = "mathx-sys"
exports = ["raw"]

[native]
libs = ["mathx"]
include-dirs = ["include"]
lib-dirs = ["lib"]

[native.windows]
runtime-files = ["bin/mathx.dll"]

[native.linux]
runtime-files = ["lib/libmathx.so"]

[native.macos]
runtime-files = ["lib/libmathx.dylib"]
```

시스템 라이브러리 이름만 지정하는 패키지:

```toml
[package]
name = "zlib-sys"

[native]
libs = ["z"]

[native.windows]
libs = ["zlib"]
```

Windows에서 `libs`는 `["z", "zlib"]`이다. 플랫폼 표 항목은 뒤에 이어 붙기 때문이다. 플랫폼마다 다른 이름을 쓰려면 `libs`를 플랫폼 표에만 둔다.

`mathx-sys`를 감싼 패키지에 의존하는 애플리케이션은 자신의 `[native]`가 필요 없다.

```toml
[package]
name = "calc"

[dependencies]
mathx = { path = "../mathx" }
```

## 6. `[[native.build]]`

`[[native.build]]` 항목 하나는 Avocet이 패키지의 C 또는 C++ 소스로 만드는 공유 라이브러리 하나다. `build`, `run`, `test`는 해석된 의존 그래프에 있는 모든 패키지의 항목을 빌드해 링크하거나 읽는다. 패키지는 실행할 명령, 컴파일러, 컴파일러 옵션을 지정할 수 없다. 같은 매니페스트에 `[package]`가 있어야 한다.

### 6.1 키

| 키 | 타입 | 기본값 | 의미 |
| :--- | :--- | :--- | :--- |
| `name` | 문자열 | 필수 | 라이브러리 이름. ASCII 영문자나 `_`로 시작하고 ASCII 영문자, 숫자, `_`, `-`로 이어진다. 파일 이름은 Windows에서 `<name>.dll`, Linux에서 `lib<name>.so`다. |
| `language` | 문자열 | 필수 | `"c"` 또는 `"cpp"`. |
| `kind` | 문자열 | 필수 | `"shared"`. `"static"`은 아직 지원하지 않는다. |
| `sources` | 문자열 배열 | 필수 | 컴파일할 파일. 하나 이상 적는다. `.c`를 쓰며, `language = "cpp"`이면 `.cpp`, `.cc`, `.cxx`도 쓴다. `.c` 파일은 항상 C로 컴파일한다. `*.c` 같은 패턴은 지원하지 않으며 같은 파일을 두 번 적을 수 없다. |
| `include-dirs` | 문자열 배열 | `[]` | 소스를 컴파일할 때 헤더를 찾는 디렉터리. |
| `defines` | 문자열 배열 | `[]` | `"NAME"` 또는 `"NAME=VALUE"` 형식의 매크로. |
| `standard` | 문자열 | `"c11"` 또는 `"c++17"` | `"c"`에는 `"c11"`이나 `"c17"`, `"cpp"`에는 `"c++17"`이나 `"c++20"`. `"cpp"` 항목의 `.c` 파일은 C11로 컴파일한다. |
| `libs` | 문자열 배열 | `[]` | 이 공유 라이브러리에 링크할 시스템 라이브러리. 이름은 비어 있지 않고, `-`나 `@`로 시작하지 않으며, `/`, `\`, `:`를 포함하지 않는다. |
| `platforms` | 문자열 배열 | 모든 플랫폼 | 항목을 적용할 대상 플랫폼(`"windows"`, `"linux"`, `"macos"`). 빈 목록과 중복은 오류다. |

한 플랫폼에 함께 적용되지 않는 항목끼리만 같은 이름을 쓸 수 있다. 플랫폼마다 설정이 다른 라이브러리는 이렇게 항목을 나누어 선언한다.

경로는 [5.4](#54-경로)를 따른다. 대상 플랫폼의 `sources` 항목은 존재하는 파일, `include-dirs` 항목은 존재하는 디렉터리여야 한다. 작업 공간 구성원이 아닌 패키지는 자기 디렉터리, 컴파일러, 시스템의 헤더만 포함할 수 있다.

### 6.2 `[native]`와의 관계

| 설정 | 용도 |
| :--- | :--- |
| `[native] include-dirs` | `use c`가 헤더를 찾는 위치 |
| `[[native.build]] include-dirs` | C와 C++ 소스가 헤더를 찾는 위치 |
| `[native] libs` | 프로그램에 링크할 라이브러리 |
| `[[native.build]] libs` | 생성하는 공유 라이브러리에 링크할 라이브러리 |

두 `include-dirs`는 서로 영향을 주지 않는다. 생성한 라이브러리는 `lib-dirs`, `runtime-files`, `[native] libs`에 다시 적지 않는다. 프로그램이 자동으로 링크하고 `build`가 실행 파일 옆에 복사한다. `use c` 헤더가 뜻하는 라이브러리 이름이 같은 패키지의 항목 이름과 같으면 생성한 라이브러리를 뜻한다. `-l`은 생성한 라이브러리를 대체하지 않는다.

의존 그래프에서 생성한 라이브러리의 파일 이름은 서로 달라야 하고, `runtime-files`의 파일 이름과도 달라야 한다. Windows에서는 대소문자를 구분하지 않고 비교한다.

### 6.3 빌드

- 소스는 Windows에서는 MSVC로, Linux에서는 GNU 도구 체인으로 빌드하며 호스트용만 만든다. 다른 대상이나 호스트에 적용되는 항목이 있으면 `build`, `run`, `test`가 `NATIVE_TARGET_UNSUPPORTED`로 실패한다. `wasm32-wasip2`에는 `[native]`처럼 적용하지 않는다.
- `build --release`는 라이브러리를 최적화한다. `test`는 `--release` 없는 `build`처럼 최적화 없이 디버그 정보를 넣어 만든다. 두 프로필 모두 `NDEBUG`를 정의하지 않는다.
- MSVC는 소스를 UTF-8로 읽는다.
- Windows 라이브러리는 `__declspec(dllexport)`를 붙인 함수를 내보낸다. 내보내는 함수가 없으면 오류다. 두 프로필 모두 동적 C 런타임(`/MD`)을 쓰므로, 프로그램을 실행할 컴퓨터에 [Visual C++ 재배포 가능 패키지](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist)가 필요하다.
- Linux에서는 라이브러리에 정의되지 않은 심볼이 있으면 링크 오류다.
- Avocet이 호출하는 함수는 C 링크를 쓴다. C++ 소스에서는 `extern "C"`로 선언하고, `use c`와 C++ 소스가 함께 읽는 헤더에서는 이를 `#ifdef __cplusplus` 안에 둔다.
- C++ 예외와 실행 중 타입 정보를 쓸 수 있다. Avocet이 호출한 함수 밖으로 예외가 나가면 동작을 정의하지 않으므로 라이브러리 안에서 잡아야 한다.
- C++ 라이브러리는 두 프로필 모두 도구 체인의 공유 C++ 런타임을 쓴다. Windows에서는 Visual C++ 재배포 가능 패키지가 설치하는 `MSVCP140.dll`이고, Linux에서는 `libstdc++.so`다. 프로그램을 실행할 컴퓨터의 `libstdc++`는 빌드한 컴퓨터의 것보다 오래되지 않아야 한다.
- `check`, `doc`, `pkg`, `build --emit-obj`, 언어 서버, MCP 서버는 컴파일러를 실행하지 않는다. `check`는 대상 플랫폼에 적용되는 항목과 그 경로의 오류를 보고한다.
- 패키지 디렉터리는 바뀌지 않는다. 산출물을 저장하는 위치는 이 표준의 범위 밖이다.

### 6.4 예

Windows에서 `user32`가 필요한 C 소스를 포함한 패키지:

```toml
[package]
name = "terminal"
entry = "src/lib.avo"

[native]
include-dirs = ["native"]

[[native.build]]
name = "terminal_native"
language = "c"
kind = "shared"
platforms = ["windows"]
sources = ["native/terminal_native.c"]
libs = ["user32"]

[[native.build]]
name = "terminal_native"
language = "c"
kind = "shared"
platforms = ["linux"]
sources = ["native/terminal_native.c"]
```

## 7. 오류

매니페스트 오류는 매니페스트와 키를 밝힌 메시지와 함께 `check`, `test`, `run`, `build`를 중단한다. 네이티브 빌드가 실패했을 때의 코드는 [CLI 레퍼런스](../reference/cli.md#네이티브-빌드)에 있다.

| 오류 | 예 |
| :--- | :--- |
| 알 수 없는 표나 키 | `[native.bsd]`, `lib_dirs = [...]`, `[package] author = "x"` |
| 잘못된 값 타입 | `libs = "z"`(배열이 아님), `name = 1` |
| `name` 누락 | `name`이 없는 `[package]` |
| `[package]`·`[workspace]` 모두 없음 | `[dependencies]`만 있는 파일 |
| `[package]` 없는 `[native]`나 `[[native.build]]` | `[workspace]`만 있는 매니페스트의 `[native]` 표 |
| 불완전하거나 중복된 `[[native.build]]` 항목 | `sources`가 없는 항목, `linux`에 적용되는 두 `"z"` 항목 |
| 지원하지 않는 `[[native.build]]` 값 | `kind = "static"`, `sources = ["src/*.c"]` |
| 언어와 맞지 않는 `[[native.build]]` 키 | `language = "c"`인 항목의 `.cpp` 소스나 `standard = "c++17"` |
| 잘못된 라이브러리 이름 | `libs = ["lib/z"]`, `libs = [""]` |
| 의존 패키지 밖의 경로 | `path`·`git` 의존성의 `lib-dirs = ["../shared"]`나 `sources = ["../z.c"]` |
| 없는 경로 | 대상 플랫폼의 `lib-dirs`나 `sources` 항목이 존재하지 않음 |
| 충돌하는 실행 파일 | 두 패키지가 내용이 다른 `mathx.dll`을 배포함 |
| 라이브러리 파일 이름 충돌(`NATIVE_NAME_CONFLICT`) | 두 패키지가 `mathx`를 빌드하거나, 한 패키지가 빌드하고 다른 패키지가 `mathx.dll`을 배포함 |

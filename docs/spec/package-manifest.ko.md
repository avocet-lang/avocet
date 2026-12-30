# `Avocet.toml` 매니페스트 표준

이 문서는 Avocet 패키지와 작업 공간의 매니페스트인 `Avocet.toml`의 모든 표와 키를 정의한다. 값 타입, 기본값, 경로 해석, 패키지 간 설정 병합, 매니페스트 오류를 다룬다. 영문판은 [`manifest.md`](package-manifest.md)다. `Avocet.lock`은 이 표준의 범위 밖이며 형식이 바뀌지 않는다.

## 1. 파일 형식

`Avocet.toml`은 TOML 1.0의 부분집합이다.

- 표 `[name]`과 `[native.windows]`, `[dependencies.json]` 같은 점 표기 표.
- `key = value`. 값은 큰따옴표 기본 문자열(`"text"`, 이스케이프 `\"`, `\\`, `\n`, `\r`, `\t`), 문자열 배열(`["a", "b"]`, 여러 줄과 끝 쉼표 허용), 인라인 표(`{ path = "../ui" }`, 의존성에만 사용) 중 하나다.
- 문자열 밖의 `#`은 주석을 시작한다.

정수, 불리언, 리터럴 문자열(`'...'`), 표 배열, 표 밖의 최상위 키는 표준에 없으며 거부한다.

매니페스트는 `[package]`나 `[workspace]` 중 하나 이상을 정의한다. `[dependencies]`와 `[native]`를 더 둘 수 있다. 그 밖의 표는 오류다.

## 2. `[package]`

| 키 | 타입 | 기본값 | 의미 |
| :--- | :--- | :--- | :--- |
| `name` | 문자열 | 필수 | 패키지 이름. 다른 패키지는 이 이름으로 의존한다. 모듈 이름은 `-`를 `_`로 바꾼 패키지 이름이다. 한 의존 그래프의 두 패키지가 같은 모듈 이름이 되면 오류다. |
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

`[native]`는 패키지의 `use c` import가 필요로 하는 네이티브 라이브러리를 기술한다. 빌드는 해석된 의존 그래프에 있는 모든 패키지의 `[native]` 설정을 모으므로, 애플리케이션은 직접·전이 의존성의 설정을 다시 적지 않는다.

### 5.1 키

| 키 | 타입 | 기본값 | 의미 |
| :--- | :--- | :--- | :--- |
| `libs` | 문자열 배열 | 설정 안 함 | `-l`처럼 이름으로 쓰는 링크 라이브러리(`"sqlite3"`는 Windows에서 `sqlite3.lib`, 그 밖에서는 `libsqlite3.so`·`.dylib`·`.a`). 이름에는 경로 구분자가 없고 비어 있지 않다. `[]`를 포함해 설정하면, 이 패키지의 `use c` 헤더가 뜻하는 라이브러리(`sqlite3.h`이면 `sqlite3`)를 대체한다. |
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

## 6. 오류

매니페스트 오류는 매니페스트와 키를 밝힌 메시지와 함께 `check`, `test`, `run`, `build`를 중단한다.

| 오류 | 예 |
| :--- | :--- |
| 알 수 없는 표나 키 | `[native.bsd]`, `lib_dirs = [...]`, `[package] author = "x"` |
| 잘못된 값 타입 | `libs = "z"`(배열이 아님), `name = 1` |
| `name` 누락 | `name`이 없는 `[package]` |
| `[package]`·`[workspace]` 모두 없음 | `[dependencies]`만 있는 파일 |
| `[package]` 없는 `[native]` | `[workspace]`만 있는 매니페스트의 `[native]` 표 |
| 잘못된 라이브러리 이름 | `libs = ["lib/z"]`, `libs = [""]` |
| 의존 패키지 밖의 경로 | `path`·`git` 의존성의 `lib-dirs = ["../shared"]` |
| 없는 경로 | 대상 플랫폼의 `lib-dirs` 항목이 존재하지 않음 |
| 충돌하는 실행 파일 | 두 패키지가 내용이 다른 `mathx.dll`을 배포함 |

# CLI 레퍼런스

0.1.1 기준이다. 설치된 버전의 설명은 `avocet <명령> --help`로 확인한다.

## 명령

| 명령 | 동작 |
| --- | --- |
| `avocet check [FILE]` | 문법, 타입, 값 의미론을 검사한다. |
| `avocet test [FILE]` | 인라인 `test` 블록을 JIT로 실행한다. 패키지의 C 소스를 Debug 프로필로 [빌드한다](#네이티브-빌드). |
| `avocet run [FILE] [-- ARGS]` | 네이티브 실행 파일을 만들어 바로 실행한다. 작업 공간이면 `build`와 같은 위치(`target/<프로필>/`)에 만들고 [빌드 캐시](../guides/avocet-build.md#작업-공간-빌드-캐시)를 함께 쓴다. |
| `avocet build [FILE]` | 실행 파일, 정적 라이브러리, 오브젝트, WASM 컴포넌트를 만든다. 패키지의 C 소스도 [빌드한다](#네이티브-빌드). |
| `avocet fmt <PATHS>...` | 소스를 표준 형식으로 고친다. |
| `avocet doc [FILE]` | API의 HTML과 `llms.txt`를 만든다. |
| `avocet spec` | 내장된 압축 명세를 출력한다. |
| `avocet pkg <하위 명령>` | 패키지를 만들고 의존성을 관리한다. |
| `avocet mcp` | AI 에이전트용 MCP 서버를 시작한다. |
| `avocet lsp` | 편집기용 언어 서버를 시작한다. |
| `avocet emit-mlir <FILE>` | 컴파일 중간 결과를 출력한다. |

`FILE`을 생략하면 현재 위치에서 찾은 `Avocet.toml`의 작업 공간을 사용한다.

## 공통 옵션

| 옵션 | 동작 |
| --- | --- |
| `--locked` | `Avocet.lock`이 없거나 해석 결과가 달라지면 실패한다. lock을 쓰지 않는다. |
| `--offline` | 네트워크를 사용하지 않는다. 잠긴 커밋의 소스가 캐시에 없거나 캐시의 파일이 바뀌었으면 실패한다. |
| `--frozen` | `--locked --offline`과 같은 동작이다. |
| `-I, --include-dir <DIR>` | `use c`의 헤더를 찾을 디렉터리. 반복할 수 있다. |
| `-l, --link <LIB>` | 링크할 네이티브 라이브러리. 헤더 이름에서 추정한 라이브러리를 대체한다. |
| `-L, --lib-dir <DIR>` | 네이티브 라이브러리를 찾을 디렉터리 |
| `--error-format <human\|ai-json>` | 진단 형식. `check`, `test`, `build`, `run`, `fmt`, `emit-mlir`에서 쓴다. |
| `--manifest-path <PATH>` | 사용할 `Avocet.toml`. `check`, `test`, `build`, `run`, `doc`과 `pkg`의 의존성 명령에서 쓴다. |
| `-p, --package <NAME>` | 작업 공간의 패키지 선택. `test`, `build`, `run`에서 쓴다. |

패키지가 쓰는 C 라이브러리는 `-I`, `-l`, `-L` 대신 매니페스트의 [`[native]`](../spec/package-manifest.ko.md#5-native)에 선언할 수 있다. C 소스로 만드는 라이브러리는 [`[[native.build]]`](../spec/package-manifest.ko.md#6-nativebuild)에 선언한다.

이 옵션은 package-resolving `check`, `build`, `run`, `test`, `doc`, `pkg tree`, `pkg lock`에 적용한다. `pkg update`, `pkg add`, `pkg remove`와는 함께 사용할 수 없다. `--locked`만 사용하면 잠긴 커밋을 가져올 수 있지만 lock을 갱신하지 않는다. `--offline`만 사용하면 cache source로 선언 변경을 반영해 lock을 쓸 수 있다.

## 진단 출력

`check`, `build`, `run`, `test`는 단일 파일과 작업 공간, 처음 빌드와 [캐시 적중](../guides/avocet-build.md#작업-공간-빌드-캐시)에서 같은 진단을 보고한다. 경고만 있으면 성공이다. AI-JSON의 `status`는 `ok`이고 종료 코드는 0이다(`run`은 프로그램의 종료 코드). 결정의 이유는 [ADR-0022](../adr/0022-build-and-run-diagnostic-reports.md)에 있다.

| 상황 | 사람용 | AI-JSON |
| --- | --- | --- |
| 컴파일 오류(모든 명령) | 표준 출력에 경고와 오류, 종료 코드 1 | 표준 출력에 보고서 하나, 종료 코드 1 |
| `check` 성공 | 표준 출력에 경고와 요약 | 표준 출력에 보고서 하나 |
| `build` 성공 | 표준 출력에 경고, 그 뒤 결과 줄 | 표준 출력에 경고를 담은 보고서 하나 |
| `run` 성공 | 경고가 있으면 실행 전에 표준 오류로 | 실행 전에 표준 오류의 첫 줄에 한 줄짜리 보고서 하나(경고가 없어도) |
| `test` | [`avocet test`](../guides/avocet-test.md) | [`avocet test`](../guides/avocet-test.md#ai-json-출력) |

`run`의 표준 출력에는 프로그램 출력만 나온다. 종료 코드 2의 `error: ...` 메시지는 형식과 관계없이 표준 오류의 한 줄이다.

진단의 소스 경로는 Windows에서도 `/`로 구분한다. 사람용과 AI-JSON 모두 같다.

## build와 run

Windows 네이티브 빌드에는 MSVC 링커, Windows SDK와 Avocet 정적 런타임이 필요하다. 배포 패키지를 사용할 때 Rust는 필요하지 않다. 설치와 런타임 경로는 [설치 안내](../guides/installation.md)를 따른다.

호스트 네이티브 빌드의 `--verbose`는 선택한 런타임 경로·출처·프로필 대체 여부를 표준 오류에 출력한다. Windows에서는 런타임 탐색과 링커의 도구 탐색·응답 파일·프로세스·정리 시간도 따로 표시한다.

| 옵션 | 명령 | 동작 |
| --- | --- | --- |
| `--release` | 둘 다 | 호스트 네이티브 실행 파일을 LLVM `-O3`로 빌드한다. LLVM 도구가 없거나 하강할 수 없는 함수가 있으면 기본값으로 오류(종료 코드 2)로 실패한다([ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md)). |
| `--allow-cranelift-fallback` | 둘 다 | `--release` 빌드에서 LLVM 도구가 없거나 미지원 함수가 있을 때 경고와 함께 Cranelift로 부분·전체 전환하는 동작을 명시적으로 허용한다. |
| `--verbose` | 둘 다 | Release에서 Cranelift로 남거나 실패한 함수를 원인별 요약 대신 모두 나열하고, 빌드·실행 단계별 처리 시간(`run`은 종료 코드 포함)을 표준 오류로 출력한다. Release `build`의 요약에 MLIR 분석 통계(`MLIR->LLVM`)를 추가한다. [Release 빌드](../guides/avocet-build.md), [단계별 시간 측정](../guides/avocet-build.md#단계별-시간-측정) |
| `--fat` | 둘 다 | GPU 커널을 포함하고, 쓸 수 없으면 CPU로 실행한다. |
| `--strict-gpu` | 둘 다 | GPU 커널을 포함하고, 디스패치에 실패하면 오류로 알린다. |
| `-o, --output <PATH>` | `build` | 출력 경로 |
| `--target <TRIPLE>` | `check`, `build` | 대상 플랫폼. `check`에 `wasm32-wasip2`를 주면 빌드 전에 WASI·WASM 미지원 구문을 `E4017`로 진단하고, 네이티브 교차 타깃을 주면 해당 `[native.<platform>]` 설정을 검사한다. [지원 타깃](target-support.md) |
| `--emit-obj` | `build` | 링크하지 않고 오브젝트만 만든다. |
| `--emit-llvm-ir <PATH>` | `build` | LLVM이 컴파일한 함수의 IR을 저장한다. |
| `--emit-wit <PATH>` | `build` | WASM 컴포넌트의 WIT를 저장한다. |

## 네이티브 빌드

매니페스트의 [`[[native.build]]`](../spec/package-manifest.ko.md#6-nativebuild)에 선언한 C와 C++ 소스를 명령마다 다음과 같이 처리한다. 의존 그래프에서 대상 플랫폼에 적용되는 모든 항목이 대상이다.

| 명령 | C와 C++ 소스 |
| --- | --- |
| `build`(실행 패키지), `run` | 선택한 프로필로 빌드해 프로그램에 링크하고, 공유 라이브러리를 실행 파일 옆에 복사한다. |
| `build`(라이브러리 패키지) | 선택한 프로필로 빌드하고 결과 줄 아래의 `native` 줄에 라이브러리의 이름, 패키지, 경로를 출력한다. 정적 아카이브에는 넣지 않는다. |
| `test` | Debug 프로필로 빌드하고 JIT가 읽는다. |
| `build --emit-obj`, `check` | 빌드하지 않고 선언과 경로를 검사한다. |
| `doc`, `pkg`, `lsp`, `mcp`, WASM 대상 | 빌드하지 않는다. |

입력이 같으면 이전 결과를 다시 쓴다. `--offline`, `--locked`, `--frozen`에서도 빌드한다. `build --verbose`와 `run --verbose`는 사용한 도구와, 항목마다 새로 빌드했는지 재사용했는지를 표준 오류로 출력한다. 컴파일러의 경고는 빌드할 때 표준 오류로 나오며, 재사용할 때는 나오지 않는다. `run --error-format ai-json`에서도 나오지 않는다.

라이브러리마다 마지막 결과 하나만 보관한다. 다른 명령이 쓰고 있는 결과를 바꿔야 하면, 그 명령이 끝날 때까지 기다리며 표준 오류로 알린다.

다음 오류는 종료 코드 2로 끝난다.

| 코드 | 원인 |
| --- | --- |
| `NATIVE_TOOLCHAIN_UNAVAILABLE` | 컴파일러, 링커, Windows SDK가 없거나 버전이나 아키텍처가 맞지 않는다. |
| `NATIVE_TARGET_UNSUPPORTED` | 항목이 호스트가 아닌 대상이나 macOS에 적용된다. |
| `NATIVE_BUILD_FAILED` | 컴파일이나 링크에 실패했다. 도구의 출력을 함께 보여 준다. |
| `NATIVE_INPUT_CHANGED` | 빌드하는 동안 소스나 헤더가 바뀌었다. 다시 실행한다. |
| `NATIVE_INPUT_OUTSIDE_PACKAGE` | 의존 패키지가 자기 디렉터리 밖의 헤더를 포함했다. |
| `NATIVE_NAME_CONFLICT` | 라이브러리 파일 이름이 다른 라이브러리나 `runtime-files`와 같다. |

필요한 도구와 배포 방법은 [빌드 가이드](../guides/avocet-build.md#c-소스-빌드)에 있다.

## check, test, fmt, doc

| 옵션 | 명령 | 동작 |
| --- | --- | --- |
| `--dump-mir` | `check` | 검사를 통과한 프로그램의 MIR을 출력한다. |
| `--filter <TEXT>` | `test` | 이름에 텍스트가 들어 있는 테스트만 실행한다. |
| `--check` | `fmt` | 파일을 바꾸지 않고 형식만 검사한다. |
| `--stdout` | `fmt` | 파일 대신 표준 출력에 쓴다. |
| `-o, --output <DIR>` | `doc` | 출력 디렉터리. 기본값은 `target/doc` |
| `--stdlib` | `doc` | 표준 라이브러리 문서를 만든다. |

## pkg

| 명령 | 동작 |
| --- | --- |
| `pkg init [DIR] [--name <NAME>] [--lib]` | 새 패키지를 만든다. |
| `pkg add <NAME> --path <PATH>` | 로컬 의존성을 추가한다. |
| `pkg remove <NAME>` | 직접 의존성을 제거한다. |
| `pkg update [NAME...] [--dry-run]` | `tag`를 적지 않은 Git 의존성을 가장 높은 정식 버전 태그로 갱신한다. 이름을 지정하면 그 패키지만 갱신하고, 옮겨진 태그의 새 커밋도 받아들인다. |
| `pkg add <NAME> --git <URL> [--tag <태그>]` | Git 의존성을 추가한다. `--tag`를 생략하면 가장 높은 정식 버전 태그를 고른다. |
| `pkg add <NAME> --registry <DIR> --version <버전>` | [로컬 레지스트리](local-package-registry.md)의 의존성을 추가한다. |
| `pkg lock [--check] [--verify-sources]` | `Avocet.lock`을 만들거나 검사한다. `--check`는 네트워크 없이 검사하고 `--verify-sources`는 cache snapshot을 검증한다. |
| `pkg tree` | 의존성 트리를 출력한다. |
| `pkg publish --registry <DIR>` | 로컬 레지스트리에 패키지를 등록한다. |

## mcp와 lsp

두 서버의 Git 의존성 진단과 복구 방법은 [패키지 안내](../guides/avocet-pkg.md#잠금-파일이-바뀌는-시점)를 따른다. 분석은 오프라인 읽기 전용으로 수행한다.

| 옵션 | 명령 | 동작 |
| --- | --- | --- |
| `--transport <stdio\|http>` | `mcp` | 전송 방식. 기본값은 `stdio` |
| `--bind <ADDR>` | `mcp` | HTTP 주소. 기본값은 `127.0.0.1:8765` |
| `--workspace <DIR>` | 둘 다 | 시작할 때 색인할 디렉터리 |

## emit-mlir

컴파일러 개발용 명령이다. 출력은 호환성 보장 대상이 아니다.

| 옵션 | 출력 |
| --- | --- |
| `--pretty`, `--lower-scf`, `--lower-linalg` | 해당 단계의 MLIR |
| `--simd <avx512\|avx2\|neon\|rvv\|host>` | 벡터화한 MLIR |
| `--emit-llvm-dialect`, `--emit-llvm` | LLVM 다이얼렉트, LLVM IR |
| `--wasm`, `--emit-wit` | WASM용 하강, WIT |
| `--gpu` | 커널을 분리한 호스트와 디바이스 MLIR |
| `--emit-ptx`, `--emit-nvvm`, `--emit-spirv`, `--emit-msl` `<PATH>` | GPU 커널 파일 |
| `--target <TRIPLE>` | 출력할 IR의 대상 플랫폼 |
| `--verify` | 설치된 `mlir-opt`로 결과를 검증 |
| `-o, --output <PATH>` | 출력 파일 |

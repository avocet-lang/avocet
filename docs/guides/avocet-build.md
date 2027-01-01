# `avocet build` 사용 안내

`avocet build`는 Avocet 프로그램을 독립 실행 파일, 정적 라이브러리 아카이브, 링크하지 않은 오브젝트 파일, 또는 WASM 컴포넌트로 만듭니다. 이 문서는 출력 위치, 빌드 프로필, 타깃 선택, 네이티브 라이브러리, 캐시를 설명합니다. 옵션 목록은 [CLI 레퍼런스](../reference/cli.md#build와-run)에 있습니다. 만든 즉시 실행하려면 `avocet run`을 씁니다.

## 기본 사용법

```sh
avocet build hello.avo                 # 단일 파일 → hello.exe(Windows) / hello
avocet build                           # 현재 위치의 패키지 또는 작업 공간
avocet build --release                 # LLVM -O3 최적화
avocet build -p server                 # 작업 공간에서 진입 패키지 선택
avocet build hello.avo -o dist/hello   # 출력 경로 지정
```

```text
$ avocet build hello.avo
Built [debug] hello
  object: 13688 bytes, linked by cc (staticlib)
  time:   448.34 ms (frontend 0.42 ms, native check 0.41 ms, code generation 9.32 ms, link 438.15 ms)
```

첫 줄은 프로필과 출력 경로입니다. 다음 줄들은 항목별로 나뉩니다.

| 항목 | 내용 |
| --- | --- |
| `packages` | 작업 공간 빌드의 패키지 수 |
| `object` | 오브젝트 크기와 사용한 링커(또는 정적 라이브러리 아카이버). Linux에서 `AVOCET_CC`를 지정하지 않았고 `ld.lld`가 있으면 `cc + lld`로 링크합니다. Windows에서는 `lld-link`가 있으면 `LLVM lld-link`, 없으면 `MSVC link.exe`로 링크합니다. |
| `time` | 전체 빌드 시간과 프런트엔드, 네이티브 검사, 코드 생성, 링크(또는 아카이브) 시간 |
| `LLVM -O3` | Release의 LLVM 컴파일 결과 |
| `MLIR->LLVM` | `--release --verbose`에서만 출력하는 MLIR 분석 통계. 빌드 결과에는 영향이 없다. |
| `backend` | `--allow-cranelift-fallback` 또는 교차·오브젝트·GPU 경로로 Release가 전체를 Cranelift로 빌드했을 때 `Cranelift fallback` |

### 단계별 시간 측정

`--verbose`를 주면 빌드가 끝난 뒤 단계별 처리 시간을 표준 오류로 출력합니다. `avocet run --verbose`는 실행 시간(`execute`)과 프로그램 종료 코드(`exit code: ...`)까지 표준 오류로 출력합니다.

```text
$ avocet build hello.avo --release --verbose
...
profile (wall clock):
  frontend                      0.35 ms    0.1%
    load and parse              0.02 ms    0.0%
    HIR                         0.11 ms    0.0%
    MIR                         0.21 ms    0.0%
  native check                  0.34 ms    0.1%
  codegen                     499.02 ms   99.8%
    MLIR analysis               0.64 ms    0.1%
    LLVM selection             18.83 ms    3.8%
      prepare MIR               0.02 ms    0.0%
      select functions          0.11 ms    0.0%
      find LLVM compiler       18.69 ms    3.7%
    objects and link          479.49 ms   95.9%
      LLVM IR                   0.16 ms    0.0%
      clang                    19.95 ms    4.0%
      link                    449.96 ms   90.0%
  total                       499.78 ms
```

들여쓰기는 단계의 포함 관계를, 백분율은 전체 시간 대비 비율을 나타냅니다. 같은 단계가 여러 번 실행되면(작업 공간의 모듈별 `LLVM IR` 등) 한 줄로 합치고 `LLVM IR (x20)`처럼 횟수를 붙입니다. 작업 공간 Release는 모듈들의 `clang`을 병렬로 실행하므로 `clang`은 한 줄로 전체 경과 시간을 보입니다. 작업 공간 빌드에는 `build cache`(캐시 확인), `resolve packages`, `copy runtime files`, `write build cache` 단계가 추가됩니다.

## 준비 사항

- 네이티브 실행 파일을 링크하려면 Avocet 런타임과 시스템 링커가 필요합니다. Windows는 MSVC 빌드 도구, Linux와 macOS는 C 컴파일러(`cc`)를 씁니다. 설치는 [설치 가이드](installation.md)를 봅니다.
- 패키지에 C 소스가 있으면 Windows는 Visual Studio 2019 16.8 이상과 Windows SDK, Linux는 GCC나 Clang이 필요합니다. [C 소스 빌드](#c-소스-빌드)를 봅니다.
- `--release`에는 LLVM의 `clang` 또는 `llc`가 필요합니다. `PATH`에 없으면 `AVOCET_LLVM_CLANG`로 경로를 지정합니다. CLI가 `mlir` 기능 없이 빌드되었다면 Release 최적화를 쓸 수 없습니다.
- 다른 OS나 아키텍처용 실행 파일을 링크하려면 그 타깃의 교차 링커가 필요합니다.

도구 경로를 바꾸는 환경 변수는 [환경 변수 레퍼런스](../reference/environment-variables.md)에 있습니다.

## 무엇을 빌드하는가

### 입력

| 입력 | 빌드 대상 |
| --- | --- |
| `.avo` 파일 | 그 파일이 진입 모듈인 프로그램. `use`로 가져오는 형제 모듈 파일을 함께 컴파일한다. |
| 인자 없음, 디렉터리, `Avocet.toml`, `--manifest-path` | 해당 작업 공간의 진입 패키지와 그 의존성 |

진입 모듈에 `fn main()`이 있으면 실행 파일로 빌드하고, 매니페스트 패키지의 진입 모듈에 `fn main()`이 없으면 라이브러리 패키지로 판단해 정적 라이브러리 아카이브(`.lib`/`.a`)로 빌드합니다. 라이브러리 패키지도 Debug에서는 Cranelift AOT로, `--release`에서는 LLVM `-O3`(기본값: 미지원 시 실패, `--allow-cranelift-fallback` 지정 시 미지원 함수만 Cranelift)로 전체 모듈을 컴파일하고 객체 캐시를 갱신합니다. 테스트 블록은 포함하지 않으며, `avocet run`은 실행 진입점 `fn main()`이 있는 패키지만 실행합니다.

### 작업 공간의 진입 패키지

작업 공간에 실행 패키지가 여러 개일 수 있으므로 다음 순서로 하나를 고릅니다.

1. `-p, --package <NAME>`으로 지정한 패키지
2. 루트 매니페스트 `[workspace]`의 `default-member`
3. `fn main()`이 있는 구성원이 하나뿐이면 그 구성원
4. 구성원이 하나뿐이면 그 구성원

정할 수 없으면 후보 이름과 함께 `--package`나 `default-member`를 지정하라는 오류로 끝납니다. `default-member` 작성법은 [매니페스트 표준](../spec/package-manifest.ko.md#3-workspace)에 있습니다.

작업 공간 빌드는 의존성을 해석하므로 `Avocet.lock`을 갱신하고 Git 의존성을 체크아웃할 수 있습니다. [잠금 파일이 바뀌는 시점](avocet-pkg.md#잠금-파일이-바뀌는-시점)

## 출력 위치

`-o, --output`을 주지 않으면 다음 경로에 만듭니다.

| 대상 | 기본 출력 |
| --- | --- |
| 단일 파일 | 소스 옆 `<파일 이름>[.exe]` |
| 작업 공간(실행 패키지) | `<루트>/target/debug/<패키지>[.exe]`, `--release`이면 `target/release/` |
| 작업 공간(라이브러리 패키지) | `<루트>/target/debug/<패키지>.lib`(Windows) 또는 `lib<패키지>.a`(Unix), `--release`이면 `target/release/` |
| `--emit-obj` | 위 경로에서 확장자만 `.obj`(Windows) 또는 `.o` |
| 단일 파일 WASM | 소스 옆 `<파일 이름>.wasm` |
| 작업 공간 WASM | `<루트>/target/wasm32-wasip2/<패키지>.wasm` |

Windows에서는 실행 파일 옆에 디버그 정보 `.pdb`도 생깁니다. 작업 공간 빌드는 캐시 표시 파일 `<출력>.avocet-cache`를 함께 씁니다.

## Debug와 Release

| | Debug(기본) | Release(`--release`) |
| --- | --- | --- |
| 코드 생성 | Cranelift AOT | LLVM `-O3` (기본값: 미지원 시 실패, `--allow-cranelift-fallback`으로 혼합·대체 허용) |
| 컴파일 속도 | 빠름 | 느림 |
| 실행 속도 | 기본 | 최적화됨 |
| 작업 공간 기본 출력 | `target/debug/` | `target/release/` |

두 프로필은 같은 언어 의미론을 지켜야 하며, 출력과 런타임 진단이 같아야 합니다. 비교 기준은 [백엔드 일치 기준](../quality/backend-parity.md)에 있습니다.

```text
$ avocet build --release
Built [release] ...\target\release\checkout.exe
  packages:   2
  object:     ...
  time:       ...
  LLVM -O3:   C:\Program Files\LLVM\bin\clang.exe, cfg-bce=0/0, llvm-modules=2/2, llvm-fns=3/3
```

매우 큰 함수가 있으면 `W7001` 경고가 나옵니다. LLVM 최적화 시간은 함수 길이보다 빠르게 늘어나므로 함수를 나누면 Release 빌드가 빨라집니다. 최적화 수준은 자동으로 낮추지 않습니다.

`LLVM -O3` 줄의 `llvm-fns=3/3`은 전체 함수 중 LLVM이 컴파일한 함수의 수입니다. 호스트 네이티브 실행 파일 `--release` 빌드에서 LLVM 도구를 찾지 못하거나 하강할 수 없는 함수가 하나라도 있으면 기본값으로 오류(종료 코드 2)로 실패하며 실행 파일을 쓰지 않습니다([ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md)). 오류 메시지는 함수마다 LLVM이 처음 만난 미지원 연산이나 타입을 원인으로 묶어, 원인별 함수 수와 함수 이름을 최대 세 개까지 보여 줍니다. 메서드는 receiver와 관계없이 이름으로(`method '.chars'`), 타입은 매개변수·반환값·지역 값 어디에 나와도 한 원인으로, C 함수 호출은 하나로 묶입니다.

```text
error: AOT build failed: LLVM Release cannot lower 2 of 3 functions:
  2  operation 'avocet.str_interp': rows, paragraphs
  = note: pass --verbose to list every function with its reason
  = help: pass `--allow-cranelift-fallback` to compile unsupported functions with Cranelift, or omit `--release` for a Debug build
```

`--verbose`를 주면 원인마다 모든 함수를 `'<함수>' (<이유>)` 형식으로 한 줄씩 나열합니다. `--allow-cranelift-fallback`을 함께 주면 실패 대신 같은 목록을 경고(`warning: LLVM Release leaves ...`)로 출력하고 지원 함수는 LLVM, 미지원 함수는 Cranelift로 컴파일해 링크합니다.

### Cranelift로 대체되는 경우

호스트 네이티브 실행 파일 `--release`에서 다음 조건은 기본값으로 실패(종료 코드 2)하며, `--allow-cranelift-fallback`을 지정한 경우에만 경고(`warning: LLVM Release unavailable: ...; falling back to Cranelift`)와 `backend: Cranelift fallback` 줄을 출력하고 Cranelift로 빌드합니다.

- `clang`이나 `llc`를 찾지 못함(`AVOCET_LLVM_CLANG` 또는 `PATH`에 LLVM/Clang 설치 필요)
- CLI가 `mlir` 기능 없이 빌드됨
- LLVM으로 하강할 수 없는 함수가 하나 이상 있음(일부 혼합 또는 전체 미지원)

반면 다음 경로는 설계상 Cranelift 백엔드 계약을 사용하므로 `--allow-cranelift-fallback` 없이도 기존처럼 Cranelift 경로로 빌드합니다.

- `--target`으로 비호스트 네이티브 교차 타깃을 명시함
- `--emit-obj`로 링크하지 않은 오브젝트만 만듦
- `--fat` 또는 `--strict-gpu`로 GPU 커널을 포함함

작업 공간 빌드 캐시는 `--allow-cranelift-fallback` 여부를 지문에 포함하므로, 폴백으로 캐시된 바이너리가 이후 엄격한 `--release` 빌드에 재사용되지 않습니다.

### LLVM IR 저장

```sh
avocet build app.avo --release --emit-llvm-ir app.ll
```

LLVM이 컴파일한 함수의 IR을 파일로 저장합니다. 작업 공간이면 모듈마다 `; ---- module <이름> ----` 구분선이 들어갑니다. `--release` 없이 쓰거나 Release가 Cranelift로 대체되면 실행 파일은 Cranelift로 만들고, 저장하는 IR은 분석용 IR입니다. `--emit-llvm-ir`을 주면 작업 공간 빌드 캐시를 쓰지 않습니다.

## 타깃 선택

`--target`을 생략하거나 `native`, `host`, `auto`를 주면 현재 컴퓨터용으로 빌드합니다. 지원 타깃과 기능은 [지원 타깃](../reference/target-support.md)에 있습니다.

### 다른 네이티브 타깃

```sh
avocet build app.avo --target aarch64-unknown-linux-gnu -o app-arm64
avocet build app.avo --target x86_64-unknown-linux-gnu --emit-obj
```

- `x86_64`, `arm64`, `riscv64` 같은 짧은 이름도 받으며 정식 트리플로 바꿉니다.
- 링크에는 그 타깃의 교차 링커(예: `x86_64-linux-gnu-gcc`)가 `PATH`에 있어야 합니다. 없으면 기계어 생성 후 실패하며, `--emit-obj`로 오브젝트만 만들어 다른 환경에서 링크할 수 있습니다.
- 명시한 네이티브 타깃은 Cranelift로 컴파일합니다.

### WASM 컴포넌트

```sh
avocet build app.avo --target wasm32-wasip2
avocet build app.avo --target wasm32-wasip2 --emit-wit app.wit
```

```text
Built [wasm32-wasip2] app.wasm
  binary:           1971 bytes core .wasm, 18758 bytes component
  wit:              app.wit
  exports:          1
  reference counts: nonatomic_rc=0, elided_atomics=0
  time:             18.19 ms
```

- 코어 모듈 `app.wasm`과 WASI 0.2 컴포넌트 `app.component.wasm`을 만듭니다. `--emit-wit`을 주면 컴포넌트 인터페이스의 WIT도 저장합니다.
- `wasm32-wasi`, `wasm32`, `wasm`도 같은 타깃으로 받습니다.
- WASM에서 쓸 수 없는 기능(`use c` 등)은 소스 위치와 함께 타깃 진단으로 보고합니다. 매니페스트의 `[native]`는 적용하지 않습니다.
- `--fat`, `--strict-gpu`와 함께 쓸 수 없고, 작업 공간 빌드 캐시를 쓰지 않습니다.

## C 라이브러리 링크

`use c`로 C 라이브러리를 호출하는 프로그램은 링크할 라이브러리를 알아야 합니다.

- 패키지는 매니페스트의 [`[native]`](../spec/package-manifest.ko.md#5-native)에 선언합니다. 빌드는 의존 그래프 전체의 설정을 모으고, **빌드 대상 플랫폼**의 표(`[native.windows]` 등)를 적용합니다.
- 단일 파일이나 일시적인 변경은 명령행으로 지정합니다. 명령행 값은 매니페스트 값 뒤에 붙고, `-l`은 헤더에서 추정한 라이브러리를 대체합니다.

```sh
avocet build db.avo -I vendor/sqlite/include -L vendor/sqlite/lib -l sqlite3
```

- `runtime-files`에 적은 파일(DLL 등)은 실행 파일 옆에 복사합니다. Linux와 macOS 실행 파일은 자신의 디렉터리에서도 공유 라이브러리를 찾습니다.
- 링크에 실패하면 `note: native libraries: ...; library directories: ...`로 사용한 라이브러리와 출처를 알려 줍니다.

## C 소스 빌드

패키지에 C나 [C++](#c-소스) 소스를 넣고 매니페스트의 [`[[native.build]]`](../spec/package-manifest.ko.md#6-nativebuild)에 선언하면 `build`, `run`, `test`가 공유 라이브러리로 만들어 연결합니다. 별도의 빌드 스크립트나 미리 만든 라이브러리는 필요 없습니다.

```toml
[native]
include-dirs = ["native"]       # `use c "counter.h"`가 헤더를 찾는 위치

[[native.build]]
name = "counter"
language = "c"
kind = "shared"
sources = ["native/counter.c"]
```

Windows에서는 Avocet이 호출할 함수에 `__declspec(dllexport)`를 붙입니다.

### C++ 소스

`language = "cpp"`로 선언하면 `.cpp`, `.cc`, `.cxx`와 `.c`를 한 라이브러리로 만듭니다. 표준은 C++17이며 `standard = "c++20"`으로 바꿀 수 있습니다. `.c` 파일은 C11로 컴파일합니다.

```toml
[[native.build]]
name = "counter"
language = "cpp"
standard = "c++20"
kind = "shared"
sources = ["native/counter.cpp", "native/helper.c"]
```

Avocet은 C 함수만 호출하므로 헤더에서 `extern "C"`로 선언합니다. `use c`도 이 헤더를 읽으므로 `#ifdef __cplusplus`로 감쌉니다.

```c
#include <stdint.h>
#ifdef _WIN32
#define COUNTER_API __declspec(dllexport)
#else
#define COUNTER_API
#endif

#ifdef __cplusplus
extern "C" {
#endif
COUNTER_API int64_t counter_next(int64_t value);
#ifdef __cplusplus
}
#endif
```

C++ 예외는 이 함수 안에서 모두 잡아야 합니다. 밖으로 나가면 프로그램의 동작을 보장하지 않습니다. 외부 라이브러리를 내려받거나 찾는 기능은 없으므로, CMake가 필요한 라이브러리는 미리 만들어 [`[native]`](../spec/package-manifest.ko.md#5-native)로 연결합니다.

### 빌드 결과


- 실행 패키지는 라이브러리를 링크하고 실행 파일 옆에 복사합니다. 두 파일을 같은 폴더에 두면 다른 위치로 옮겨도 실행됩니다.
- 라이브러리 패키지는 C 소스를 빌드하고 만든 라이브러리의 경로를 출력합니다.
- 결과는 작업 공간 루트의 `.avocet/build/native/<패키지>/<대상>-<프로필>/`에 저장합니다. 예: `.avocet/build/native/counter-sys/x86_64-pc-windows-msvc-debug/counter.dll`. 패키지의 폴더에는 파일을 만들지 않습니다.
- 소스, 헤더, 설정, 컴파일러가 그대로이면 다시 쓰고, 바뀌면 새 결과로 교체합니다. `avocet test`가 라이브러리를 쓰는 동안 C 소스를 고치고 다른 명령을 실행하면, 테스트가 끝날 때까지 기다린다는 안내가 나옵니다.
- `.avocet/build/native/`는 지워도 됩니다. Avocet이 실행 중이 아닐 때 이 폴더를 지우면 다음 명령이 다시 빌드합니다.
- 다른 플랫폼용으로는 빌드할 수 없고, macOS는 아직 지원하지 않습니다.

### 필요한 도구

- **Windows:** Visual Studio 2019 16.8 이상(C++20은 16.11 이상) 또는 Build Tools에서 "C++를 사용한 데스크톱 개발" 워크로드를 설치합니다. 일반 PowerShell, `cmd`, Git Bash에서 실행해도 MSVC와 Windows SDK를 자동으로 찾습니다. 개발자 명령 프롬프트에서는 그 환경을 그대로 씁니다. `PATH`의 `cl.exe`와 `AVOCET_CC`, `AVOCET_CXX`는 쓰지 않습니다.
- **Linux:** `cc`를 씁니다. C++ 소스에는 `c++`를 씁니다. 다른 컴파일러는 `AVOCET_CC`와 `AVOCET_CXX`로 각각 지정합니다. Debian과 Ubuntu에서는 `sudo apt install build-essential`로 설치합니다.

사용한 도구는 `avocet build --verbose`가 `native: using ...`으로 보여 줍니다.

### 다른 컴퓨터에 배포

Windows에서 만든 DLL은 Debug와 Release 모두 동적 C·C++ 런타임을 씁니다. 실행할 컴퓨터에 [Microsoft Visual C++ 재배포 가능 패키지](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist)를 설치해야 합니다. 빌드에 쓴 MSVC와 같거나 새 버전을 씁니다. `avocet build`는 C 런타임 DLL을 복사하지 않습니다.

Linux에서 C++ 소스로 만든 라이브러리는 `libstdc++.so`를 씁니다. 빌드한 컴퓨터보다 오래된 배포판에서는 실행되지 않을 수 있으므로, 지원할 가장 오래된 배포판에서 빌드합니다.

## GPU 커널 포함

```sh
avocet build sim.avo --fat
avocet build sim.avo --strict-gpu
```

- `--fat`은 `std.par` 커널의 GPU 코드를 실행 파일에 넣고, 실행 시 쓸 수 있는 장치가 없으면 CPU로 실행합니다.
- `--strict-gpu`는 GPU 디스패치에 실패하면 CPU로 대체하지 않고 오류로 알립니다.
- 두 옵션 모두 CLI의 `mlir` 기능이 필요하고, 호스트 코드는 Cranelift로 컴파일합니다.

실행 장치 선택과 추적은 `AVOCET_BACKEND`, `AVOCET_HAL_TRACE`로 조정합니다. [환경 변수](../reference/environment-variables.md)

## 작업 공간 빌드 캐시

작업 공간을 같은 조건으로 다시 빌드하면 컴파일을 건너뜁니다.

```text
$ avocet build
Reused cached [debug] build ...\target\debug\checkout.exe
```

- 모든 패키지의 체크섬, 진입 패키지, 출력 경로, 타깃, 프로필, GPU 옵션, `avocet` 실행 파일이 같고, 출력 파일이 마지막 빌드 이후 바뀌지 않았을 때 재사용합니다.
- `[native]` 설정과 `-I`·`-l`·`-L` 옵션, 환경 변수 `AVOCET_AR`·`AVOCET_CC`·`AVOCET_LINKER`·`AVOCET_LLVM_CLANG`·`AVOCET_RT_DIR`·`AVOCET_C_INCLUDE_PATH`도 같아야 합니다. 헤더와 라이브러리는 체크섬에 들어가지 않으므로, 다음 파일의 크기와 수정 시각을 함께 비교합니다. 헤더 검색 위치(`use c`를 쓰는 소스의 디렉터리, `include-dirs`, `-I`, `AVOCET_C_INCLUDE_PATH`)의 하위 파일 전체, 라이브러리 디렉터리(`lib-dirs`, `-L`)의 파일, `runtime-files`입니다. 시스템 기본 경로의 라이브러리는 비교하지 않습니다.
- C 소스에서 만든 라이브러리도 같아야 합니다. C 소스나 헤더가 바뀌면 라이브러리를 다시 만들고 프로그램도 다시 빌드합니다.
- `avocet run`도 작업 공간이면 같은 출력 위치와 캐시를 씁니다. 바뀐 것이 없으면 컴파일 없이 바로 실행하고, `run`이 만든 실행 파일은 다음 `build`가 재사용합니다.
- `use py`를 쓰면 빌드가 찾은 `.pyi` 스텁의 위치와 내용도 비교합니다. 스텁을 고치거나 추가·삭제했을 때, 또는 `AVOCET_PY_STUB_PATH`나 Python 환경이 바뀌어 다른 스텁을 찾게 되면 다시 빌드합니다.
- 단일 파일 빌드, WASM, `--emit-llvm-ir`는 캐시를 쓰지 않습니다.
- 재사용할 때도 처음 빌드가 보고한 경고를 같은 형식으로 다시 출력합니다. 경고는 `<출력>.avocet-cache`에 저장되며, 소스를 다시 검사하지 않습니다. `@deprecated` 같은 API 상태만 바꿔도 소스가 바뀐 것이므로 다시 빌드해 새 경고를 보고합니다. 이때 코드 생성 결과는 아래 함수 캐시와 LLVM 오브젝트 캐시에서 재사용합니다.
- 강제로 다시 빌드하려면 출력 파일이나 `<출력>.avocet-cache`를 지웁니다.

키, 무효화 조건, 표시 파일 형식은 [작업 공간 빌드 캐시 설계](../design/tooling/workspace-build-cache.md)에 있습니다.

### Cranelift 함수 캐시

작업 공간 빌드는 Cranelift가 컴파일한 함수의 기계어를 `target/<프로필>/cranelift-objects`에 모듈과 타깃마다 보관합니다. 다음 빌드에서 함수의 Cranelift IR과 대상·컴파일 옵션이 같으면 다시 컴파일하지 않습니다. 함수 하나를 고치면 그 함수와, 그 함수를 인라인했거나 시그니처가 바뀐 호출자만 다시 컴파일합니다. 빌드 결과의 `object` 줄에 `cranelift-cache=k/m`(재사용한 함수 수/정의한 함수 수)이 나옵니다. 캐시가 손상되었거나 읽고 쓸 수 없으면 다시 컴파일할 뿐 빌드는 실패하지 않습니다. 디렉터리를 지우면 캐시가 비워집니다. 동작은 [영속 객체 캐시 설계](../design/codegen/object-cache.md)에 있습니다.

### LLVM 오브젝트 캐시

모듈이 여러 개인 작업 공간의 Release 빌드는 모듈마다 LLVM 오브젝트를 `target/release/llvm-objects`에 보관합니다. 다음 빌드에서 LLVM IR, LLVM 컴파일러와 그 버전, `avocet` 실행 파일이 같은 모듈은 `clang`을 다시 실행하지 않고 보관한 오브젝트를 씁니다. 그래서 의존 패키지는 그대로 두고 자기 코드만 고치면 바뀐 모듈만 컴파일합니다. 빌드 결과의 `LLVM -O3` 줄에 `llvm-cache=k/m`(재사용한 오브젝트 수/LLVM 오브젝트 수)이 나옵니다. 캐시를 읽거나 쓰지 못하면 다시 컴파일할 뿐 빌드는 실패하지 않습니다. 디렉터리를 지우면 캐시가 비워집니다.

## 진단 형식

컴파일 오류는 [`avocet check`](avocet-check.md)와 같은 보고서로, 그때까지 찾은 경고와 함께 표준 출력에 씁니다. 경고는 빌드를 실패시키지 않습니다.

- 사람용 형식은 경고를 결과 줄(`Built ...`, `Reused cached ...`) 앞에 출력합니다.
- `--error-format ai-json`이면 성공해도 결과 줄 대신 `"status": "ok"`인 AI-JSON 보고서 하나를 출력합니다. 경고는 그 보고서의 `diagnostics`에 들어갑니다.
- `avocet run`의 표준 출력은 프로그램의 것입니다. 경고는 프로그램이 시작하기 전에 표준 오류로 나옵니다. `--error-format ai-json`이면 경고가 없어도 표준 오류의 첫 줄에 한 줄짜리 보고서를 씁니다. 컴파일이 실패하면 프로그램을 실행하지 않고 보고서를 표준 출력에 씁니다.

명령별 출력 위치는 [CLI 레퍼런스](../reference/cli.md#진단-출력)에 정리되어 있습니다.

## 종료 코드

| 코드 | 뜻 |
| --- | --- |
| 0 | 빌드 성공(캐시 재사용 포함) |
| 1 | 소스나 타깃 진단에 오류가 있음 |
| 2 | 파일·매니페스트 오류, 진입 패키지를 정할 수 없음, 지원하지 않는 타깃, C 소스 빌드 실패, 코드 생성·링크 실패, 런타임 파일 복사 실패 |

## 문제 해결

| 증상 | 확인할 것 |
| --- | --- |
| `multiple executable workspace members found` | `-p`로 진입 패키지를 고르거나 `default-member`를 설정한다. |
| `no executable workspace member with fn main()` | 진입 패키지에 `pub fn main()`이 있는지 확인한다. |
| `unsupported target '...'` | 오류에 나온 지원 타깃 목록에서 고른다. |
| `cross-linker '...' is not installed on PATH` | 교차 링커를 설치하거나 `--emit-obj`를 쓴다. |
| `LLVM Release unavailable` 경고 | `clang`이나 `llc`를 설치하거나 `AVOCET_LLVM_CLANG`을 설정한다. |
| `GPU fat builds require a native target` | WASM 타깃에서는 `--fat`, `--strict-gpu`를 뺀다. |
| `NATIVE_`로 시작하는 오류 | [CLI 레퍼런스의 오류표](../reference/cli.md#네이티브-빌드)에서 원인을 확인한다. |
| 링크 실패와 `note: native libraries: ...` | `[native]`나 `-l`, `-L` 값을 확인한다. |

## 함께 보기

- [튜토리얼 10장: 진단과 네이티브 빌드](tutorials/10-diagnostics-and-builds.md)
- [`avocet check`](avocet-check.md) · [`avocet test`](avocet-test.md) · [`avocet pkg`](avocet-pkg.md)

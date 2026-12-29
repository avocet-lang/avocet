# Hotfix: `use c`가 헤더의 조건부 컴파일을 무시함

상태: `completed` | 담당: `미정` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

## 문제

### 현재 동작

헤더 스캐너는 `#if`·`#ifdef`의 모든 갈래를 읽고, 이름이 같으면 나중 선언을 쓴다. 그래서 다음 문제가 생긴다.

- 현재 플랫폼에서 쓰지 않는 갈래의 상수나 구조체 배치가 선택된다. 진단은 없다. 배치가 C와 다르면 `p.field`가 잘못된 주소를 읽는다.
- `#if 0`으로 제외한 선언도 사용할 수 있다.
- 갈래마다 선언의 앞부분만 다른 코드는 중괄호의 짝이 맞지 않는다. 그 뒤의 선언을 모두 잃어, 있는 함수가 `E4002`로 거부된다.

### 기대 동작

`use c`가 대상 플랫폼의 C 컴파일러와 같은 갈래를 고른다. 판단할 수 없는 조건 때문에 결과가 달라지면 조용히 한쪽을 고르지 않는다.

### 재현

2026-12-28에 Windows x86-64의 `avocet` 0.1.7 빌드에서 확인했다. Linux에서는 실행하지 않았다.

**상수.** 다음 헤더의 `k.PLATFORM`은 `1`이어야 하지만 `run`과 `run --release`가 모두 `2`를 출력한다. `#if 0` 안에 정의한 상수도 읽힌다.

```c
#ifdef _WIN32
#define PLATFORM 1
#else
#define PLATFORM 2
#endif
```

**구조체 배치.** GCC로 만든 DLL의 `make`가 `{1, 2}`로 시작하는 `S` 배열의 주소를 반환할 때, `p.a`는 `1`이어야 하지만 `run`이 `3`을 출력한다. 오프셋 0이 아니라 8을 읽은 결과다. `run --release`는 [다른 제한](2026-12-28-llvm-c-struct-field-read.md)으로 빌드되지 않아 확인하지 못했다.

```c
#ifdef _WIN32
typedef struct { int32_t a; int32_t b; } S;
#else
typedef struct { int64_t pad; int32_t a; int32_t b; } S;
#endif
const S *make(void);
```

**선언 유실.** 다음 헤더에서 `k.rank`와 `k.K_CPU`가 `E4002`로 거부된다.

```c
#ifdef __cplusplus
typedef enum : int32_t {
#else
typedef enum {
#endif
  K_CPU = 1
} Kind;
typedef struct { int32_t ndim; } T;
int32_t rank(const T *t);
```

DLPack 1.3의 `dlpack.h`(PyTorch에 포함된 사본)도 같은 형태다. 이 헤더 뒤에 선언한 함수를 찾지 못하며, `typedef enum : int32_t {` 줄만 지우면 `check`를 통과한다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 플랫폼이나 언어에 따라 선언이 달라지는 헤더를 쓰는 모든 `use c`. [0.1.9](../../roadmap/schedule-0.1.9.md)가 배포할 `dlpack.h`도 해당한다.
- 원인 판단: [`cheader.rs`](../../../crates/avocet-ffi/src/cheader.rs)의 `scan_source`가 `#define`과 `#include`만 처리하고 조건 지시문은 버린다. 중괄호가 하나 더 열린 채 끝나면 `project_decls`가 남은 선언을 읽지 않고 멈춘다.
- 근거: 위 재현과 소스. 모듈 주석은 두 갈래를 모두 읽고 나중 선언을 쓰는 것이 의도한 동작이라고 적고 있다.
- 명세상 제한인지 구현 결함인지: 구현 결함. [FFI 설계](../../design/runtime/ffi.md#known-limitations)와 [기술 부채](../../roadmap/technical-debt.md)에 제한으로 적혀 있었지만, 잘못된 메모리를 읽는 결과는 기록되지 않았다. [명세 7.1절](../../spec/avocet-spec.ko.md#71-c-ffi-use-c)에는 이 제한이 없다.

## 범위

### 포함

- `#if`, `#ifdef`, `#ifndef`, `#elif`, `#else`, `#endif`, `#undef`와 `defined`를 포함한 정수 조건식
- 대상 플랫폼과 C 언어를 나타내는 미리 정의된 매크로. `__cplusplus`는 정의하지 않는다.
- 포함한 헤더 사이의 매크로 상태와 포함 가드
- 판단할 수 없는 조건의 처리

### 제외

- 함수형 매크로의 일반적인 확장과 완전한 C 전처리기
- 시스템 컴파일러를 실행해 전처리하는 방식. `check`, LSP, MCP는 컴파일러 없이 동작해야 한다.

## 관련 계약과 설계

- 명세: [7.1절](../../spec/avocet-spec.ko.md#71-c-ffi-use-c)의 헤더 투영에 조건 처리 규칙을 영문·한국어판에 추가한다.
- 설계 또는 ADR: [FFI 설계](../../design/runtime/ffi.md)에 미리 정의하는 매크로와 판단할 수 없는 조건의 규칙을 먼저 적는다.
- 기존 회귀 테스트·사례: `cheader.rs`의 단위 테스트에 SQLite 형식의 `#ifdef __cplusplus` 가드가 있다. 갈래에 따라 값이나 배치가 달라지는 사례는 없다.

## 수정 계획

1. [x] 미리 정의할 매크로와 판단할 수 없는 조건의 처리를 정하고 FFI 설계에 적는다.
2. [x] `scan_source`가 조건을 순서대로 평가하고 선택한 갈래만 넘긴다. 매크로 상태는 포함한 헤더와 공유한다.
3. [x] 플랫폼 매크로를 호스트가 아니라 빌드 대상에서 정한다. `check --target`, `build --target`과 HIR 전달 경로를 확인한다.
4. [x] 재현 사례와 `dlpack.h`를 회귀 테스트로 추가하고, SQLite·패키지 헤더 투영을 비교한다.
5. [x] 명세, FFI 설계의 제한 목록, 기술 부채, CHANGELOG와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test --offline -p avocet-ffi --test clang_conditionals`; `cargo test --offline -p avocet-cli --test ffi_header_conditionals_e2e` | Windows와 Linux에서 C 컴파일러가 고른 값과 같음 | 통과(Windows 호스트). Linux 대상은 clang `-target`으로 비교했다. Linux 호스트 실행은 미실행 |
| 주석·문자 상수·전체 매크로·마무리 수정 재검증 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test --offline -p avocet-ffi --test clang_conditionals` | clang과 진단 없는 잘못된 갈래 0건. 고정 시드 난수 검사는 1분 미만 | 통과. 별도로 만든 조건 네 묶음(난수 포함)을 네 대상에서 비교해 진단 없는 잘못된 갈래 0건 |
| `dlpack.h` | `cargo test --offline -p avocet-ffi --test dlpack_layout_probe`; `cargo test --offline -p avocet-cli --test ffi_header_conditionals_e2e` | 진단 없음. `DLTensor`의 크기와 오프셋이 C와 같음 | 통과(Windows 호스트). Linux 호스트 실행은 미실행 |
| 관련 회귀 | `cargo test --offline -p avocet-ffi -p avocet-hir`; `cargo test --offline -p avocet-cli --test ffi_header_conditionals_e2e --test ffi_lists_and_structs_e2e --test ffi_callbacks_e2e --test ffi_native_dependencies_e2e`; MCP/LSP 지정 테스트 | 모두 통과 | 통과. 아래 회귀 검증 참조 |
| 포맷·문서 검사 | `cargo fmt --check`, `C:/avocet/avocet/.venv/Scripts/python.exe tools/check-docs.py`, `cargo clippy --offline --all-targets -p avocet-ffi -p avocet-hir -p avocet-cli -p avocet-mcp` | 통과 | 통과. clippy는 `avocet-lsp`도 포함해 `-D warnings`로 실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 두 갈래를 모두 읽어서 우연히 동작하던 헤더. 라이브러리의 빌드 옵션 매크로로 가린 선언은 새로 보이지 않을 수 있다.
- 실패 시 복구 또는 변경 되돌리기: 스캐너의 조건 평가를 되돌린다.
- 배포 순서나 호환성 제약(해당 시): 0.1.9-w1에서 고친다. [0.1.9-w3](../../roadmap/schedule-0.1.9.md)의 헤더 배포보다 먼저 끝나야 한다.

## 결과

구현했다. 조건은 대상 트리플릿의 clang C17 기본 옵션과 매크로 어휘로 평가한다. 컴파일러 버전은 하한이 있는 범위로, 빌드마다 달라지는 옵션(`__OPTIMIZE__`, `__PIC__`, `__EXCEPTIONS`, ISA 등)의 차이는 미지로 취급하되 대상의 기본 확장 모드를 뒤집는 옵션(`-fno-ms-extensions`)은 미지의 근거로 쓰지 않는다. 이에 따라 `x86_64-pc-windows-msvc`에서는 `_MSC_EXTENSIONS`를 1로, `__GNUC__`·`__GNUC_MINOR__`·`__STDC__` 등을 미정의로 확정한다. 번역 단계 1 삼중자(`??=`, `??/` 등), 줄 이음·주석 순서, 빈 객체형 매크로(`#define E`) 확장과 확장 후 문법 오류의 미지 처리, 동적 내장 매크로 9종(`__DATE__` 등, `#undef`·재정의 포함), 단순 함수형 매크로 호출의 인자 치환·재검사(`#`·`##`·가변 인자 등은 미지), 문자 상수와 중첩 정수식의 부호 처리를 반영하고 회귀 테스트를 추가했다. 찾지 못한 표준 정수 헤더는 대상 값을 제공하고, 다른 누락 헤더와 알 수 없는 include 조회는 미지 상태로 전파한다. 미지 조건은 갈래별 선언 토큰, 매크로, include 방문 상태를 비교하며 차이가 있으면 파일·줄·조건을 포함한 `E4002` 오류를 낸다. 포함 가드 및 기본값의 구분 불가능성과 남은 제한은 [FFI 설계](../../design/runtime/ffi.md#known-limitations)에 기록했다. DLPack 1.3 회귀 fixture의 출처와 라이선스는 fixture README에 있다. clang은 MSVC 대상에서 삼중자를 바꾸지 않으므로 이 대상에서는 삼중자를 그대로 둔다. Linux 호스트 실행은 미실행이다.

1차 회귀에서 Windows SDK의 `winsqlite3.h`가 거부되었다. 찾지 못한 헤더가 `__cplusplus`를 정의했을 수 있다고 본 것이 원인이며, C에서는 항상 미정의로 고쳤다. 이 헤더는 SDK의 `shared` 디렉터리도 포함 경로에 있어야 읽을 수 있다. 진단은 찾지 못한 헤더의 이름을 적는다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)

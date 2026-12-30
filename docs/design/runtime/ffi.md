---
title: C와 Python FFI
id: DESIGN-RT-001
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-30
related: [RFC-0004, DESIGN-CG-002, DESIGN-CG-006, DESIGN-MEM-001, DESIGN-TOOL-001]
---

# C와 Python FFI

## Overview

C 헤더와 Python 스텁을 읽어 Avocet 시그니처로 투영하고 래퍼 없이 호출한다. 사용자에게 보이는 규칙은 [명세 7절](../../spec/avocet-spec.ko.md#7-제로-코스트-c--python-ffi)에 있고, 이 문서는 런타임이 지켜야 하는 규칙을 정한다.

## Invariants

- 외부 코드가 주소를 가진 객체는 옮기거나, 재사용하거나, 해제하지 않는다.
- 외부 코드에 넘기는 주소의 바이트에는 Avocet이 소유한 참조가 없다. 고정은 객체 자신의 바이트만 보존하기 때문이다([얕은 고정](#얕은-고정)).
- C가 `mut [T]`에 쓴 내용은 그 변수에만 보인다.
- 해제한 콜백을 C가 호출해도 해제된 코드를 실행하지 않는다.
- 트랩은 C 프레임을 거슬러 되감지 않는다.
- 보관 콜백은 만든 스레드에서만 실행한다.
- 패키지의 C 소스에서 만든 라이브러리는 절대 경로로만 링크하고 읽는다. 읽지 못하면 이름으로 찾지 않고 실패한다([네이티브 빌드](../tooling/native-build.md#링크와-jit)).
- 지원하지 않는 C 선언은 추측해서 호출하지 않고 `check`가 이유를 보고한다.

## Algorithms

### 고정(pin)

호출 인자로 넘긴 힙 객체는 호출하는 동안 고정하고, `ffi.pin`은 `release()`까지 고정한다.

- 첫 고정은 [헤더](../memory/object-layout.md)의 `pinned` 비트로 표시하고, 중첩된 고정은 프로세스 전역 표에서 센다. 비동기 C I/O가 다른 스레드에서 끝날 수 있으므로 표는 잠금으로 보호한다.
- `ffi.pin`은 `avocet_pin_enter`로, `release()`는 `avocet_pin_exit`로 하강한다. 가드는 참조를 갖지 않는다. 객체는 아래 보류로 고정이 풀릴 때까지 유지된다.
- 고정된 동안 마지막 소유자가 사라지면 해제 경로(`avocet_drop_with_dtor`, [지연 해제](../memory/deferred-drop.md)의 직접 해제와 자식 넣기, 리스트 해제)와 관계없이 객체를 표에 맡긴다. 표에는 자식을 놓는 방법(소멸 함수, 지연 해제 스캐너, 리스트 원소의 해제 방법)을 함께 둔다. 마지막 고정 해제가 그 방법으로 자식을 놓고 지연 해제 목록을 비운 뒤 객체를 해제한다. 맡길 때 고정 비트를 표의 잠금 안에서 다시 읽으므로, 그 사이 다른 스레드에서 고정이 풀렸으면 맡기지 않고 바로 해제한다.
- 고정된 레코드·튜플을 고치거나 FBIP로 재사용할 때, 호출자가 유일한 소유자이면 바이트와 자식의 소유권을 새 객체로 옮기고 원래 객체는 자식 없이 표에 맡긴다(`avocet_cow_record`, `avocet_cow_bytes`, `avocet_cow_layout`, `avocet_drop_reuse_sized`). 외부 코드가 보는 바이트는 바뀌지 않는다. 다른 소유자가 있으면 보통의 [Copy-on-Write](../memory/copy-on-write.md)처럼 복사한다.
- 고정된 리스트를 Avocet에서 고치면 [Copy-on-Write](../memory/copy-on-write.md)로 새 리스트를 만들고, 이전 리스트를 버퍼와 함께 고정 해제까지 표에 맡긴다. LLVM은 `avocet_cow_list`가 원소를 옮기고, Cranelift는 원소의 참조를 늘려 복사한 뒤 원래 리스트를 놓는다. 고정된 리스트를 직접 받은 런타임 변경 함수(`avocet_list_set` 등)는 머리를 그대로 두고 버퍼만 새로 만든다.
- 고정이 지키는 것은 고정한 객체 자신의 메모리와 바이트다. 고정 중에 새 객체로 옮긴 자식이나 리스트 원소를 Avocet이 바꾸면, 밀려난 자식은 보통의 소유권 규칙대로 해제된다. 아래 [얕은 고정](#얕은-고정)의 조건을 따른다.

#### 얕은 고정

사용자 규칙은 [명세 7절의 얕은 고정](../../spec/avocet-spec.ko.md#7-제로-코스트-c--python-ffi)에 있다. 고정된 원본에 남은 자식 참조는 소유권이 없는 복사값이므로 런타임과 언어는 아래 조건을 지킨다.

- 보류한 원본은 자식을 놓지 않고 해제한다. 자식은 사본이 소유한다.
- Avocet 코드는 고정된 원본을 가드로 읽지 않는다. 가드의 메서드는 `release()`뿐이다. 가드로 값을 읽는 API는 아래 깊은 고정 없이 추가하지 않는다.
- 외부 코드에 힙 주소를 넘기는 경로는 Avocet이 소유한 참조를 담지 않는 바이트만 넘긴다. 지금 그런 경로는 `str` 인자와 `s.as_c_str()`, C 스칼라 리스트, 스칼라 리스트의 Python `memoryview`이고, 모두 조건을 만족한다. 구조체는 값으로 복사하고, `ffi.addr_of`는 지역 변수의 주소만 넘긴다.
- 상자 원소를 가진 리스트(`[str]`을 `const char **`로), 레코드의 주소, 상자 원소의 Python 버퍼처럼 자식 참조를 담은 바이트를 노출하는 기능을 추가하려면 둘 중 하나를 먼저 해야 한다. 첫째, `check`가 그 노출을 자기 완결적인 타입(C 스칼라, `c_layout` 구조체와 그 리스트)으로 제한한다. 둘째, 깊은 고정을 구현한다. 고정된 객체를 옮길 때 자식을 옮기지 않고 참조를 하나 더하며(레코드는 `heap_mask`, 리스트는 `avocet_list_dup_elems`와 같은 방법), 보류한 원본이 고정 해제 때 자기 몫의 자식 참조를 놓는다. 그러면 원본의 자식이 공유 상태가 되어 Avocet이 자식을 고칠 때도 보통의 쓰기 시 복사로 복사된다. 원본의 자식을 놓으려면 `avocet_cow_record`, `avocet_drop_reuse_sized`, 리스트 원소 변경 함수가 타입별 해제 방법을 받아야 하므로 두 백엔드의 생성 코드와 런타임 ABI가 함께 바뀐다.
- 고정 비트를 자식에 전파하는 방식은 쓰지 않는다. 고정할 때마다 하위 객체를 모두 순회해야 하고, 다른 값과 공유한 자식까지 고정되기 때문이다.

직접 C 호출의 `s.as_c_str()` 인자는 인자 평가 순서에 따라 `str` 소유권을 먼저 확보한다. 호출 직전에 그 문자열을 고정하고 NUL로 끝나는 바이트의 주소를 넘긴다. 호출이 돌아오면 고정을 해제하고 MIR의 소유권 규칙에 따라 참조를 회수한다. 같은 변수를 뒤쪽 인자에서 갱신해도 먼저 평가한 문자열이 C에 전달된다.

### 리스트

`const T *`는 `[T]`, `T *`는 `mut [T]`로 투영한다. `mut`는 호출 전에 리스트를 단독 소유로 만든다. 원소 타입이 C 타입과 정확히 같아야 하며, [Value Layout](../memory/value-layout.md)의 자연 크기 배치 덕분에 복사하지 않는다.

같은 변수를 한 C 호출의 읽기 인자(`const T *`, `const void *`, `const char *`)와 `mut` 인자(`T *`, `void *`, `char *`)에 함께 넘기면, [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)의 호출 하강은 일반 Avocet 호출과 같이 읽기 인자마다 임시 값을 만들어 별도의 참조를 확보한다. 이어서 `mut` 인자의 `make_unique`가 공유된 버퍼를 한 번 복사하므로, C는 읽기 인자에는 이전 버퍼의 주소를, `mut` 인자에는 복사된 새 버퍼의 주소를 받는다. 임시 값과 `mut` 변수는 모두 호출하는 동안 고정되고, 임시 값의 참조는 고정 해제 뒤에 한 번 해제된다. `mut` 인자와 겹치지 않는 호출에는 임시 값과 복사가 생기지 않는다.

### 구조체 값

[ABI 하강](../codegen/abi-lowering.md#c-호출)의 계획에 따라 C 배치로 옮겨 전달한다.

### 콜백

컴파일러는 콜백마다 C 시그니처의 트램펄린과, 인자 워드로 클로저를 실행하는 재생 함수를 만든다.

| 종류 | C가 받는 사용자 데이터 | 수명 |
| --- | --- | --- |
| 동기 콜백(함수 값을 직접 전달) | 클로저 | 호출이 끝날 때까지 |
| 보관 콜백(`ffi.callback`) | 런타임 표의 슬롯과 세대 | `release()`까지 |

보관 콜백이 호출되면 다음과 같이 처리한다.

1. 핸들의 슬롯과 세대를 확인한다. 해제된 핸들이면 `E3022`로 트랩한다.
2. 만든 스레드이면 바로 실행한다.
3. 다른 스레드이면 인자 워드를 복사해 만든 스레드의 큐에 넣는다. `ffi.poll_callbacks()`가 도착한 순서로 실행한다.
4. 반환값이 있으면 실행될 때까지 C 스레드를 막는다. 없으면 바로 돌아간다.

다른 스레드에서 직접 실행하지 않는 이유는 캡처한 값의 참조 카운트가 스레드 로컬이기 때문이다.

### Python

CPython은 실행할 때 열고 모든 호출에서 GIL을 잡는다. Python 예외는 `PyError`가 된다. `py.as_buffer`는 복사하지 않는 버퍼를 제공하고, Python 뷰가 열린 동안 리스트를 고정한다.

### C 헤더 조건부 투영

`use c`는 시스템 C 전처리기를 실행하지 않는다. `check`, LSP, MCP가 같은 투영 결과를 얻도록 헤더 스캐너가 조건부 지시문을 대상 기준으로 평가한다.

기준은 대상 트리플릿의 clang C17 기본 옵션이다. 안정적인 정수 매크로는 대상별 단일 표로 정의한다. clang 버전에 따라 달라지는 매크로는 정의되어 있지만 값은 범위로 표현한다. `__clang_major__`의 하한 17은 [LLVM 17+ IR 계약](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)에 근거하며 `_MSC_VER`의 하한은 1900이다. 나머지 버전 성분의 하한은 0이다. 범위 전체에서 참 또는 거짓인 비교만 확정하며 산술 등 미지원 연산은 미지로 둔다. 논리식은 미지 항이 있어도 결과가 확정되면 확정한다. 이는 설치된 컴파일러를 실행하거나 특정 버전을 잘못 추측하지 않기 위함이다.

전처리는 C17 번역 단계 1~3을 따른다. 먼저 MSVC 이외의 대상에서 삼중자(`??=`, `??/`, `??(`, `??)`, `??'`, `??<`, `??!`, `??>`, `??-`)를 치환하고, 역슬래시·개행 줄 이음을 제거한 뒤, 문자·문자열 리터럴 밖의 각 주석을 공백 하나로 바꾸고, 그 결과에서 지시문을 나눈다. `%:`는 지시문의 `#`과 같다. 문자 상수는 대상의 일반 `char` 부호와 C 이스케이프를 따르며 표현할 수 없는 형태는 미지로 둔다. 본문이 빈 객체형 매크로(`#define E`)는 빈 토큰 열로 확장하며(1로 치환하지 않음), 확장 결과가 문법 오류이면 거짓으로 확정하지 않고 미지로 둔다. 객체형 매크로 확장 중 만들어진 `defined`도 clang처럼 평가한다.

대상별 clang 매크로 덤프의 전체 이름을 [`clang_predefined.txt`](../../../crates/avocet-ffi/src/clang_predefined.txt)에 유지한다. 값의 기준 덤프는 clang 23.1.7이다. `D`는 지원하는 clang 17~23에서 모두 같음, `V`는 옵션이나 빌드 호스트에 따라 값이 달라짐, `P`는 옵션이나 빌드 호스트에 따라 정의 여부가 달라짐을 뜻한다. 소문자 `v`와 `p`는 같은 차이가 clang이나 MSVC의 버전에 따라 생김을 뜻하며, 스캐너는 `V`·`P`와 같이 미지로 다룬다. `p`에는 정의하는 버전의 값이 모두 같을 때만 값을 적는다. 그 값이 0이면 정의되지 않은 식별자도 0이므로 `#if`에서 0으로 확정하고 `defined`만 미지로 둔다(예: Apple의 `TARGET_OS_IPHONE`). 다른 대상에만 있는 이름은 해당 대상에서 정의되지 않았고, 타입·문자열·부동소수점 등 정수식이 아닌 값은 정의되었지만 값은 미지다. `-dM` 덤프에 나타나지 않는 동적 내장 매크로(`__DATE__`, `__TIME__`, `__FILE__`, `__LINE__`, `__TIMESTAMP__`, `__COUNTER__`, `__INCLUDE_LEVEL__`, `__BASE_FILE__`, `__FILE_NAME__`)는 정의되었지만 값이 미지인 매크로로 다루며 `#undef`와 재정의를 반영한다.

옵션별 미지 판정은 빌드마다 흔히 달라지는 옵션과 대상의 기본 확장 모드를 뒤집는 옵션을 구분한다. 최적화(`__OPTIMIZE__`, `__NO_INLINE__`), PIC(`__PIC__`, `__PIE__`), 예외(`__EXCEPTIONS`), 스레드(`_REENTRANT`, `_MT`), 프리 스탠딩(`__STDC_HOSTED__`), GNU 언어 모드(`__STRICT_ANSI__`, `linux`, `unix`), 아키텍처 ISA(`-march=...`), macOS 배포 타깃(`-mmacosx-version-min`)처럼 빌드마다 달라지는 옵션의 영향은 미지(`P` 또는 `V`)로 유지한다. 배포 타깃을 나타내는 `__ENVIRONMENT_MAC_OS_X_VERSION_MIN_REQUIRED__`와 `__ENVIRONMENT_OS_VERSION_MIN_REQUIRED__`의 값은 `MACOSX_DEPLOYMENT_TARGET`, SDK, 빌드 호스트의 macOS 버전에 따라서도 달라진다. 표의 `1040`은 macOS가 아닌 호스트의 기본값이다. 표가 없는 `x86_64-apple-darwin`에서도 두 매크로는 정의되었지만 값은 미지다. 반면 대상의 기본 확장·호환 모드를 뒤집는 옵션(예: `windows-msvc` 대상의 `-fno-ms-extensions`)은 미지의 근거로 쓰지 않는다. 따라서 `x86_64-pc-windows-msvc` 기본값에서는 `_MSC_EXTENSIONS`가 1로 정의되고 `__GNUC__`, `__GNUC_MINOR__`, `__GNUC_PATCHLEVEL__`, `__STDC__` 등은 정의되지 않은 것으로 확정한다. 표에 없는 이름은 기존처럼 정의되지 않은 이름으로 취급한다. 버전 및 옵션별 차이는 테스트에서 확인하며 제품 실행 중 clang을 호출하지 않는다.

표에서 대상 옵션에 따라 바뀌는 명령어 집합 매크로와 Apple 배포 버전 매크로는 그 차이에 따라 정의 여부 또는 값을 미지로 둔다. 예를 들어 Linux x86-64의 `__PIC__`는 `-fPIC` 옵션에 따라 달라져 `#ifdef`의 결과가 미지다. 알려진 기본 ISA 매크로는 표에 값과 함께 둔다.

`__PIC__`와 `__pic__`는 대상 간 정책을 일관되게 유지하기 위해 Windows와 macOS에서도 정의 여부를 미지로 둔다. 현재 비교한 clang의 해당 두 대상에서는 `-fno-pic`으로 값이 바뀌지 않지만 Linux의 옵션 차이를 다른 환경에도 보수적으로 적용한다.

찾을 수 없는 `stdint.h`, `limits.h`, `stddef.h`의 정수 매크로는 대상 데이터 모델로 제공한다. C17이 매크로를 모두 정한 `stdbool.h`, `stdalign.h`, `stdnoreturn.h`, `iso646.h`는 찾지 못해도 그 매크로를 정의한 것으로 처리한다. 찾을 수 없는 다른 헤더는 이후 미정의 식별자를 미지로 취급한다. 단, 컴파일러가 자신과 대상을 나타내는 매크로(`_WIN32`, `__linux__`, `__APPLE__`, `__aarch64__`, `_MSC_VER`, `__GNUC__` 등)는 헤더가 정의하지 않으므로 대상에 없으면 항상 미정의다. 목록은 `cheader.rs`의 `identifies_compiler_or_target`에 있다. 다만 `#ifndef X`와 이에 따른 기본값 정의는 일반적인 포함 가드와 설정 기본값을 허용하기 위해 부재로 취급한다. Apple 대상에서 찾지 못한 `TargetConditionals.h`는 모든 macOS SDK가 정의하는 `TARGET_OS_*` 값을 제공한다. clang은 18부터 이를 미리 정의한다. `__has_include`는 찾은 파일과 표준 C 헤더에 참이고 다른 파일은 미지다. `defined(__has_include)` 등 clang 내장 연산자의 정의 여부는 참이다.

- 대상 OS, 아키텍처, 포인터 크기 및 C `long` 크기에 대응하는 미리 정의 매크로를 사용한다. 호스트 매크로를 교차 대상의 헤더 선택에 사용하지 않는다. `__cplusplus`는 정의하지 않는다.
- 매크로 정의와 해제, 조건 지시문, 포함 처리는 한 순서 있는 스캔 상태를 공유한다. 포함된 파일의 매크로 변경은 호출한 헤더 뒤쪽에도 적용한다. 파일 방문 집합은 포함 가드와 `#pragma once`를 지원한다.
- 정수 조건식은 C 전처리 정수식의 우선순위, 단축 평가, `defined`, 정의되지 않은 식별자의 0 처리, 그리고 `intmax_t` / `uintmax_t`처럼 동작하는 부호 변환을 따른다. 실제 평가 경로의 0 나눗셈은 미지 조건으로 처리한다. 단축 평가로 도달하지 않는 0 나눗셈은 오류가 아니다.
- 조건식을 평가할 수 없으면 각 가능한 갈래를 독립된 복사 상태에서 스캔한다. 선언 토큰, 매크로 상태, `#pragma once`를 포함한 include 방문 상태 가운데 하나라도 다르면 파일·줄·조건을 담은 헤더 오류로 거부한다. `#else`가 없으면 아무 갈래도 선택하지 않는 후보도 비교한다. 모든 관찰 결과가 같을 때만 한 상태로 병합한다. 중첩 그룹은 안쪽에서 즉시 비교·병합해 후보 상태가 기하급수로 늘지 않게 한다.
- 인자 치환과 재검사로 평가할 수 있는 함수형 매크로 호출은 `#if` 조건식에서 확장한다. `#`·`##`·가변 인자(`...`)·본문의 `defined`·인자 개수 불일치나 확장 한도 초과 등 불확실한 형태에는 위의 미지 조건 규칙을 적용한다. 시스템 헤더 전체의 완전한 전처리는 지원하지 않는다.

헤더 캐시와 증분 분석 키에는 대상 트리플릿을 포함한다. CLI `check --target` 및 `build --target`, LSP, MCP는 각각의 분석 대상에 대한 같은 `CTarget` 정보를 HIR 투영에 전달한다. 대상이 지정되지 않은 편집기와 MCP 세션은 호스트 대상을 사용한다.

## Error Handling and Edge Cases

- 반환값이 있는 콜백을 기다리는 C 스레드를, 만든 스레드가 큐를 비우지 않고 기다리면 교착 상태가 된다.
- 콜백 안의 트랩은 실행 파일에서 종료 코드 101로 끝난다. JIT 테스트에서는 C 함수가 돌아온 뒤 보고한다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| 리스트와 구조체 | [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs) |
| 콜백과 스레드 | [`ffi_callbacks_e2e.rs`](../../../crates/avocet-cli/tests/ffi_callbacks_e2e.rs) |
| 정적 검사 | [`ffi_safety_tests.rs`](../../../crates/avocet-mir/tests/ffi_safety_tests.rs) |
| 고정된 리스트의 원소 타입별·형태별 변경 | [`pinned_lists.avo`](../../../tests/ffi_data/pinned_lists.avo)를 JIT, Debug, Release에서 비교하는 [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs) |
| 같은 리스트의 읽기·`mut` 동시 전달 | [`aliased_lists.avo`](../../../tests/ffi_data/aliased_lists.avo)를 JIT, Debug, Release에서 비교하는 [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs)와 [`ffi_safety_tests.rs`](../../../crates/avocet-mir/tests/ffi_safety_tests.rs) |
| 고정 중 해제·재사용·변경 | 런타임 [`rt_pin_release_tests.rs`](../../../runtime/avocet-rt/tests/rt_pin_release_tests.rs), 두 백엔드 [`memory_pinned_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_pinned_release_e2e.rs)([`pinned_release.avo`](../../../tests/llvm_values/pinned_release.avo)), ASAN·LSan [`verify-map-asan.py`](../../../tools/verify-map-asan.py) |
| Python | [`ffi_py_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ffi_py_tests.rs) |

## Implementation Status

투영은 [`avocet-ffi`](../../../crates/avocet-ffi/README.md), 실행은 런타임의 [`pin.rs`](../../../runtime/avocet-rt/src/pin.rs)와 [`callback.rs`](../../../runtime/avocet-rt/src/callback.rs)에 있다. 두 네이티브 백엔드가 같은 런타임을 사용한다.

## Known Limitations

- 가변 인자 함수, C++ ABI, 공용체와 비트필드의 값 전달을 지원하지 않는다.
- 콜백은 구조체 값이나 `uint64_t`, `size_t`를 주고받을 수 없다.
- `#`·`##`·가변 인자를 쓰는 함수형 매크로와 시스템 헤더 전체의 완전한 C 전처리는 지원하지 않는다. 조건식에서 평가할 수 없는 결과가 서로 다른 경우 `use c` 투영을 거부한다.
- 일반 문자 상수의 비 ASCII 소스 문자, 범위가 큰 와이드 문자 및 C17에서 유효하지 않은 `u8` 문자 상수는 값을 추측하지 않는다. 새 clang 버전에서 추가된 사전 정의 이름은 덤프 대조 테스트가 출력하므로 표를 검토해 갱신해야 한다. 이 테스트는 설치된 clang 하나와 비교하므로, 표를 고치면 `AVOCET_LLVM_CLANG`에 지원하는 각 버전을 지정해 [`clang_conditionals.rs`](../../../crates/avocet-ffi/tests/clang_conditionals.rs)와 `cheader.rs`의 단위 테스트를 실행한다.
- 찾지 못한 헤더 뒤에서는 정의되지 않은 매크로를 미지로 본다. 그래서 그 매크로로 선언을 고르는 헤더는 거부하고, 진단에 찾지 못한 헤더 이름을 적는다. `__cplusplus`와 [컴파일러·대상을 나타내는 매크로](#c-헤더-조건부-투영)는 예외다. Windows SDK의 `winsqlite3.h`는 SDK의 `shared` 디렉터리도 포함 경로에 있어야 한다.
- 누락된 헤더가 `#ifndef X`보다 앞에서 `X`를 정의했을 가능성과 실제 포함 가드·설정 기본값은 구별할 수 없다. 예를 들어 누락된 `config.h`가 `X`를 2로 정의하지만 뒤에 `#ifndef X` / `#define X 1`이 있으면 1을 고른다. 정확한 투영이 필요하면 해당 헤더를 포함 경로에 제공해야 한다. 버전 범위의 독립 항 사이 상관관계도 추론하지 않는다.
- Python 호출은 위치 인자만 지원한다.
- 고정한 맵과 풀은 고정 중에 Avocet이 고치면 제자리에서 고친다(`avocet_map_cow_owned_v1`, `avocet_arena_cow_owned_v1`). 외부에 주소를 노출하지 않으므로([얕은 고정](#얕은-고정)) 주소만 유지하며, [명세 7절](../../spec/avocet-spec.ko.md#7-제로-코스트-c--python-ffi)의 고정 규칙 (2)가 이를 허용한다. 마지막 소유자가 사라지면 다른 객체처럼 보류한다.
- 깊은 고정을 지원하지 않는다. 그래서 자식 참조를 담은 바이트(`[str]`을 `const char **`로, 레코드의 주소)를 외부에 노출할 수 없다. 노출 기능을 추가할 때의 선행 조건은 [얕은 고정](#얕은-고정)에 있다.
- 해제한 보관 콜백의 트랩 정보를 지우지 않아, 콜백을 매우 많이 만들면 표가 커진다. [기술 부채](../../roadmap/technical-debt.md)

## Related Documents

[RFC-0004](../../rfcs/0004-zero-cost-ffi.md) · [패키지 관리자](../tooling/package-manager.md) · [함수 값](../codegen/function-values.md)

---
title: WebAssembly 백엔드
id: DESIGN-CG-005
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-30
related: [ARCH-COMP-001, ARCH-RT-001, DESIGN-CG-001, DESIGN-MEM-006]
---

# WebAssembly 백엔드

## Overview

수치 트랩의 원본 줄과 열은 검사 실패 경로에서 런타임에 전달하고 프로그램의 표준 오류 메시지에 표시한다. 출력이 없는 라이브러리는 기존처럼 WASI 출력을 가져오지 않는다. [구현](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs) · [회귀 테스트](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)


`--target wasm32-wasip2`는 LLVM 없이 자체 인코더로 세 파일을 만든다.

| 산출물 | 내용 |
| --- | --- |
| `.wasm` | 코어 모듈 |
| `.component.wasm` | WASI Preview 2 컴포넌트 |
| `.wit` | 공개 함수의 인터페이스 정의 |

## Invariants

- 참조 카운팅은 단일 스레드용이며 원자적 명령을 쓰지 않는다.
- 게스트 내부의 값 배치와 WIT의 선형 메모리 배치는 별개다. 경계의 어댑터만 둘을 변환하며, 게스트 쪽 배치는 [`ValueLayouts`](../memory/value-layout.md)에서 얻는다.
- 크기와 필드 오프셋은 MLIR 하강이 붙인 속성만 쓴다. 속성이 없으면 추정하지 않고 빌드 오류로 끝낸다.
- 구현하지 않은 연산은 빌드에서 실패한다. 실행 중 실패하는 코드를 만들지 않는다.
- 두 워드 값은 `i64` 두 개로 나눈다.
- 소유권 규약은 네이티브와 같다. `Some`·`Ok`·`Err`는 인자를 소유하고, 사용자 Enum 생성자는 인자를 빌리므로 저장하는 heap payload를 retain한다. 재사용(FBIP), COW와 해제가 모두 참조 횟수로 판단하므로, retain을 빠뜨리면 살아 있는 payload를 덮어쓰거나 해제한다.
- 메모리의 `i8`·`i16`은 부호 없이 읽힌다. 반환 슬롯을 포함해 부호 있는 타입의 슬롯은 읽은 뒤 부호를 복구한다.
- generic Record의 field 타입은 타입 인자를 대입한 인스턴스 타입이다.
- 크기가 0인 원소(`()`)는 리스트 리터럴에서도 저장하지 않는다([값 배치](../memory/value-layout.md)). 값은 `i64` 0이지만 간격이 1바이트라, 저장하면 버퍼 끝을 넘어 선형 메모리 끝에서 trap이 난다. [실행 검증](../../../tests/llvm_values/zero_sized_list_literals.avo)
- 주소가 스칼라 `memref.load`·`memref.store` 밖으로 나가지 않는 0차원 `memref.alloca` 슬롯은 WASM 로컬로 둔다. 호출 인자, 분기·`yield` 값, 반환값, 커널 캡처로 쓰이거나 다른 슬롯에 저장되는 슬롯만 [프레임 스택](#wasm-공통-메모리-관리)에 둔다. `i1`·`i8`·`i16` 슬롯은 저장할 때 메모리 저장과 같은 폭으로 잘라 읽는 값이 같게 한다. [`register_scalar_slots`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)
- 검사된 정수 곱셈은 넘침 조건을 분기 없이 계산한 뒤 트랩 분기 하나만 둔다. 중첩 분기로 나누면 Wasmtime이 분기마다 피연산자를 다시 계산했다.
- `i32` 워드는 `i32`와 `u32`를 구별하지 않는다. MLIR 하강은 RFC-0022 시프트(`avocet.checked_shift`), `clamp`(`avocet.checked_clamp`), `print` 인자, `i64`·`u64`·`f32`·`f64` 변환의 좁은 정수를 선언된 부호로 `i64`까지 넓히고, 결과를 다시 선언 폭으로 좁힌다. 시프트 횟수는 부호 없는 64비트 값으로 `width`와 비교하므로 음수 횟수도 `E3024`가 되며, 검사가 시프트보다 먼저 실행되어 WASM의 횟수 마스킹이 적용되지 않는다. 실수에서 정수로의 변환은 네이티브와 같이 변환하기 전에 실수 값을 64비트 범위와 비교하고(NaN은 거짓이 되어 `E3021`), 더 좁은 타입은 변환한 정수를 다시 검사한다. [`lower/checked_ops.rs`](../../../crates/avocet-codegen-mlir/src/lower/checked_ops.rs), [`lower/calls.rs`](../../../crates/avocet-codegen-mlir/src/lower/calls.rs), [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)

## Interfaces and Contracts

### `std.par` 실행 경로

WASM은 `std.par.map`, `zip_map`, `reduce`를 공통 MIR의 일반 반복문으로 실행한다.

- 세 연산은 공통 커널 검사와 일반 WASM 값·호출·리스트 하강을 재사용한다. 네이티브와 같은 커널 안전성 및 지원 범위는 [`par_kernel.rs`](../../../crates/avocet-mir/src/par_kernel.rs)와 [`kernel_safety.rs`](../../../crates/avocet-mir/src/kernel_safety.rs)에서 검사한다. 네이티브가 허용하지 않는 임의의 저장된 커널 함수 값은 WASM에서도 허용하지 않는다.
- WASM 타깃은 모듈별 MIR에서 커널 안전성 검사와 함수 확장을 수행한 뒤, CFG·소유권 분석 전에 세 연산을 공통 `run_as_loop` 경로로 변환한다. 변환은 모듈의 타입·상수 범위 안에서 수행하므로 기존 CFG 기반 링크와 도달성 검사를 유지한다. 네이티브 타깃의 SIMD·GPU 커널 경로는 바꾸지 않는다.
- 작업 공간의 MIR 재사용은 한 번의 타깃별 컴파일과 제네릭 라운드 안으로 제한된다. 작업 공간 빌드 캐시 지문은 타깃을 포함하며, 현재 WASM 빌드는 그 빌드 캐시를 사용하지 않는다. [`main.rs`](../../../crates/avocet-cli/src/main.rs)
- 세 연산의 입력과 커널 캡처는 기존 호출 규약에 따라 한 번 평가한다. WASM의 리스트 배치, 클로저 호출 규약과 `ReleasePlan`을 사용해 입력·캡처·결과의 수명을 보존한다. `map`과 `zip_map`은 결과 리스트를 만들고, `reduce`는 누적값을 다음 호출로 전달한다. 빈 입력과 `zip_map`의 길이 계약도 기존 선언과 일치해야 한다.
- 수치 연산·트랩·소유권은 공통 의미론을 따른다. 미지원 커널이나 표현할 수 없는 타입은 `check --target`과 `build --target`에서 같은 위치의 진단으로 거부하며, 잘못된 실행 코드를 생성하지 않는다.
- 직접 호출과 `std.par` 본문에서의 호출, 커널 캡처, 빈 입력, 계약 위반, 정수 경계와 정리 경로는 [`stdlib_par_wasm_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_par_wasm_e2e.rs)에서 Wasmtime과 네이티브를 비교한다. 사용하지 않는 함수의 미지원 연산은 기존 도달성 규칙을 따른다.

- WIT 이름은 기존 `to_wit_ident` 변환과 예약어 이스케이프를 유지하며 자동으로 바꾸지 않는다. 진입 모듈이 선언한 타입의 이름은 그대로 두고, 다른 모듈의 타입은 별칭이 아니라 정규 모듈 경로를 포함한 `<모듈>.<타입>` 전체에서 `.`을 `-` 구분자로 바꿔 kebab-case로 만든다(예: `lib.Out` → `lib-out`, `geo.shapes.Sq` → `geo-shapes-sq`, `a.Item`·`b.Item` → `a-item`·`b-item`). 기존 합성 표준 라이브러리 레코드 `std.io.IoError`(`std-io-error`)와 `std.url.Url`(`std-url`)의 이름은 그대로 유지한다.
- 다른 모듈의 `pub struct`와 `pub enum`은 진입 모듈의 공개 선언(비제네릭 `pub struct`, `pub enum`, `main`을 제외한 `pub fn`, 진입 모듈 공개 타입의 `pub` 메서드) 시그니처나 필드·분기가 리스트·`Option`·`Result`·튜플·레코드·enum을 거쳐 직접 또는 간접으로 참조할 때만 WIT에 싣는다. 공개 인터페이스에서 도달하지 않는 다른 모듈 타입은 WIT에 넣지 않고 이름 충돌이나 미지원 타입 검사의 대상에서도 제외한다.
- WIT에 싣는 구조체의 필드는 모두 공개여야 한다. 비공개 필드가 있으면 아래의 미지원 타입과 같은 위치에 `E4017` 한 건으로 보고한다. 검사 방법은 [필드 공개 범위 설계](../frontend/struct-field-visibility.md#wit-거부)에 있다.
- 맵, 함수 값, 제네릭 명명 타입, 값 위치의 `()`·빈 튜플, 빈 레코드·빈 enum·빈 구조체 분기, 비공개 타입, WIT 정의가 없는 불투명 런타임 타입(`std.time.Duration` 등), 직접·상호 재귀 타입처럼 컴포넌트 ABI로 실을 수 없는 형태는 해당 진입 모듈 공개 선언의 소스 위치에 `E4017` 한 건으로 보고하며, WASM `check`와 `build`가 같은 진단과 종료 코드를 낸다. 다른 모듈 타입이 필드나 분기 안에 실을 수 없는 타입을 품고 있어도 그 타입을 노출한 진입 모듈 공개 선언의 위치에 한 건으로 보고한다.
- 생성 전에 실제로 내보내는 인터페이스의 타입(진입 모듈과 도달한 다른 모듈·합성 표준 라이브러리 타입)·함수·메서드·생성 payload 레코드, 각 레코드의 필드, 각 enum의 분기, 각 함수의 매개변수에서 변환된 이름의 중복을 검사한다. 튜플 원소에는 이름이 없고 제네릭 명명 타입과 미구체화 템플릿은 내보내지 않으며, 방출되는 구체 특수화는 생성된 이름을 검사한다.
- 충돌마다 `E4027`로 원래 이름, WIT 이름, 양쪽 선언 위치(다른 모듈 타입·필드·분기는 해당 정의 파일의 소스 위치, 합성 `std.io.IoError`·`std.url.Url`은 표준 라이브러리 원본 선언)와 이름 변경 제안을 제공한다. 생성 payload의 위치는 그 분기다. 모든 충돌은 결정적인 순서로 보고한다. WASM `check`와 `build`에만 적용하고 네이티브에는 적용하지 않는다. 충돌 없는 단일 모듈 출력은 바이트 단위로 유지한다. [`wit.rs`](../../../crates/avocet-codegen-mlir/src/wit.rs)
- canonical ABI의 `variant` 변환은 Avocet enum 상자 배치와 일치시킨다. 구조체 분기와 다중 원소 튜플 분기만 필드를 enum 상자에 인라인하고, 단일 원소 튜플 분기(`One(lib.Out)` 등)는 레코드나 튜플 포인터 한 워드를 상자 payload 슬롯에 저장한다. [`wasm_canonical.rs`](../../../crates/avocet-codegen-mlir/src/wasm_canonical.rs)
- 워크스페이스에서 선택된 진입 모듈만 컴포넌트 WIT를 방출한다. `check`는 선택된 모듈의 인터페이스만 검사하고 다른 멤버는 공개 WIT 없이 WASM 하강을 검사한다. 두 경우 모두 아래의 모듈 링크를 거친다. 기본 진입 모듈을 고를 수 없는 워크스페이스에서는 각 멤버를 독립적으로 검사한다. [`cli_check_target_e2e.rs`](../../../crates/avocet-cli/tests/cli_check_target_e2e.rs), [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)

- `avocet check --target wasm32-wasip2`는 `wasm_target_diagnostics`와 [`check_wasm_component`](../../../crates/avocet-codegen-mlir/src/lib.rs)(표준 라이브러리 가용성, WIT 생성·검증, MLIR 하강, 코어·컴포넌트 인코딩)를 실행해 `.wasm`·`.wit` 파일을 쓰지 않고 빌드 전에 미지원 기능을 `E4017`(human·AI-JSON)로 진단한다. WIT 이름 충돌에는 위의 `E4027`을 쓴다.
- 함수 본문 하강 실패는 연산 이름 목록이 아닌 발생 단계와 소스 함수의 식별로 구별한다. `build`와 `check`는 같은 하강 오류 변환과 원본 모듈 위치를 사용하고 모든 함수 오류를 보고한다. 소스 위치를 찾지 못한 내부 오류와 링커·WASM 검증 등 도구 오류는 기존 오류 형식과 종료 코드를 유지한다. 성공한 산출물은 바꾸지 않는다.
- 구조체 `invariant`는 MIR이 [불변식 함수](../mir/contract-clauses.md)를 호출해 검사한다. 위반 시 `E3014`로 트랩하고 `avocet.trap.code`에 3014를 남긴다. export의 레코드 매개변수는 진입에서 검사한다. [`wasm_cli_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs), [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)
- 리스트 변경은 공통 [COW 소유권 규약](../memory/copy-on-write.md#list-mutation-ownership)을 따른다. 삽입은 원소를 좁은 배치에 맞춰 저장하고, 제거는 값을 옵션 결과로 이동한 뒤 겹치는 버퍼를 옮긴다. `clear`는 관리 원소를 타입별로 해제한다. [`list_mutation_matrix.avo`](../../../tests/wasm/list_mutation_matrix.avo)와 [`wasm_cli_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)가 네이티브 출력, 경계 트랩과 WASM 힙 회수를 확인한다.
- `f32`·`f64`의 `sqrt()`와 `std.math.sqrt`는 같은 부동소수점 단항 MIR을 거쳐 각각 WASM `f32.sqrt`·`f64.sqrt`로 하강한다. IEEE 특수값과 호출 형태의 일치는 [`std_math_sqrt.avo`](../../../tests/wasm/std_math_sqrt.avo) 및 [`stdlib_math_sqrt_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_math_sqrt_e2e.rs)에서 검사한다.
- 수의 문자열 변환은 런타임의 `$format_int`(부호 있는 정수), `$format_digits`(`u64`), `$format_float`(실수), `$to_fixed`가 맡는다. 결과는 네이티브가 쓰는 Rust `Display`와 바이트까지 같아야 한다.
  - 실수는 임의 정밀도 정수로 자릿수를 구한다(Dragon4). 원래 값으로 되읽히는 가장 짧은 숫자열을 지수 없이 쓰고, `to_fixed`는 정확한 값을 최근접 짝수로 반올림한다. 표를 쓰는 빠른 알고리즘(Ryu 등)은 모듈마다 약 10 KB의 표가 필요해 쓰지 않는다.
  - `f32`의 `print`·보간·`to_fixed`는 네이티브처럼 `f64`로 넓힌 값을 쓴다. `clamp` 진단의 `f32` 경계만 `f32`로 되읽히는 가장 짧은 숫자열을 쓴다.
  - 보간과 `print`가 만든 임시 문자열은 쓴 뒤 해제한다. [`number_text.avo`](../../../tests/wasm/number_text.avo)
- `async fn`은 동기 함수처럼 하강한다. 컴포넌트에는 태스크가 없으므로 `await` 뒤의 취소 검사와 `task.is_cancelled()`는 상수 `false`다. [실행 검증](../../../crates/avocet-cli/tests/async_call_await_e2e.rs)
- `defer` 정리 본문과 LIFO 순서는 MIR 제어 흐름에서 생성한다. WASM은 실행 효과가 없는 정리 표시자를 생략하며 옵션 `?`의 실패 경로에서 반환 타입의 `none`을 만든다. 정수·문자열·레코드·`()` 옵션의 정상 반환·연쇄 전파·조기 전파와 반복문·중첩 블록의 정리 순서는 [`defer_try.avo`](../../../tests/wasm/defer_try.avo)·[`defer_try_control_flow.avo`](../../../tests/wasm/defer_try_control_flow.avo)로 검증한다.
- `Result`의 `?`는 성공 payload를 꺼내고 오류는 반환 `Result` 상자로 전달한다. 원본과 반환 상자의 크기가 다르면 [`ValueLayouts`](../memory/value-layout.md)의 크기로 오류 payload를 재상자화한다. payload를 옮긴 원본 상자는 자식 없이 해제한다. 상자가 공유된 경우 heap payload를 retain하고 단독 상자에서는 소유권을 옮긴다. 레이아웃을 알 수 없으면 빌드를 거부한다. [`result_try.avo`](../../../tests/wasm/result_try.avo)의 두 상자 크기·공유 payload·COW를 네이티브와 비교한다.
- `str.chars()`는 유효한 UTF-8의 선행 바이트에서 코드 포인트 폭을 구하고 해당 바이트를 새 문자열로 복사해 기존 WASM 리스트에 소유 값으로 넣는다. 문자열 헤더의 길이는 바이트 수이며 빈 입력은 빈 리스트다. [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)
- `str.lines()`는 LF를 기준으로 바이트를 나누고 LF 바로 앞의 CR만 제거한다. 마지막 LF 뒤의 빈 항목은 생략하고 나머지 항목은 각각 소유 문자열로 리스트에 넣는다. 단독 CR과 빈 입력도 네이티브 `str.lines()`와 같아야 한다.
- `str.split(sep)`은 비어 있지 않은 UTF-8 구분자를 바이트 단위로 비중첩 검색하고 앞·뒤·연속 구분자의 빈 항목을 보존한다. 빈 구분자는 `chars()`와 같은 코드 포인트 목록을 만든다.
- `str.replace(from, to)`는 `split`과 바이트 일치 검사를 공유해 비중첩 일치를 찾는다. 첫 순회에서 결과 바이트 수를 검사하고 한 번 할당한 다음 두 번째 순회에서 결과를 복사한다. 빈 `from`은 입력의 새 사본이다.
- `contains`·`starts_with`·`ends_with`와 `find`는 같은 바이트 일치 검사를 사용한다. 빈 검색 문자열은 일치하며 `find`는 문자 인덱스가 아닌 UTF-8 바이트 오프셋을 반환한다.
- `slice`는 바이트 오프셋을 입력 범위로 제한한 뒤 UTF-8 코드 포인트 시작으로 내린다. `repeat`는 0 이하의 횟수에 빈 문자열을 반환하고 양수는 결과 크기를 검사한 뒤 한 번 할당해 복사한다.
- `[str].join`은 문자열과 구분자를 빌려 전체 바이트 수를 검사한 뒤 결과 문자열을 한 번 할당한다. 빈 리스트와 빈 구분자를 허용하며 입력 리스트나 원소의 소유권을 가져가지 않는다.
- 문자열 `compare`와 순서 연산은 UTF-8 바이트를 부호 없는 값으로 사전 비교하고, 공통 접두사 뒤에는 길이로 비교한다.
- `to_upper`·`to_lower`는 네이티브와 동일한 Rust 유니코드 대소문자 매핑(다중 코드 포인트 확장과 그리스어 Final Sigma 문맥 규칙 포함)을 [`build.rs`](../../../crates/avocet-codegen-mlir/build.rs)가 빌드 시 생성한 정렬 표에서 검색하며, 각 메서드를 쓰는 모듈에만 해당 표를 한 번 포함한다.
- `pad_left`·`pad_right`는 UTF-8 코드 포인트 수를 세어 부족한 폭만큼 `fill`의 첫 코드 포인트(빈 `fill`이면 ASCII 공백 `' '`)를 채운다. `width`가 문자 수 이하면 입력의 새 사본을 반환하고, 할당 전에 결과 바이트 수 넘침(`pad_chars <= (i32::MAX - 16 - len) / unit_bytes`)을 검사한다.
- `parse_int`는 `__is_int`/`__to_int`로 네이티브 `str::parse::<i64>()`와 같은 규칙(공백 미허용, 선택적 `+`/`-`, 10진 숫자, `i64::MIN..=i64::MAX` 경계)을 구현한다. `parse_float`는 `__is_float`/`__to_float`로 네이티브 `str::parse::<f64>()`와 같은 규칙(10진·지수 표기, 대소문자 무관 `inf`/`infinity`/`nan`, IEEE-754 최근접 짝수 반올림)을 구현하며, [`build.rs`](../../../crates/avocet-codegen-mlir/build.rs)가 생성한 128비트 Eisel-Lemire `5^q` 표(`q = -342..=308`)를 `__to_float`를 쓰는 모듈에만 한 번 포함한다. 검증은 [`string_pad_parse.avo`](../../../tests/wasm/string_pad_parse.avo)에 있다.
- 제네릭 함수와 `impl`의 미구체화 템플릿은 실행 코드로 방출하지 않는다. MIR에서 생성·분석한 구체 인스턴스만 타깃 검사·하강하며, WIT에 제네릭 타입을 직접 노출하지 않는 규칙은 유지한다. [`generic_trait.avo`](../../../tests/wasm/generic_trait.avo)와 [`traits_advanced.avo`](../../../tests/wasm/traits_advanced.avo)에서 직접·제네릭 트레이트 메서드(`mut self`, 다중 바운드 `<T: A + B>`, 힙·`Option`·`Result` 반환)와 제네릭 `impl`을, [`cli_check_target_e2e.rs`](../../../crates/avocet-cli/tests/cli_check_target_e2e.rs)에서 구체 인스턴스 진단을 검사한다.
- `trim`·`trim_start`·`trim_end`는 UTF-8 코드 포인트를 읽고 Unicode `White_Space`를 양쪽 또는 지정된 쪽에서 제거해 새 문자열을 만든다. 공백 구간은 [`build.rs`](../../../crates/avocet-codegen-mlir/build.rs)가 네이티브와 같은 Rust `char::is_whitespace`에서 빌드 시 생성한다. 공백만 있거나 빈 입력인 경우에도 네이티브와 같은 빈 문자열이다.
- 다른 모듈의 공개 `const`는 정의한 모듈이 `ModuleExport`에 계산된 리터럴로 싣고, 가져오는 모듈의 HIR·MIR이 `imported_consts`에 `module.NAME`으로 보관한다. 모든 백엔드가 이 값으로 본문, 파생 상수와 계약식의 참조를 푼다. 구조체 `invariant`는 정의한 모듈의 함수이므로 가져온 모듈의 같은 이름 상수와 섞이지 않는다. 하강 전에 CFG 피연산자의 상수를 리터럴로 바꾸므로 `u64` 비교도 리터럴의 부호를 따른다. [`modules.rs`](../../../crates/avocet-hir/src/modules.rs), [`language_imported_const_e2e.rs`](../../../crates/avocet-cli/tests/language_imported_const_e2e.rs)
- 여러 모듈은 코어 모듈 하나로 링크한다. 하강 전에 [`wasm_link.rs`](../../../crates/avocet-codegen-mlir/src/wasm_link.rs)가 진입 모듈의 MIR에 다른 모듈의 구체 함수와 메서드를 더한다.
  - 이름: 함수는 `module.fn`, 메서드는 `module.Type.method`, 트레이트 메서드는 `module.Type.module--Trait-method`, 제네릭 메서드 인스턴스는 `module.Type<인자>.method`다. 본문의 타입은 진입 모듈의 표기로 바꾼다. 모듈마다 만든 같은 타입의 동등 비교 함수는 하나만 둔다.
  - 상수: 본문과 계약식의 상수는 정의한 모듈의 값으로 먼저 바꾼다.
  - 범위: 진입 모듈의 함수에서 도달하는 본문만 남긴다. 그래서 쓰지 않는 함수의 미지원 기능은 빌드를 막지 않는다. 도달한 본문의 `E4017`은 그 모듈의 소스 위치를 가리킨다.
  - 공개 범위: WIT에는 진입 모듈의 공개 선언과 그 공개 시그니처·필드·분기에서 직접·간접으로 도달하는 다른 모듈의 공개 레코드·enum을 넣는다. 링크한 함수와 공개 시그니처에 나오지 않는 다른 모듈의 타입은 공개하지 않는다. [`wasm_cross_module_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cross_module_e2e.rs)
- 같은 모듈의 전역·지역 `const`(스칼라·문자열·비유한 `f32`/`f64` 특수값 `inf`·`-inf`·`NaN` 포함)는 HIR 상수 평가기로 어휘 블록 범위와 선언 순서에 따라 계산하고, CFG `ConstRef`에 보존된 `(name, decl_span)`으로 이름 가리기를 구별해 리터럴로 하강한다. 평가하지 못한 참조는 빌드에서 거부한다. [`cfg.rs`](../../../crates/avocet-mir/src/cfg.rs), [`lower/consts.rs`](../../../crates/avocet-codegen-mlir/src/lower/consts.rs), [`const_local_and_floats.avo`](../../../tests/wasm/const_local_and_floats.avo)
- 공개 함수는 스칼라, 문자열, 리스트, 튜플, 레코드, enum, 옵션, `Result`를 주고받을 수 있다. `mut` 매개변수의 변경 결과는 WIT 반환값에 들어간다.
- 맵, 함수 값, 제네릭 명명 타입, 값으로 쓰는 `()`는 컴포넌트 인터페이스로 내보낼 수 없다.
- 매개변수와 반환값이 없는 `main`은 `wasi:cli/run`으로 실행한다.
- 파일, 경로, 시간은 [`avocet-wasi`](../../../runtime/avocet-wasi) 컴포넌트를 비공개로 포함해 구현한다. 이 기능을 쓰면 코어 모듈만으로는 실행할 수 없다.
- 파일 접근은 호스트가 열어 준 디렉터리로 제한된다.

시스템 런타임을 다시 만드는 명령은 [크레이트 문서](../../../crates/avocet-codegen-mlir/README.md#webassembly와-wasi)에 있다.

### WASM LLVM Release 연결 계획

이 절은 구현 전 설계다. 현재 `--release --target wasm32-wasip2`는 아래 LLVM 경로를 실행하지 않는다. WASM Release의 목표는 기존 코어 모듈·컴포넌트의 의미와 ABI를 유지하면서 실제 LLVM `-O3`를 적용하는 것이다.

- **선택과 실패:** Debug는 기존 인코더를 유지한다. Release는 WASM 타깃을 지원하는 LLVM 컴파일러와 링커로 사용자 함수 전체를 컴파일한다. 도구 부재, 미지원 연산, 컴파일·링크 실패 또는 검증 오류는 성공한 Release로 보고하지 않는다. 빌드 결과에는 실제 사용한 백엔드와 도구를 표시한다. 기존 `--allow-cranelift-fallback`은 네이티브 Cranelift 정책이므로 WASM 폴백 의미를 암묵적으로 부여하지 않는다.
- **하강과 런타임:** WASM용 LLVM 하강은 위 `ValueLayouts`, 두 워드 값, 트랩, 단일 스레드 RC와 `ReleasePlan`을 따른다. 현재 [WASM 런타임](../../../crates/avocet-codegen-mlir/src/wasm_runtime.wat)의 할당기·프레임 스택·해제·COW·Map과 같은 상태를 사용하는 실행 가능한 링크 단위를 제공하고, LLVM이 생성하는 WASM 보조 함수도 해결한다. 사용자 코드와 런타임은 같은 선형 메모리·전역·초기화 규약을 사용해야 한다. `noalias` 등 최적화 속성은 실제 WASM ABI와 소유권에서 증명된 경우에만 부여한다.
- **인터페이스:** 링크된 코어 모듈의 메모리와 기존 코어 export, `cabi_realloc`, canonical ABI 어댑터·사후 해제 및 WIT를 유지하고, 이를 검증한 뒤 기존 WASI 컴포넌트 구성에 사용한다. 프레임·정적 데이터·힙의 위치가 겹치면 안 된다. 현재 [`emit_wasm32_llvm_ir`](../../../crates/avocet-codegen-mlir/src/wasm_lower.rs)는 분석용이며 실제 WASM 런타임을 링크하지 않는다. 이 IR의 임시 할당기나 네이티브 런타임 선언을 실행용 ABI로 간주하지 않는다.
- **검증:** 실제 LLVM `-O3` 선택과 폴백 부재를 확인한다. 기존 WASM 코어·컴포넌트 테스트 및 네이티브 비교에 더해 스칼라·부동소수점 특수값, 문자열, 리스트, 다중 워드 값, Map·Pool, COW·해제, 트랩, `mut`와 canonical ABI 경계를 양 경로에서 실행한다. 누락 도구, 링커 실패, 미지원 연산과 `check --target`의 동작도 검증한다. Linux 외 플랫폼의 도구 탐색·빌드 결과는 해당 환경에서 별도로 확인한다.
- **성능:** [`solar`](../../../examples/wasm/solar/src/main.avo)의 `step_asteroids`와 `write_positions` 및 기존 WASM 워크로드를 기존 인코더와 동일한 환경에서 비교한다. 반복 측정한 실행 시간과 메모리, 생성 코드 크기, 남은 경계·COW 검사를 기록한다. 실제 LLVM 선택과 의미 일치 없이 속도 수치만으로 완료를 판정하지 않는다.

### WASM 함수 값

- 게스트의 함수 값은 일반 참조 카운트 객체다. payload의 0과 4바이트 위치에 각각 비공개 `funcref` 테이블 슬롯과 정적 캡처 해제 설명자의 `i32` 주소를 두고, 8바이트부터 [`ValueLayouts`](../memory/value-layout.md)의 튜플 배치로 캡처를 저장한다. 캡처가 없거나 모두 단순 값이면 빈 해제 설명자를 사용한다.
- MIR에서 구체화한 대상 함수별로 어댑터 하나를 생성한다. 모듈 링크는 함수 값이 가리키는 대상을 직접 호출과 같은 규칙으로 이름 해석하고 도달 가능한 본문에 포함한다. 어댑터 이름은 소스에 노출하지 않으며 내부 테이블의 슬롯으로만 식별한다.
- `call_indirect`는 클로저 포인터를 첫 인자로 받고 나머지 인자와 반환값에는 기존 WASM 함수 ABI의 타입과 워드 수를 쓴다. `()` 반환은 호출 어댑터에서 기존 MLIR의 단위 값인 `i64` 0으로 나타낸다. 어댑터가 선언된 폭으로 캡처를 읽어 대상 함수 인자 뒤에 붙인다.
- 생성 시 관리 캡처의 참조를 추가하고 간접 호출은 클로저와 인자를 빌린다. 어댑터는 대상 함수가 소유하는 관리 인자에만 참조를 추가한다. 마지막 참조를 해제할 때 객체의 설명자에서 환경 필드들을 찾아 일반 해제 작업 목록에 넣는다. 리스트·레코드·태그 값·맵·풀의 함수 값도 이 동적 설명자에 도달한다. 이 규칙은 [네이티브 함수 값 설계](function-values.md)의 소유권과 같다.
- 테이블 어댑터는 실제 WASM 타입으로 전달하므로 모든 인자를 공통 워드 배열로 상자화하는 방식보다 변환과 임시 저장을 줄인다. WASM 선형 메모리의 슬롯과 정적 설명자 주소를 사용해 네이티브 함수 주소나 런타임 descriptor ABI에 의존하지 않는다. 공개 WIT 시그니처의 함수 값은 기존 `E4017` 계약을 따른다.

### WASM 트랩 진단

검사마다 런타임에 트랩 함수가 있다. 이 함수는 전역을 갱신하고, 표준 오류에 메시지 한 줄을 쓴 뒤 `unreachable`로 끝난다.

- **메시지:** 네이티브 실행 파일([`avocet_aot_trap`, `avocet_trap_list_bounds`](../../../runtime/avocet-rt/src/aot.rs))과 같은 문구와 필드를 쓴다. 네이티브 트랩 표의 번호인 `(trap_id=…, call_site=…)`는 WASM에 대응하는 표가 없어 뺀다. `E3024`는 횟수의 값·타입, 왼쪽 타입과 폭을, `E3025`는 두 경계의 값과 타입을, `E3023`은 위치, 인덱스와 길이를 담는다. 문구는 [`wasm_runtime.wat`](../../../crates/avocet-codegen-mlir/src/wasm_runtime.wat)의 데이터에 있고, 타입 번호는 네이티브 하강의 `numeric_type_code`와 같다.
- **WASM 전용:** 할당 한도와 `memory.grow` 실패는 `out of memory`, 프레임 스택의 넘침은 `stack overflow`를 쓴다. 두 메시지는 힙과 프레임 스택을 쓰지 않고 출력한다. 호스트의 호출 스택 넘침은 엔진이 직접 중단하므로 메시지가 없다.
- **호스트 의존성:** `main`이 있는 프로그램과 `print`를 쓰는 모듈만 `fd_write`를 가져와 메시지를 쓴다. 출력하지 않는 라이브러리 모듈은 WASI 없이 쓸 수 있도록 가져오기를 추가하지 않고, 함수 이름과 전역만 남긴다. 이때 메시지 함수의 본문은 비어 있다.
- **함수 이름과 전역:** 함수 이름(`E3024: invalid_shift_count` 등)은 호스트 backtrace에 표시된다. `avocet.trap.code`에는 `E3014`, `E3023`, `E3026`의 코드가 남고 다른 트랩은 0으로 지운다. `E3023.index_out_of_bounds.` 뒤에 `index`, `len`(i64), `line`, `col`(i32)을 붙인 전역에는 마지막 값이 남는다. 이 전역들은 코어 인스턴스의 정보이며 WIT에는 없다.
- **호스트 오류:** 표준 오류에 쓰지 못하면 메시지를 포기하고 원래 트랩을 낸다.
- **비용:** 인자 계산과 호출은 실패 경로에만 있다. 메시지와 형식화 코드는 도달하는 모듈에만 들어간다.

### WASM 공통 메모리 관리

문자열, List, Record, Tuple, Enum, Optional/Result, Pool, Map은 할당·RC·해제를 하나의 런타임에서 공유한다. 런타임은 [`wasm_runtime.wat`](../../../crates/avocet-codegen-mlir/src/wasm_runtime.wat)이고 [`build.rs`](../../../crates/avocet-codegen-mlir/build.rs)가 컴파일러를 빌드할 때 조립한다. 모듈에는 실제로 호출하는 함수만 들어간다. 블록·객체·디스크립터·Map의 바이트 배치는 그 파일의 머리 주석이 정한다.

선형 메모리의 구역은 다음 순서다.

| 구역 | 범위 | 내용 |
| --- | --- | --- |
| 고정 | `0`~`1056` | 호스트 호출용 임시 공간, 할당기의 빈 목록 |
| 프레임 스택 | `1056`~`1 MiB` | [스택 승격](../memory/stack-promotion.md)한 객체와 주소가 필요한 슬롯. 아래로 자란다. |
| 정적 데이터 | `1 MiB`부터 | 문자열 리터럴, 유니코드·실수 표, 해제 디스크립터 |
| 힙 | 정적 데이터 뒤 | 할당기가 관리한다. |

- **프레임 스택:** 함수는 필요한 크기를 진입할 때 한 번 확보하고 반환할 때 돌려준다. 반복문 안의 객체도 같은 자리를 다시 쓴다. 구역을 넘으면 고정 영역을 덮어쓰기 전에 트랩한다.
- **할당기:** 크기별 빈 목록에서 블록을 찾고, 남는 부분은 나누며, 해제한 블록은 앞뒤의 빈 블록과 합친다. 힙 끝의 빈 블록은 힙 끝을 되돌린다. 크기 계산의 넘침과 `memory.grow` 실패는 트랩한다. 선형 메모리는 줄일 수 없으므로 해제의 효과는 페이지 반환이 아니라 재사용이다.
- **참조 횟수:** 헤더의 `0`은 소유자 하나, 양수는 추가 소유자 수, 음수는 참조 횟수로 해제하지 않는 객체다. 정적 문자열과 프레임 스택의 객체는 주소로 구별해 해제하지 않는다.
- **타입별 해제:** 네이티브와 같은 [`ReleasePlan`](../memory/release-plan.md)에서 타입마다 정적 디스크립터를 만들고, 런타임 함수 하나가 이를 해석한다. 타입별 해제 함수를 생성하지 않으므로 타입이 늘어도 데이터만 늘고, 간접 호출이 필요 없다. 관리할 자식이 없는 타입은 디스크립터를 공유한다. 디스크립터가 없는 타입의 해제는 빌드 오류다.
- **깊이:** 죽은 객체는 자신의 헤더로 연결한 작업 목록에서 차례를 기다린다. 해제는 값의 중첩 깊이와 무관하게 호출 스택과 추가 메모리를 쓰지 않는다. 의미는 [지연 해제](../memory/deferred-drop.md)와 같다.
- **canonical ABI:** `cabi_realloc`은 같은 할당기를 쓰고 정렬, 기존 내용 복사, 크기 0 계약을 지킨다. 래퍼는 호스트가 인자로 넘긴 버퍼와 빌린 인자를 호출이 끝나면 해제한다. 메모리로 반환하는 결과는 `cabi_post_<이름>`이 해제한다. 호스트가 결과를 다 읽은 뒤 이 함수를 부르며, Component Model 호스트는 자동으로 부른다.
- **계측:** 컴파일할 때 [`AVOCET_WASM_HEAP_STATS=1`](../../reference/environment-variables.md#테스트)을 주면 할당·해제·재사용 횟수, live·peak 바이트와 페이지 수를 `main` 뒤에 출력하고, 해제한 메모리를 덮어써 무효 접근을 드러낸다. 지정하지 않은 빌드에는 관련 코드가 없다.

### WASM Map

언어 동작은 [범용 Map 저장 계약](../memory/generic-map-value-storage.md)과 [구조적 동등 비교](../../rfcs/0019-structural-value-comparison.md#map-구조적-비교)를 따른다. 게스트 Map은 컴포넌트 인터페이스로 노출하지 않는다.

- **저장소:** Map 객체는 항목 수, capacity, 테이블 주소, 삭제 표시 수, 키 종류, 값의 크기와 값 디스크립터를 가진다. 테이블은 한 블록이며 키(8바이트씩), 값, 해시(4바이트씩)의 배열 순서다. 빈 Map은 테이블을 할당하지 않는다. 값은 [`ValueLayouts`](../memory/value-layout.md)의 크기로 저장하므로 `()`는 0바이트이고 `Id<T>`는 두 워드를 모두 보존한다. 조회 결과는 값의 주소이고 부재는 주소 0이므로, 크기가 0인 값과 저장된 `none`을 부재와 구별한다.
- **키와 탐색:** 열린 주소법과 선형 탐색을 쓴다. `i64`·`bool`은 값으로, `str`은 UTF-8 바이트로 해시하고 비교한다. 해시 칸의 0은 빈 칸, 1은 삭제됨이고 실제 해시는 2 이상이다. 해시에 임의의 씨앗을 쓰지 않으므로 같은 프로그램의 방문 순서는 매번 같지만, 언어는 순서를 보장하지 않는다.
- **재해시:** capacity는 8 이상의 2의 거듭제곱이다. 새 키를 넣기 전에 `(항목 + 삭제됨 + 1) × 4 > capacity × 3`이면 재해시한다. 항목만으로 이 한도를 넘으면 capacity를 두 배로 늘리고, 아니면 같은 크기에서 삭제 표시를 없앤다. 따라서 빈 칸이 항상 있어 탐색이 끝난다. 재해시는 소유권을 옮기며 키를 다시 해시하지 않는다. 삭제는 테이블을 줄이지 않고, 다음 칸이 비어 있으면 삭제 표시도 남기지 않는다.
- **소유권:** 삽입은 키와 값의 소유권을 받는다. 이미 있는 키는 기존 키를 유지하고 받은 키와 기존 값을 해제한다. `get`은 값을 retain하고, `remove`는 키를 해제하고 값을 옮긴다. 마지막 참조는 사용 중인 칸의 키와 값, 테이블, 객체를 해제한다.
- **COW와 순회:** 단독 소유 Map은 제자리에서 바꾼다. 공유 Map은 크기를 검사한 뒤 테이블 전체를 같은 위치 관계로 복사해 해시와 삭제 표시를 보존한다. 문자열 키나 관리형 값이 있을 때만 점유 칸을 순회하고 필요한 참조를 retain한다. 순회는 공통 MIR의 [`lower_map_for`](../../../crates/avocet-mir/src/cfg_builder.rs)가 보존한 Map과 `keys()` 목록을 쓰므로, 본문에서 원본을 바꿔도 방문 집합이 바뀌지 않는다. `enumerate()`도 같은 경로다.
- **동등 비교:** 길이가 다르면 거짓이다. 그 밖에는 한쪽의 칸을 직접 순회하며 다른 쪽을 빌려 조회하고 값에 생성된 비교 함수를 적용한다. 할당과 RC 변경이 없고 첫 불일치에서 끝난다. 주소가 같아도 값을 비교하므로 NaN을 담은 Map은 자신과 같지 않다.
- **키 부재:** `map[key]`의 키가 없으면 `E3099: map key not found` 이름의 함수에서 트랩한다.
- **코드 크기:** 저장과 해제는 모든 값 타입이 같은 런타임 함수를 쓰고, 값 타입마다 늘어나는 것은 디스크립터와 사용 위치의 코드, 비교 함수다. [측정값](../../reports/benchmarks/0.1.7-w11-wasm-memory-and-map.md#코드-크기)

## Testing and Verification

메모리 관리와 Map은 다음 테스트가 검사한다.

| 대상 | 테스트 |
| --- | --- |
| 실행 픽스처의 네이티브 일치, 종료 시 live 0바이트, 할당과 해제 횟수 일치 | [`wasm_cli_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)의 `wasm_fixtures_match_native_and_release_their_heap` |
| 반복 횟수와 무관한 페이지 수 | [`memory_reuse.avo`](../../../tests/wasm/memory_reuse.avo), 같은 파일의 `wasm_memory_does_not_grow_with_the_number_of_rounds` |
| Map 연산·재해시·COW·순회 중 변경 | [`map_values.avo`](../../../tests/wasm/map_values.avo) |
| 값 타입 행렬 | [`collections_map_matrix_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs)의 `matrix_passes_on_wasm32_wasip2` |
| 함수 값 | [함수 값 명세](../../spec/avocet-spec.ko.md#2-기본-문법-및-타입-치트시트), [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs), [`wasm_function_values_e2e.rs`](../../../crates/avocet-cli/tests/wasm_function_values_e2e.rs) |
| Map 동등 비교 | [`language_scalar_and_variant_equality_e2e.rs`](../../../crates/avocet-cli/tests/language_scalar_and_variant_equality_e2e.rs), [`language_generated_equality_functions_e2e.rs`](../../../crates/avocet-cli/tests/language_generated_equality_functions_e2e.rs), 비교 함수의 무할당·무RC는 [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs) |
| 컴포넌트 경계의 해제 | [`host_component.py`](../../../tests/wasm/host_component.py)의 `memory` 모드(8 MiB 제한에서 1,000회 왕복) |
| 수의 문자열 변환 | [`number_text.avo`](../../../tests/wasm/number_text.avo)(특수값, 경계, 반올림, 자릿수), 미지원 형식 지정은 `wasm_cli_e2e.rs`의 `numeric_unsupported_*` |
| 트랩 메시지의 네이티브 일치와 함수 이름 | `wasm_cli_e2e.rs`의 `numeric_*`·`trap_message_*`, 메모리 한도는 `trap_messages_of_memory_limits` |
| 표준 오류를 일부만 쓰거나 실패하는 호스트, `E3026` | [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)의 `wasm_trap_messages_do_not_depend_on_the_host` |
| 다른 모듈 타입의 WIT 방출·canonical ABI·충돌(`E4027`)·미지원(`E4017`) | [`wasm_wit_foreign_types_e2e.rs`](../../../crates/avocet-cli/tests/wasm_wit_foreign_types_e2e.rs) |

[`wasm_cli_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)가 Wasmtime에서 실행하고, 공개 예제의 결과를 네이티브와 비교한다. [`cli_check_target_e2e.rs`](../../../crates/avocet-cli/tests/cli_check_target_e2e.rs)는 단일 파일·다중 패키지 워크스페이스에서 `avocet check --target wasm32-wasip2`의 사전 진단(`E4017` human·AI-JSON, span 일치, 산출물 미생성)과 네이티브 교차 타깃 선택을 검사한다. RFC-0022 수치 행렬 [`numeric_contract.avo`](../../../tests/wasm/numeric_contract.avo)의 출력과 `E3020`·`E3021`·`E3024`·`E3025` 트랩 메시지는 JIT와 같아야 하며, WASM이 지원하지 않는 형식 지정은 빌드 오류여야 한다. CI는 `AVOCET_REQUIRE_WASMTIME=1`로 건너뛰지 못하게 한다. 슬롯을 로컬로 둘지 정하는 규칙과 오프셋 속성이 없는 필드 접근의 거부는 `wasm_emit.rs`의 단위 테스트가 검사한다. 한 워드보다 좁은 필드가 컴포넌트 경계를 넘는 값은 [`memory_multiword_boxes_closures_e2e.rs`](../../../crates/avocet-cli/tests/memory_multiword_boxes_closures_e2e.rs)가 Node.js에서 검사한다. Enum 생성자의 retain은 [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)가, 반환된 좁은 정수·generic Record field·`()` 인자는 [`language_scalar_and_variant_equality_e2e.rs`](../../../crates/avocet-cli/tests/language_scalar_and_variant_equality_e2e.rs)가 검사한다.

## Implementation Status

위 인터페이스가 구현되어 있다. 지원 범위는 [타깃 지원표](../../reference/target-support.md)에 있다.

## Known Limitations

- 계약·불변식·assert·맵·풀 트랩 메시지에는 소스 위치가 없다. AI-JSON 진단은 만들지 않는다.
- 출력하지 않는 라이브러리 모듈은 트랩 메시지를 쓰지 않는다([WASM 트랩 진단](#wasm-트랩-진단)).
- 보간의 명시적 형식 지정(`"{x:.2}"`, `"{n:5}"`)은 모든 타입에서 빌드 오류(`E4017`)다.
- 트랩한 호출이 할당한 메모리는 해제하지 않는다. canonical 래퍼는 프레임 스택을 처음으로 되돌리지만, 코어 모듈의 `main`을 트랩 뒤 다시 부르는 호스트는 새 인스턴스를 써야 한다.
- 코어 모듈의 export를 직접 부르는 호스트는 결과를 읽은 뒤 `cabi_post_<이름>`을 불러야 메모리가 회수된다.

COR-1의 필수 비교 테스트 결과는 [Wasmtime 검증 보고서](../../reports/release-validation/0.1.2-w3-wasmtime-verification.md)에 기록한다. 나머지 네이티브 동작 차이는 [기술 부채](../../roadmap/technical-debt.md)로 관리한다.

서브프로세스, 네트워크, 비동기 파일 I/O, C·Python FFI는 지원하지 않는다. 함수 값은 게스트 내부에서 쓸 수 있다. 지원하지 않는 호출 ABI·캡처 레이아웃과 공개 WIT 경계의 함수 값은 소스 위치와 함께 `E4017`을 보고한다. 리스트 고차 메서드의 람다는 반복문으로 펼친다.

## Related Documents

[값 표현](value-representation.md) · [런타임 구조](../../architecture/runtime.md)

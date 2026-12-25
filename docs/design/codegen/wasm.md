---
title: WebAssembly 백엔드
id: DESIGN-CG-005
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-26
related: [ARCH-COMP-001, ARCH-RT-001, DESIGN-CG-001, DESIGN-MEM-006]
---

# WebAssembly 백엔드

## Overview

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
- 소유권 규약은 네이티브와 같다. `Some`·`Ok`·`Err`는 인자를 소유하고, 사용자 Enum 생성자는 인자를 빌리므로 저장하는 heap payload를 retain한다. 메모리를 해제하지 않아도 재사용(FBIP)과 COW가 참조 횟수로 판단하므로, retain을 빠뜨리면 살아 있는 payload를 덮어쓴다.
- 메모리의 `i8`·`i16`은 부호 없이 읽힌다. 반환 슬롯을 포함해 부호 있는 타입의 슬롯은 읽은 뒤 부호를 복구한다.
- generic Record의 field 타입은 타입 인자를 대입한 인스턴스 타입이다.
- 크기가 0인 원소(`()`)는 리스트 리터럴에서도 저장하지 않는다([값 배치](../memory/value-layout.md)). 값은 `i64` 0이지만 간격이 1바이트라, 저장하면 버퍼 끝을 넘어 선형 메모리 끝에서 trap이 난다. [실행 검증](../../../tests/llvm_values/zero_sized_list_literals.avo)
- 주소가 스칼라 `memref.load`·`memref.store` 밖으로 나가지 않는 0차원 `memref.alloca` 슬롯은 WASM 로컬로 둔다. 호출 인자, 분기·`yield` 값, 반환값, 커널 캡처로 쓰이거나 다른 슬롯에 저장되는 슬롯만 선형 메모리에 할당한다. `i1`·`i8`·`i16` 슬롯은 저장할 때 메모리 저장과 같은 폭으로 잘라 읽는 값이 같게 한다. [`register_scalar_slots`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)
- 검사된 정수 곱셈은 넘침 조건을 분기 없이 계산한 뒤 트랩 분기 하나만 둔다. 중첩 분기로 나누면 Wasmtime이 분기마다 피연산자를 다시 계산했다.
- `i32` 워드는 `i32`와 `u32`를 구별하지 않는다. MLIR 하강은 RFC-0022 시프트(`avocet.checked_shift`), `clamp`(`avocet.checked_clamp`), `print` 인자, `i64`·`u64`·`f32`·`f64` 변환의 좁은 정수를 선언된 부호로 `i64`까지 넓히고, 결과를 다시 선언 폭으로 좁힌다. 시프트 횟수는 부호 없는 64비트 값으로 `width`와 비교하므로 음수 횟수도 `E3024`가 되며, 검사가 시프트보다 먼저 실행되어 WASM의 횟수 마스킹이 적용되지 않는다. 실수에서 정수로의 변환은 네이티브와 같이 `i64`로 포화하고, `u64` 변환은 `i64`와 같은 비트로 범위 검사 없이 변환한다. [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs), [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)

## Interfaces and Contracts

- `avocet check --target wasm32-wasip2`는 `wasm_target_diagnostics`와 [`check_wasm_component`](../../../crates/avocet-codegen-mlir/src/lib.rs)(표준 라이브러리 가용성, WIT 생성·검증, MLIR 하강, 코어·컴포넌트 인코딩)를 실행해 `.wasm`·`.wit` 파일을 쓰지 않고 빌드 전에 `E4017`(human·AI-JSON)로 진단한다.
- `defer` 정리 본문과 LIFO 순서는 MIR 제어 흐름에서 생성한다. WASM은 실행 효과가 없는 정리 표시자를 생략하며 옵션 `?`의 실패 경로에서 반환 타입의 `none`을 만든다. 정수·문자열·레코드·`()` 옵션의 정상 반환·연쇄 전파·조기 전파와 반복문·중첩 블록의 정리 순서는 [`defer_try.avo`](../../../tests/wasm/defer_try.avo)·[`defer_try_control_flow.avo`](../../../tests/wasm/defer_try_control_flow.avo)로 검증한다.
- `Result`의 `?`는 성공 payload를 꺼내고 오류는 반환 `Result` 상자로 전달한다. 원본과 반환 상자의 크기가 다르면 [`ValueLayouts`](../memory/value-layout.md)의 크기로 오류 payload를 재상자화한다. WASM RC 감소는 payload를 재귀 해제하지 않으므로, 상자가 공유된 경우 heap payload를 retain하고 단독 상자에서는 소유권을 옮긴다. 레이아웃을 알 수 없으면 빌드를 거부한다. [`result_try.avo`](../../../tests/wasm/result_try.avo)의 두 상자 크기·공유 payload·COW를 네이티브와 비교한다.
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
- 제네릭 함수와 `impl`의 미구체화 템플릿은 실행 코드로 방출하지 않는다. MIR에서 생성·분석한 구체 인스턴스만 타깃 검사·하강하며, WIT에 제네릭 타입을 직접 노출하지 않는 규칙은 유지한다. [`generic_trait.avo`](../../../tests/wasm/generic_trait.avo)와 [`traits_advanced.avo`](../../../tests/wasm/traits_advanced.avo)에서 직접·제네릭 트레이트 메서드(`mut self`, 다중 바운드 `<T: A + B>`, 힙·`Option`·`Result` 반환)와 제네릭 `impl`을, [`check_target_e2e.rs`](../../../crates/avocet-cli/tests/check_target_e2e.rs)에서 구체 인스턴스 진단을 검사한다.
- `trim`·`trim_start`·`trim_end`는 UTF-8 코드 포인트를 읽고 Unicode `White_Space`를 양쪽 또는 지정된 쪽에서 제거해 새 문자열을 만든다. 공백 구간은 [`build.rs`](../../../crates/avocet-codegen-mlir/build.rs)가 네이티브와 같은 Rust `char::is_whitespace`에서 빌드 시 생성한다. 공백만 있거나 빈 입력인 경우에도 네이티브와 같은 빈 문자열이다.
- 같은 모듈의 전역·지역 `const`(스칼라·문자열·비유한 `f32`/`f64` 특수값 `inf`·`-inf`·`NaN` 포함)는 HIR 상수 평가기로 어휘 블록 범위와 선언 순서에 따라 계산하고, CFG `ConstRef`에 보존된 `(name, decl_span)`으로 이름 가리기를 구별해 리터럴로 하강한다. 평가하지 못한 참조는 빌드에서 거부한다. [`cfg.rs`](../../../crates/avocet-mir/src/cfg.rs), [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs), [`const_local_and_floats.avo`](../../../tests/wasm/const_local_and_floats.avo)
- 공개 함수는 스칼라, 문자열, 리스트, 튜플, 레코드, enum, 옵션, `Result`를 주고받을 수 있다. `mut` 매개변수의 변경 결과는 WIT 반환값에 들어간다.
- 맵, 함수 값, 제네릭 명명 타입, 값으로 쓰는 `()`는 컴포넌트 인터페이스로 내보낼 수 없다.
- 매개변수와 반환값이 없는 `main`은 `wasi:cli/run`으로 실행한다.
- 파일, 경로, 시간은 [`avocet-wasi`](../../../runtime/avocet-wasi) 컴포넌트를 비공개로 포함해 구현한다. 이 기능을 쓰면 코어 모듈만으로는 실행할 수 없다.
- 파일 접근은 호스트가 열어 준 디렉터리로 제한된다.

시스템 런타임을 다시 만드는 명령은 [크레이트 문서](../../../crates/avocet-codegen-mlir/README.md#webassembly와-wasi)에 있다.

### WASM 공통 메모리 관리 설계 초안

이 절은 Map에 선행하는 공통 기반의 계획이며 현재 구현된 기능이 아니다. 문자열, List, Record, Tuple, Enum, Optional/Result 및 Map을 같은 할당·RC·해제 기반의 소비자로 다룬다. 객체별 payload 배치는 각 타입의 계약과 [`ValueLayouts`](../memory/value-layout.md)를 따른다.

- **현재 상태:** [`cabi_realloc`과 RC 감소](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)는 단조 할당하며 마지막 참조의 payload를 순회하거나 메모리를 회수하지 않는다. `keys()` 리스트뿐 아니라 기존 힙 객체도 현재는 사용이 끝난 블록을 재사용하지 못한다. 선형 메모리 페이지는 축소할 수 없으므로 목표는 페이지 반환이 아니라 해제 블록의 재사용이다.
- **공통 할당기:** 게스트 할당에 크기와 정렬을 추적하는 free list를 사용하고 블록 분할, 인접 블록 병합, 크기·주소 넘침 및 `memory.grow` 실패를 처리한다. `cabi_realloc`의 정렬, 기존 내용 복사 및 크기 0 계약을 유지한다. canonical ABI에서 할당한 블록은 지정된 수명과 소유권이 끝난 후에만 반환하며, 정적 데이터나 할당기 소유가 아닌 영역은 반환하지 않는다. 객체 헤더와 내부 버퍼도 같은 할당기에서 관리한다.
- **공통 RC와 타입별 해제:** 현재 힙 헤더의 `0`은 살아 있는 소유 참조 하나를 뜻한다. 공유 참조를 놓을 때는 카운트만 감소시키고 마지막 참조를 놓을 때는 타입별 해제 계획을 실행한다. 각 타입의 계획은 `ValueLayouts`와 공통 소유권 계획을 사용해 초기화된 소유 자식만 한 번 놓고 객체 및 별도 버퍼를 반환한다. 문자열은 버퍼를, List는 소유 원소와 버퍼를, Record·Tuple은 소유 필드를, Enum·Optional·Result는 활성 payload만 처리한다. `Id<T>`의 두 워드는 참조로 해석하지 않는다. 정적 값과 비소유 참조는 해제하지 않으며 재사용 전 모든 빌림이 끝나야 한다.
- **깊이와 재사용:** 마지막 참조의 자식은 [지연 해제 계약](../memory/deferred-drop.md)에 따라 작업 목록으로 처리해 값의 중첩 깊이와 무관하게 호출 스택을 제한한다. FBIP로 재사용할 객체는 반환하지 않고, 이동한 payload는 다시 해제하지 않는다. 현재 `Result ?`의 단독 상자에서 payload를 옮기는 경로와 공유 상자의 retain, `wasm_rc_drop_reuse` 및 COW를 새 해제와 함께 검증한다.
- **검증:** Map 없이도 문자열·List·Record·Tuple·Enum·Optional/Result의 공유, 마지막 참조, 활성 payload, 깊은 중첩, FBIP와 COW를 Wasmtime에서 검사한다. canonical ABI의 할당·재할당·해제, 정렬, 호스트 경계 수명과 기존 코어·컴포넌트 회귀를 확인한다. 할당·해제·재사용 횟수, live/peak 바이트와 `memory.size`를 계측해 고정 크기 반복 워크로드가 예열 후 정체하는지, 다양한 크기의 교차 할당과 실패 경로에서 안전한지 확인한다. 공통 기반은 이 검증을 거친 뒤 Map에 연결한다.

### WASM Map 구현 설계 초안 (`0.1.7-w11`)

이 절은 구현 전 설계이며 아래 연산이 현재 지원된다는 뜻은 아니다. 언어 동작은 [범용 Map 저장 계약](../memory/generic-map-value-storage.md)과 [구조적 동등 비교](../../rfcs/0019-structural-value-comparison.md#map-구조적-비교)를 따른다. 게스트 Map은 컴포넌트 인터페이스로 노출하지 않는다.

- **저장소:** Map 값은 기존 힙 객체처럼 payload 앞 8바이트에 단일 스레드 RC 헤더가 있는 선형 메모리 주소다. payload에는 key 종류, 항목 수, capacity와 버킷 저장소 주소 및 값 레이아웃 정보를 둔다. 버킷은 빈 칸·사용 중·삭제됨을 구분하고 key와 `ValueLayouts`의 크기·정렬을 따르는 값 슬롯을 담는다. `()` 슬롯은 0바이트이며 점유 상태와 별도로 판단한다. `Id<T>`처럼 두 워드인 값은 두 워드를 모두 보존한다. 주소·크기 계산과 확장 전에는 32비트 선형 메모리 한계와 곱셈·덧셈 넘침을 검사한다.
- **키와 재배치:** `i64`·`bool`은 값으로, `str`은 UTF-8 바이트 내용으로 해시하고 비교한다. 동일 문자열은 주소가 달라도 같은 키다. 열린 주소법의 삭제 표시는 탐색을 끊지 않으며, 삽입 전 capacity와 삭제 표시에 따른 재해시를 처리해 빈 칸을 보장한다. 재배치는 소유권을 복제하지 않고 이동한다. 순서는 계약에 포함하지 않는다.
- **테이블 정책 초안:** 최소 capacity는 8, 그 이후는 2의 거듭제곱으로 유지한다. 신규 삽입 전에 `(사용 중 + 삭제됨 + 1) * 4 > capacity * 3`이면 재해시한다. 이때 `(사용 중 + 1) * 4 > capacity * 3`이면 capacity를 2배로 늘리고, 아니면 같은 capacity에서 삭제 표시를 없앤다. 삭제는 즉시 축소하지 않는다. 비교식은 넘치지 않는 넓은 정수로 계산하고 최대 capacity를 넘으면 할당 전에 트랩한다. 수치는 초기 정책이며 충돌·삭제 패턴과 성능 측정으로 검증한다.
- **타입과 소유권:** `MapValuePlan`과 `ValueLayouts`에서 얻은 구체 타입의 크기·정렬과 소유권 계획을 코드 생성에 전달한다. 네이티브 callback 포인터 대신 WASM에서 구체 타입별 정적 코드를 사용한다. 소유 조회와 공유 Map 복사는 저장 값의 독립 소유권을 만들고, 삭제는 값을 이동한다. 중복 삽입은 기존 키를 유지하고 기존 값을 교체한다. 문자열 키와 참조를 포함하는 값은 각 경로에서 기존 WASM RC 규약을 지킨다. 현재 WASM은 일반 힙을 회수하지 않더라도 RC가 COW와 재사용을 결정하므로 복제·교체·삭제의 RC 전이를 생략할 수 없다.
- **COW와 순회:** 고유 Map은 제자리 변경하고 공유 Map은 각 항목의 소유권을 복제한 새 테이블로 분기한다. [`lower_map_for`](../../../crates/avocet-mir/src/cfg_builder.rs)는 source를 한 번 평가하고 보존한 Map과 소유 키 목록으로 순회한다. 따라서 `keys()`와 소유 조회를 같은 스냅샷에 연결하고, 본문에서 원본을 변경해도 방문 집합이 바뀌지 않아야 한다. `enumerate()`도 공통 MIR의 Map 순회와 같은 항목 의미를 따른다.
- **공통 메모리 관리 연동:** 위 공통 기반의 타입별 해제와 할당·재사용을 사용한다. 마지막 Map 참조는 사용 중 버킷의 소유 문자열 키와 값 각각을 한 번 해제한 뒤 버킷과 Map 블록을 반환한다. 이동한 값과 빈 칸·삭제 표시는 해제하지 않는다. 재해시는 항목 소유권을 새 버킷으로 이동한 뒤 이전 버킷만 반환하고, COW 원본은 마지막 참조가 사라질 때 해제한다. `keys()`의 문자열 키는 소유 참조이며 마지막 리스트 참조에서 공통 리스트 해제 경로가 원소·버퍼·리스트를 반환한다. 순회 스냅샷은 마지막 사용까지 소유 참조를 유지한다.
- **동등 비교:** 길이가 다르면 즉시 거짓이다. 그 밖에는 한쪽의 사용 중 버킷을 직접 순회해 다른 쪽을 빌려 조회하고 대응 값에 생성된 비교 함수를 적용한다. 존재 여부는 값과 별도로 나타내 `none`과 부재를 구별한다. 비교 중 키 목록·임시 Map·소유 값을 만들거나 RC를 변경하지 않는다. 주소가 같아도 값을 비교하므로 NaN은 자신과 같지 않다.
- **하강 접점:** [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)의 Map 생성·삽입·조회·메서드 및 `make_unique`에 필요한 레이아웃과 소유권 정보를 WASM에도 전달하고, [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)가 해당 연산과 `avocet.map_eq`를 방출한다. 공통 MIR 순회의 `value.__map_get`도 지원해야 한다. 해당 경로를 실제로 지원하고 검증하기 전에는 [`codegen_support.rs`](../../../crates/avocet-mir/src/codegen_support.rs)의 미지원 진단을 제거하지 않는다.
- **검증:** 빈 Map, 중복·충돌·삭제 후 재삽입과 확장, 세 키 타입, 0·1·2워드 및 참조 보유 값, 중첩 Map, 부재와 `Some(none)`, 공유 Map의 변경과 순회 중 변경을 네이티브와 Wasmtime에서 비교한다. 동등 비교는 삽입 순서, 길이·키·값 불일치, NaN·signed zero 및 중첩 값과 무할당·무RC 변경을 확인한다. 코어와 컴포넌트 실행 및 `check --target` 진단도 확인한다.
- **메모리 검증:** Wasmtime에서 할당·해제·재사용 횟수와 live/peak 바이트, `memory.size` 페이지 수를 계측한다. 고정 최대 크기의 삽입·삭제·재해시, `keys()`·순회, 공유 COW 생성·폐기를 각각 예열 뒤 반복하고 1배·10배 반복에서 live 바이트가 기준으로 돌아오며 페이지 수가 더 늘지 않는지 확인한다. 별도로 증가하는 최대 입력, 동시 생존 스냅샷, 중첩 값, 다양한 크기의 블록 교차 할당 및 메모리 확장 실패를 시험해 재사용·단편화와 실패 경로를 확인한다. 이 정체 조건은 고정 워크로드에 대한 검사이며 모든 할당 패턴의 상한을 뜻하지 않는다. RC와 정확히 한 번의 해제, 살아 있는 별칭의 COW 및 무효 주소 접근도 검증한다.
- **성능과 코드 크기 검증:** 기본 삽입·조회·삭제, COW, `keys()`·순회, 동등 비교를 크기·키/값 타입·충돌·불일치 위치·공유 여부별로 측정하고 실행 시간, peak/live 메모리, 할당·재사용 횟수를 기록한다. 동일 환경의 네이티브와 WASM 결과를 제시하되 실행 엔진 차이를 구별한다. 단일 타입에서 다수의 서로 다른 Map 값 타입으로 늘린 모듈의 코어·컴포넌트 바이트 크기를 비교해 공통 helper와 타입별 코드의 증가분을 기록하고, 동일 구체 타입의 helper는 모듈 안에서 재사용한다. 성능 및 코드 크기 수용 한계는 기준선 측정 후 정하며 측정 전 완료를 주장하지 않는다.

## Testing and Verification

[`wasm_cli_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)가 Wasmtime에서 실행하고, 공개 예제의 결과를 네이티브와 비교한다. [`check_target_e2e.rs`](../../../crates/avocet-cli/tests/check_target_e2e.rs)는 단일 파일·다중 패키지 워크스페이스에서 `avocet check --target wasm32-wasip2`의 사전 진단(`E4017` human·AI-JSON, span 일치, 산출물 미생성)과 네이티브 교차 타깃 선택을 검사한다. RFC-0022 수치 행렬 [`numeric_contract.avo`](../../../tests/wasm/numeric_contract.avo)의 출력과 `E3020`·`E3021`·`E3024`·`E3025` 트랩 코드는 JIT와 같아야 하며, WASM이 형식화하지 못하는 값은 빌드 오류여야 한다. CI는 `AVOCET_REQUIRE_WASMTIME=1`로 건너뛰지 못하게 한다. 슬롯을 로컬로 둘지 정하는 규칙과 오프셋 속성이 없는 필드 접근의 거부는 `wasm_emit.rs`의 단위 테스트가 검사한다. 한 워드보다 좁은 필드가 컴포넌트 경계를 넘는 값은 [`multiword_boxes_closures_e2e.rs`](../../../crates/avocet-cli/tests/multiword_boxes_closures_e2e.rs)가 Node.js에서 검사한다. Enum 생성자의 retain은 [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)가, 반환된 좁은 정수·generic Record field·`()` 인자는 [`lang6_scalar_variant_eq_e2e.rs`](../../../crates/avocet-cli/tests/lang6_scalar_variant_eq_e2e.rs)가 검사한다.

## Implementation Status

위 인터페이스가 구현되어 있다. 지원 범위는 [타깃 지원표](../../reference/target-support.md)에 있다.

## Known Limitations

- [ADR-0009](../../adr/0009-list-index-out-of-bounds.md)와 [ADR-0014](../../adr/0014-list-index-write-bounds.md)의 리스트 읽기·쓰기 실패는 코어 모듈 내부의 `E3023: index_out_of_bounds` 함수에서 종료한다. 호스트는 트랩 직후 `avocet.trap.code` 전역의 3023과 `E3023.index_out_of_bounds.` 뒤에 `index`, `len`, `line`, `col`을 붙인 전역을 읽을 수 있다. 앞의 두 값은 i64, 뒤의 두 값은 i32다. 이는 코어 인스턴스의 마지막 진단 정보로 WIT 공개 API에는 포함하지 않는다. [실행 테스트](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)
- COR-1에서는 `requires`의 가정 앞에 실제 검사 연산을 추가하고, 좁은 정수 산술의 확장된 결과를 저장 전에 검사한다. 트랩은 호스트 입출력 의존성을 추가하지 않는 `E3012`, `E3021`, 정수 나눗셈 `E3020` 이름의 함수로 하강한다. RFC-0022의 `E3024`(`invalid_shift_count`)와 `E3025`(`invalid_clamp_bounds`)도 같은 방식이며, 네이티브 진단의 타입·폭·횟수·경계 필드는 전달하지 않는다. 호스트가 함수 이름을 표시하는 backtrace에서 코드를 확인할 수 있다. 소스 위치 및 AI-JSON 전달과 다른 트랩의 진단 통일은 별도 과제다. Wasmtime CLI와 네이티브의 필수 비교 테스트 전에는 COR-1을 완료로 판정하지 않는다.
- 맵(Map 생성·조회·변경·순회·동등 비교, `0.1.7-w11` 예정), `old(...)`, `invariant`, 다른 모듈의 `const` 참조는 아직 하강하지 못한다.
- `f32`·`f64`·`u64` 값의 출력과 보간, `to_fixed`, 실수 `to_str`는 런타임 형식화 함수가 없어 빌드에서 거부한다.
- 리스트 `pop`, `insert`, `remove`, `clear`는 방출 전에 호출 위치에서 `E4017`로 진단한다.
- 공개 이름이 WIT의 kebab-case로 바뀐 뒤 겹치면(`struct Part`와 `fn part` 등) 소스 위치가 없는 오류로 빌드가 실패한다. 재현 코드와 진단 정책은 [백로그](../../roadmap/backlog.md#결함)에 있다.

COR-1의 필수 비교 테스트 결과는 [Wasmtime 검증 보고서](../../reports/release-validation/0.1.2-w3-wasmtime-verification.md)에 기록한다. 나머지 네이티브 동작 차이는 [기술 부채](../../roadmap/technical-debt.md)로 관리한다.

함수 값, 서브프로세스, 네트워크, 비동기 파일 I/O, C·Python FFI도 지원하지 않는다. 함수 값은 만들거나 호출하는 위치마다 `E4017`을 보고한다. 리스트 고차 메서드의 람다는 반복문으로 펼쳐지므로 사용할 수 있다.

## Related Documents

[값 표현](value-representation.md) · [런타임 구조](../../architecture/runtime.md)

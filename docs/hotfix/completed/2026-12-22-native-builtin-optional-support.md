# Hotfix: 네이티브 내장 타입의 Optional 지원 및 소유권 처리 결함 수정

상태: `complete` | 담당: 구현 완료 | 작성일: `2026-12-22`

## 문제

### 수정 전 동작

[재현 예제](../../../examples/hotfix/solved/optional_field.avo)는 당시 `examples/hotfix/problem/`에 있었고 `delay: time.Duration? = none` 필드를 가졌다. 같은 형태로 `time.Instant?` 필드를 선언해도 네이티브 x86_64 Linux 검사에서 E4017이 발생한다. 타입 검사는 두 선언을 받아들이지만 native codegen이 옵션 반환 타입을 지원하지 않는다고 보고한다.

~~~text
error[E4017]: Native code for 'x86_64-unknown-linux-gnu' does not support a return value of type 'std.time.Duration?' in this body yet.
  --> examples/hotfix/problem/optional_field.avo:4:29
~~~

`time.Instant?` 최소 입력도 같은 진단을 낸다.

~~~avo
use std.time

pub struct struct4 {
    i: time.Instant? = none
}

pub fn main() {}
~~~

조사 명령은 `target/debug/avocet check /tmp/instant_optional.avo`이며, 진단은 반환 타입 `std.time.Instant?`를 가리킨다.

### 기대 동작

기존 옵션 의미론에 따라 `none`과 `Some(Duration)`를 구조체 필드에 저장하고 읽을 수 있어야 한다. 값 복사, 비교, 해제 및 구조체 복제에서도 옵션 값이 보존되어야 한다.

### 재현

~~~sh
target/debug/avocet check examples/hotfix/problem/optional_field.avo
~~~

수정 전 결과는 위 E4017이며 종료 코드는 1이다.

## 영향과 원인

증상은 두 가지고 원인도 서로 다르다.

| 증상 | 원인 | 시작 시점 |
| --- | --- | --- |
| E4017 | Cranelift의 `payload_kind`가 시간 타입을 상자 payload로 분류하지 않는다. | `41b5621`(2026-12-17, v0.1.2)의 회귀. 그 전에는 트리 방출기가 대신 실행했다. |
| 옵션 상자 누수 | `needs_rc`가 상자를 payload의 종류로 판정해 `Duration?`를 참조 카운팅 대상에서 뺀다. | 네이티브 소유권 처리의 시작부터. 회귀가 아니다. |

- 영향: `Duration`이나 `Instant`를 담은 옵션과 `Result`를 쓰는 네이티브 코드의 모든 위치(지역 변수, 매개변수, 반환값, 필드, 리스트, 튜플, 비교).
- 명세상 제한인지 구현 결함인지: 구현 결함이다. 명세의 옵션 절은 `T?`를 바인딩·인자·필드·반환에서 허용하고, 이 조합을 제외하는 네이티브 제한이 없다. [Perceus 설계](../../design/memory/perceus.md)는 상자에 담은 옵션과 `Result`를 참조 카운팅 대상으로 정한다.

## 범위

### 포함

- `Duration?`의 옵션 표현이 네이티브 소유권 CFG, 필드 저장·읽기, 값 생성, 비교와 해제 경로에서 유효한지 조사한다.
- 기존 Perceus 계약을 지키는 최소 Cranelift 구현과 회귀 테스트를 추가한다.
- Cranelift JIT, Debug/AOT와 LLVM Release의 실제 경로 지원 여부를 구분해 확인한다.

### 제외

- 공개 문법, 타입 규칙, 옵션 의미론 및 기존 소유권 계약 변경.
- 근거 없이 다른 `Duration` 주변 기능까지 일반화하는 작업. 옵션·`Result`가 아닌 위치의 시간 타입(튜플 원소, enum payload, 맵 값)도 여기에 든다.
- WASM 지원 확대.

## 관련 계약과 설계

- 명세: [한국어 압축 명세](../../spec/avocet-spec.ko.md)의 타입·옵션 절과 `std.time` 절.
- 설계: [Cranelift 백엔드](../../design/codegen/cranelift.md), [값 레이아웃](../../design/memory/value-layout.md), [Perceus 참조 카운팅](../../design/memory/perceus.md), [백엔드 일치 기준](../../quality/backend-parity.md).
- 재현: [optional_field 예제](../../../examples/hotfix/solved/optional_field.avo).
- 회귀 테스트: [optional_time_values.avo](../../../tests/ui/pass/optional_time_values.avo), [memory_optional_time_values_e2e.rs](../../../crates/avocet-cli/tests/memory_optional_time_values_e2e.rs), [atomic_promotion_tests.rs](../../../crates/avocet-mir/tests/atomic_promotion_tests.rs).

이 계획은 새 언어 의미론이나 내부 설계를 정의하지 않는다. 구현이 기존 계약과 다르면 그 불일치를 확인하고 필요한 문서만 고친다.

## 조사 결과

### 1. 개발 이력

과거 커밋을 빌드해 같은 프로그램을 strict allocation audit로 실행했다.

| 커밋 | 내용 | `i64?` 지역 변수 | `Duration?` 지역 변수 |
| --- | --- | --- | --- |
| `4989e54` (12-08) | 시간 타입 도입. `needs_rc`에 `Duration`·`Instant`를 "대상 아님"으로 추가 | 실행하지 않음 | 실행하지 않음 |
| `d9339cf` (12-09) | 옵션·`Result`·enum 상자의 네이티브 소유권 처리 | 누수 1 | 누수 1 |
| `54bf6e6` (12-09) | 스칼라 payload의 상자를 세도록 `needs_rc` 수정. 숫자·`bool`·`()`만 나열해 시간 타입이 빠졌다. | 실행하지 않음 | 실행하지 않음 |
| `d855326` (12-09) | 시간 타입의 네이티브 소유권 처리 | 통과 | 누수 1 |
| `f1196ec` (12-10) | strict audit 확대 | 통과 | 누수 1 |
| `41b5621` 직전 | 트리 방출기가 있는 마지막 상태 | 통과 | 누수 1 |
| `41b5621` (12-17) | 트리 방출기 제거, CFG 전환 완료 | 통과 | E4017 |

트리 방출기의 테스트 본문은 설계상 참조를 세지 않아 strict audit가 기본으로 적용되지 않았다. 그래서 누수가 드러나지 않았고, 트리 방출기를 제거하자 E4017로 바뀌었다.

### 2. 공통 타입 표현과 소유권 계약

| 특성 | 정하는 곳 | 재사용 상태 |
| --- | --- | --- |
| 크기, 정렬, 오프셋, 값 표현 | HIR [`ValueLayouts`](../../../crates/avocet-hir/src/value_layout.rs) | 모든 백엔드가 쓴다. 시간 타입은 `Word`, 8바이트다. |
| 참조 카운팅 여부 | `needs_rc` | MIR, Cranelift, LLVM이 쓴다. HIR의 `sort_by`는 복제본 `sort_elem_needs_rc`를 따로 가졌다(이번에 제거). |
| 상자가 없는 옵션(0이 `none`) | `is_niche_optional` | Cranelift에만 있었고 LLVM의 `release_kind`는 `ffi.*` 전체를 상자 없음으로 보았다(이번에 통합). |
| 해제 방법, LLVM | [`release_kind`](../../../crates/avocet-codegen-mlir/src/lower.rs) | 타입을 재귀로 한 번 분류하고 모든 위치가 쓴다. |
| 해제 방법, Cranelift | [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs), [`jit_values.rs`](../../../crates/avocet-codegen-cranelift/src/support/values.rs) | 위치마다 따로 분류한다. 아래 5절. |
| 맵 값의 복제·해제 | RFC-0008 `ValueDescriptorV1` | 맵만 쓴다. List, Pool, Closure는 아직 쓰지 않는다. |

`time_value`를 `payload_kind`에서 재사용하는 것은 계약과 맞는다. 시간 타입은 한 워드이고 참조 카운팅 대상이 아니다. 더 넓은 `plain_word`는 쓸 수 없다. `Id<T>`는 두 워드이고, `ffi.View<T>?`·`ffi.PinGuard<T>?`·`TaskHandle<T>?` 매개변수는 E4017만이 막고 있기 때문이다.

### 3. 상자가 해제되지 않은 이유

처음 fixture에서 남은 세 상자는 다음과 같다.

| 상자 | 생성 | 해제 책임 | 빠진 해제 |
| --- | --- | --- | --- |
| `timing.timeout`의 값 | `replace`의 인자 `Some(time.ms(250))` | 레코드 `timing` | 필드 저장 때의 `dup`, 인자 임시값의 `drop`, 레코드 스캐너의 필드 해제 |
| `timing.started`의 값 | `replace`의 인자 `Some(time.now())` | 레코드 `timing` | 위와 같다 |
| 비교의 오른쪽 | `== Some(time.ms(250))`의 임시값 | 비교식 | 비교 뒤의 `drop` |

경로는 셋이지만 원인은 하나다. `needs_rc(Duration?)`가 `false`여서 Perceus가 이 타입의 `dup`과 `drop`을 넣지 않았고, 레코드 스캐너도 같은 판정으로 필드를 건너뛰었다.

지원 판정만 추가한 상태는 누수로 끝나지 않았다. 리스트의 해제 경로는 원소를 상자로 보는데 MIR은 `dup`을 넣지 않아 해제한 상자에 다시 접근했다. `[Result<Duration, i64>]`는 힙 손상으로 중단됐고, `[Duration?]`는 ASAN 오류를, `sort_by`는 heap-use-after-free를 냈다. JIT audit만으로는 `[Duration?]`의 오류가 보이지 않았다. 또 태스크 캡처 판정(`promotable`)은 이 상자를 원자적 승격이 필요 없는 값으로 보았다. 이제 `i64?`와 같이 E4017로 거부한다.

### 4. 지원 행렬

수정 후 Cranelift JIT 결과다. 위치는 지역 변수, 매개변수, 반환값, 레코드 필드, 리스트, 튜플, enum payload, 풀, 클로저 캡처, `==`, `??`, `?`다. 맵 값은 따로 적었다.

| payload `T` | `T?` | `T?`를 맵 값으로 | `Result<T, i64>` | 판정 |
| --- | --- | --- | --- | --- |
| `i64`, `u64`, `f32`, `f64`, `bool`, `()` | 전부 통과 | E4017 | 전부 통과 | 정상. 맵은 명세의 제한 |
| `i32`, `u8` | enum payload와 풀에서 E4017 | E4017 | 같음 | 구현 누락 |
| `str` | 전부 통과 | 통과 | 전부 통과 | 정상 |
| `[i64]`, `[str]`, `T?`, `Result` | 전부 통과 | E4017 | 전부 통과 | 정상 |
| 레코드 | 통과, `==`는 E4001 | 통과 | 통과, `==`는 E4001 | 정상. `==`는 의도적 제한 |
| 맵, 튜플, enum, 함수 값 | 통과, `==`는 E4001 | E4017 | 통과, `==`는 E4001 | 정상. `==`는 의도적 제한 |
| 제네릭 레코드 | 필드와 enum payload에서 E4017 | E4017 | 같음 | 구현 누락 |
| **`Duration`, `Instant`, `[Duration]`** | **전부 통과**(수정 전: E4017) | E4017 | **전부 통과**(수정 전: E4017) | 이번에 수정 |
| `Id<T>` | 튜플, enum payload, 클로저에서 E4017 | 통과 | 전부 E4017 | 구현 누락. 상자 슬롯이 한 워드다 |
| `Pool<T>` | 전부 E4017 | E4017 | 전부 E4017 | 구현 누락. 아래 설명 |
| `TaskHandle<T>` | 필드와 반환은 E2044, 지역 변수와 매개변수는 E4017 | 확인하지 않음 | 확인하지 않음 | 탈출은 의도적 제한, 나머지는 계약 불명확 |

- `Result<T, i64>?`처럼 `>>`로 끝나는 타입 일부는 파서가 E1025로 거부한다. 행렬은 `> >`로 띄어 측정했다. `Id`와 `Result`, 제네릭 레코드의 옵션을 풀에 넣는 칸은 이 오류 때문에 확인하지 못했다.
- `Pool<T>?`: 값 표현은 상자 포인터이고 payload는 참조 카운팅하는 풀 포인터다. 해제 함수는 원소 타입과 관계없이 `avocet_arena_drop` 하나이며, LLVM의 해제 배치에는 이미 있다. Cranelift의 payload 분류에만 없다. 스캐너 안에서 부르는 경우와 COW를 검증한 적이 없어 이번에 열지 않았다.
- `TaskHandle<T>?`: 명세는 태스크가 스코프를 벗어나는 것만 금지한다(E2044). 스코프 안에서 핸들을 옵션에 담는 것은 정의하지 않는다. 허용하려면 명세에 `await`와의 관계를 먼저 정해야 한다.
- 옵션·`Result` 밖에서도 `Duration`은 튜플 원소, enum payload, 맵 값에서 E4017이다.
- 옵션과 무관한 기존 결함도 찾았다. `Pool<Msg>`처럼 enum을 담은 풀은 원소를 해제하지 않는다. [기술 부채](../../roadmap/technical-debt.md)에 기록했다.

### 5. 설계 개선 필요성

상자 소유권은 기존 계약으로 충분했다. 구현이 계약과 달랐으므로 새 설계 없이 고쳤다. 앞으로 추가하는 타입은 `needs_rc`에 등록하면 옵션과 `Result`의 상자가 자동으로 해제된다.

Cranelift의 지원 판정은 충분하지 않다. 한 워드 스칼라 타입 하나를 추가할 때 고쳐야 하는 곳은 다음과 같다.

| 단계 | 분류 지점 |
| --- | --- |
| HIR | 이름 해석(`lower.rs`), `is_time_scalar`, `needs_rc`, `ValueEqPlan`(2곳), 심볼 인덱스. 표현이 한 워드가 아니면 `ValueLayouts`도 고친다. |
| MIR | 없음(`needs_rc` 재사용) |
| Cranelift | `time_value`/`plain_word`, `payload_kind`, `leaf_payload`, `native_tuple`, `value_kind`, `native_method` |
| LLVM | `ty_to_mlir`, `map_slot_kind`, `native_release::supported_ty`, 레코드·튜플의 `==` |
| WASM, LSP | 메서드 하강, 표시 이름과 완성 |

Cranelift의 앞 다섯 항목은 모두 "이 값을 이 위치에 저장하고 해제할 수 있는가"를 묻는다. 답이 서로 달라 4절의 구현 누락과 `Pool<Msg>` 누수가 생겼다. LLVM은 같은 질문을 `release_kind` 하나로 처리한다.

**[RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md)로 제안했다.** 범위는 저장과 해제의 분류를 `ValueLayouts`와 `needs_rc`에서 한 번 도출해 모든 위치가 쓰게 하는 것이다. RFC가 다루는 항목은 두 워드 payload의 상자 배치(`Id<T>`), 크기가 다른 enum 상자를 풀에서 해제하는 런타임 ABI, `ValueDescriptorV1`을 List·Pool·Closure로 넓힐지 여부, 스코프에 묶인 값(FFI, 태스크)의 저장 금지를 백엔드가 아닌 프런트엔드가 진단하게 하는 것이다. ABI가 바뀌므로 이 Hotfix에서는 진행하지 않았다.

## 수정 내용

1. [x] [`value_layout.rs`](../../../crates/avocet-hir/src/value_layout.rs): 옵션에 상자가 있는지를 정하는 `is_niche_optional`과 `needs_rc`를 한곳에 두었다. `needs_rc`는 상자가 있는 옵션과 모든 `Result`를 payload와 관계없이 센다. MIR과 Cranelift는 이 정의를 재노출한다.
2. [x] [`core_methods.rs`](../../../crates/avocet-hir/src/lower/core_methods.rs): `needs_rc`의 복제본을 지웠다. `[Duration?]`의 정렬이 `[i64?]`와 같은 수의 참조 카운팅 연산을 쓴다.
3. [x] [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)(LLVM): `release_kind`가 같은 `is_niche_optional`을 쓴다.
4. [x] [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs): `payload_kind`가 시간 타입을 스칼라로, 리스트를 기존 `list_field`로 분류한다. 그래서 `[Duration]?`와 `[Id<T>]?`도 지원한다.
5. [x] 같은 파일: 맵 값이 `Duration?`이거나 옵션 enum이면 E4017로 진단한다. 전에는 `check`를 통과한 뒤 `test`가 내부 오류로 실패했다.
6. [x] fixture, CLI e2e, `needs_rc` 단위 테스트를 추가하고 [Perceus 설계](../../design/memory/perceus.md)를 고쳤다.

strict allocation audit의 기준과 런타임은 바꾸지 않았다. 언어 의미론이 바뀌지 않아 명세도 고치지 않았다.

## 검증 및 완료 조건

| 확인 항목 | 근거 | 결과 |
| --- | --- | --- |
| 최초 rejection | `cfg_body_supported`의 `supported_ty`가 `payload_kind`의 `None` 때문에 거부 | 통과: 조건 특정 |
| 재현 | `optional_field.avo`의 `check`, `test`, `run`, `run --release` | 통과 |
| 필드 해제 | fixture의 "a record releases its optional time fields..." | 통과: 교체된 값과 공유된 레코드 포함 |
| 비교 임시값 해제 | fixture의 "comparison temporaries are released", e2e의 MIR 검사 | 통과: 비교 뒤 `drop` 한 번 |
| Cranelift JIT | strict audit로 fixture 6개 테스트와 4절 행렬 | 통과: 누수·이중 해제 0 |
| Cranelift Debug/AOT | ASAN·LSAN 런타임과 링크해 payload 7종(`i64`, `str`, 레코드, `Duration`, `Instant`, `[Duration]`, `Id`)의 행렬 실행 | 통과: 지원하는 칸에서 오류 0. Release도 같은 행렬로 실행 |
| LLVM Release 직접 하강 | `replace`, `echo_timeout`과 `Duration?` 필드를 저장하는 `step`이 LLVM으로 하강 | 통과: ASAN·LSAN 오류 0 |
| LLVM Release의 Cranelift fallback | `std.time.ms` 호출, 시간 메서드, 옵션 `==`가 있는 함수 | 통과: 결과가 Debug와 같음 |
| 최대 메모리 | 200만 회 반복 | 226 MB → 12 MB, `i64?`와 같음(Debug, Release) |
| 음성 대조 | 지원 판정만 추가한 상태를 같은 방법으로 실행 | 누수, ASAN 오류, use-after-free 검출 |
| WASM | 행렬 비교 | 통과: 수정 전과 결과 같음 |
| 기존 회귀 | `cargo nextest run --workspace` | HEAD와 같음: 아래 설명 |
| 문서 | `tools/check-docs.py`, `git diff --check` | 통과 |

전체 테스트는 734개 중 726개가 통과하고 8개가 실패한다. 수정 전 HEAD에서도 730개 중 같은 8개가 실패하므로 이 수정의 회귀가 아니다. fixture를 추가해 `checked_ui_fixtures_execute_inline_tests`의 실패는 3번 샤드에서 4번 샤드로 옮겨졌다. 원인은 두 경우 모두 `remediation_r2_checked.avo`의 중단이다. 이 실패가 같은 샤드의 뒤 fixture를 가리므로, `tests/ui/pass`의 208개를 하나씩 실행해 HEAD와 결과가 같음을 확인했다.

LLVM은 `std.time` 생성자와 메서드, 옵션 `==`를 아직 하강하지 않는다. 옵션 `==`는 `i64?`도 같다.

## 남은 제한

- 맵 값으로 쓰는 `Duration?`와 `Instant?`는 E4017이다. 명세가 정한 맵 값의 범위 밖이다.
- `Duration`을 튜플 원소, enum payload, 맵 값으로 직접 쓰면 E4017이다.
- 태스크 스코프를 넘는 `T?` 캡처는 payload와 관계없이 E4017이다.
- 4절의 구현 누락과 `Pool<Msg>` 누수는 [기술 부채](../../roadmap/technical-debt.md)와 [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md)에서 다룬다. 조사 중에 찾은 다른 문제는 [백로그](../../roadmap/backlog.md)에 있다.

---
title: Perceus 참조 카운팅
id: DESIGN-MEM-002
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-27
related: [ARCH-MEM-001, DESIGN-MIR-001, DESIGN-MEM-001, DESIGN-MEM-003, ADR-0002, ADR-0011, RFC-0001, RFC-0011, DESIGN-MIR-002]
---

# Perceus 참조 카운팅

## Overview

MIR에 `dup`과 `drop`을 넣어 힙 값의 소유권을 명시한다. 목표는 마지막 사용 직후에 해제하고, 필요한 곳에서만 카운트를 바꾸는 것이다.

## Invariants

- 소유한 값은 모든 경로에서 정확히 한 번 소비되거나 `drop`된다. 실행되지 않는 분기의 값은 분기 입구에서 해제한다. 범위 `for`의 출구처럼 들어오는 간선이 여럿이면 모든 간선에서 쓰이지 않게 된 값을 그 입구에서 해제한다.
- 살아 있는 값에 `drop`을 넣지 않는다. 이후 경로에 읽기가 하나라도 있으면 살아 있다.
- 모든 `ContractCheck`의 피연산자는 검사 종류와 무관하게 읽기로 센다. 필드·원소 접근의 기반 값과 인덱스도 검사가 끝날 때까지 살아 있어야 한다.
- 빌린 값은 호출 대상이 해제하지 않는다.
- 빌린 지역 변수는 참조를 소유하지 않는다. 빌린 원소를 담은 저장소는 그 변수의 범위 동안 살아 있고 바뀌지 않는다.
- 호출하는 쪽과 호출 대상은 매개변수의 소유 방식을 같게 본다. 알 수 없는 호출 대상의 매개변수는 빌림이다.

## Data Structures

참조 카운팅 대상은 `needs_rc`가 정한다.

| 대상 | 대상이 아님 |
| --- | --- |
| 문자열, 리스트, 맵, 레코드, 비어 있지 않은 튜플, 함수 값, 상자에 담은 옵션과 `Result`, payload가 있는 enum, 풀 | 숫자, `bool`, `()`, `Id<T>`와 `Id<T>?`, `Duration`, `Instant`, `ffi.Ptr`·`View`·`CStr`·`PinGuard`, 태스크 범위와 핸들 |

옵션과 `Result`의 상자는 payload와 별개의 소유 대상이다. payload가 대상이 아니어도(`i64?`, `Duration?`) 상자는 센다. 상자가 없는 옵션은 0을 `none`으로 쓰는 `Id<T>?`와 `ffi.Ptr<T>?`뿐이며, 이 구분은 [`value_layout.rs`](../../../crates/avocet-hir/src/value_layout.rs)의 `is_niche_optional` 한 곳에서 정하고 Perceus와 백엔드가 함께 쓴다.

`ffi.PinGuard`는 런타임이 `release()`까지 소유권을 따로 유지한다.

## Algorithms

1. **빌림 추론.** 읽기만 하는 매개변수는 `Borrowed`로 시작한다. 안전하고 이득이 있는 매개변수만 `Owned`로 바꾼다. `MirCfgLocal::borrowed`인 지역 변수(인라인한 `sort_by` 비교자의 `mut` 없는 매개변수)도 `Borrowed` 매개변수처럼 다룬다. 원소에 묶을 때와 읽을 때는 `dup`이나 `drop`이 없고, 소유가 필요한 위치로 넘길 때만 `dup`한다. 비동기 함수의 매개변수는 항상 `Borrowed`다. 이미 취소된 태스크가 호출하면 본문이 시작되지 않아 `Owned` 인자를 해제할 곳이 없다.
2. **생존 분석.** CFG를 역방향으로 고정점까지 분석해 각 지점에서 살아 있는 값을 구한다.
3. **삽입.** 소유가 필요한 위치(`return`, `let`, 구조체·리스트·튜플·맵 초기화, `Ok`/`Err`/`Some`)에 값을 넘길 때, 이후에 쓰지 않으면 옮기고 쓰면 `dup`한다. 참조 카운팅 대상이 아닌 타입의 변수에 옮길 때는 `dup`하지 않는다(비교 함수의 `ffi.Ptr<T>` work stack, [DESIGN-FE-003](../frontend/structural-equality-lowering.md#재귀-record)). 마지막 사용 직후에 `drop`한다.
   변수를 덮어쓸 때는 저장하기 직전에 옛 값을 `drop`한다. 그 뒤에 살아 있는 것은 새 값이므로 `s = s`는 옛 참조를 `dup` 없이 옮긴다. 저장 명령은 옛 값의 일부를 읽을 수 없다. CFG 생성은 `xs = xs[0].children`처럼 자기 안의 값을 읽는 대입을 임시 값에 먼저 받는다.
4. **상쇄.** 사이에 값을 고치거나 소비하는 명령이 없는 같은 블록의 `dup(x)`…`drop(x)`를 지운다.

참조 계수 삽입과 상쇄는 `.method(receiver, ...)`의 첫 인자에서 구체 수신 타입을 얻어 `Type.method`의 매개변수 방식을 찾는다. 호출이 외부 모듈 메서드의 이름을 이미 알고 있으면 가져온 매개변수 방식을 사용한다. 트레이트 디스패치의 읽기 전용 매개변수는 빌림 규약을 따른다. [공통 조회](../../../crates/avocet-mir/src/perceus.rs) · [실행 검증](../../../crates/avocet-cli/tests/memory_impl_method_ownership_e2e.rs)

### 인라인 호출의 인자

인라이너는 생성한 힙 인자 바인딩을 빌림 후보로 표시한다. 기존 지역 변수 ID와 `__inl_…` 이름을 유지한다. 인자를 평가한 자리에 값을 한 번 읽어 묶으므로 필드·원소 검사와 인자 평가 순서가 유지된다. 리스트 원소를 곧바로 바인딩할 때는 중간 소유 임시 값 없이 같은 원소 읽기를 사용한다. 새 MIR 연산이나 호출 ABI는 필요 없다.

Perceus는 후보가 지역 변수 또는 그 필드·원소를 읽어 묶이고, 그 값을 쓰거나 소유 위치로 넘기지 않는 경우 빌림을 검토한다. CFG에서 바인딩이 살아 있는 동안 원본 루트에 대입, 범위 종료, `mut` 호출, 제자리 변경 또는 일시 중단이 가능하면 소유 바인딩을 유지한다. 뒤쪽 인자가 앞쪽 인자의 원본을 교체하는 경우도 같은 검사에 포함된다. 다른 소유 바인딩을 통해 같은 값을 변경하는 경우에는 기존 COW 규칙이 값 독립성을 보장한다.

확정된 빌린 지역 변수의 각 읽기는 원본 루트도 읽은 것으로 센다. Perceus는 그 경로의 마지막 빌림 읽기까지 원본을 살려 두며, 원본 소유 참조의 소비와 해제를 그 생존 정보로 결정한다. 소유 임시 값 자체는 기존처럼 옮긴다. 필드와 원소의 포인터를 반복해서 읽는 방식은 검사 시점과 인덱스 평가 횟수를 바꿀 수 있고, 기본 블록 안에서만 `dup`과 `drop`을 짝짓는 방식은 분기를 넘어 원본 수명을 보장할 수 없다.

### 스레드 경계

`spawn`과 `task.timeout`이 캡처하는 값 앞에 승격 명령을 넣는다. 런타임은 작업 목록으로 도달 가능한 객체를 순회하며 `kind`를 원자적으로 바꾼다. 재귀하지 않으므로 긴 리스트에서도 스택이 넘치지 않는다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| 실행 프로그램의 회수와 최대 메모리 | [`memory_heap_value_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_heap_value_release_e2e.rs), CI의 ASAN·LSAN과 10 MiB 상한 |
| 엄격 할당 감사 | [`language_ui_fixtures_and_native_values_e2e.rs`](../../../crates/avocet-cli/tests/language_ui_fixtures_and_native_values_e2e.rs)가 `tests/ui/pass` 전체에 적용 |
| 상자와 payload의 소유권 구분 | [`atomic_promotion_tests.rs`](../../../crates/avocet-mir/tests/atomic_promotion_tests.rs)의 `boxes_are_counted_apart_from_their_payload`, [`memory_optional_time_values_e2e.rs`](../../../crates/avocet-cli/tests/memory_optional_time_values_e2e.rs) |
| 원자적 승격 | CI의 TSAN 작업 |
| 빌린 비교자 매개변수 | [`mvs_copy_on_write_tests.rs`](../../../crates/avocet-mir/tests/mvs_copy_on_write_tests.rs)의 MIR 검사, [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)의 JIT·Debug·LLVM Release 실행 |
| 인라인 인자의 소유권 | [`memory_inline_borrowed_rc_e2e.rs`](../../../crates/avocet-cli/tests/memory_inline_borrowed_rc_e2e.rs)의 MIR 검사, JIT·Debug·엄격 LLVM Release·WASM 실행, JIT 할당 감사와 WASM 힙 계측 |
| 자기 자신이나 그 일부의 대입 | [`memory_self_assignment_e2e.rs`](../../../crates/avocet-cli/tests/memory_self_assignment_e2e.rs)의 JIT 할당 감사, Debug·LLVM Release 실행, WASM 힙 계측 |
| `assert`가 읽는 값의 수명과 재사용 | [`perceus_liveness_tests.rs`](../../../crates/avocet-mir/tests/perceus_liveness_tests.rs)의 MIR 검사, [`memory_assert_operand_e2e.rs`](../../../crates/avocet-cli/tests/memory_assert_operand_e2e.rs)의 JIT·Debug·LLVM Release·WASM 실행 |
| 비동기 프레임과 취소 | [`async_frame_values_e2e.rs`](../../../crates/avocet-cli/tests/async_frame_values_e2e.rs)의 세 네이티브 경로 실행과 엄격 할당 감사 |

## Implementation Status

[`perceus.rs`](../../../crates/avocet-mir/src/perceus.rs), [`promote.rs`](../../../crates/avocet-mir/src/promote.rs)와 런타임에 구현되어 있다.

## Known Limitations

네이티브 소유권 CFG로 처리할 수 없는 본문은 [ADR-0008](../../adr/0008-native-check-rejected-bodies.md)에 따라 사전 검사에서 거부한다.

## Related Documents

[FBIP](fbip.md) · [`sort_by` 병합의 원소 이동(미구현)](../mir/sort-merge-element-moves.md) · [Copy-on-Write](copy-on-write.md) · [객체 배치](object-layout.md) · [지연 해제](deferred-drop.md)

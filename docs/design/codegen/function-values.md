---
title: 함수 값과 클로저
id: DESIGN-CG-006
type: design
status: active
implementation: partial
since: v0.1.1
last-reviewed: 2026-12-30
related: [DESIGN-CG-001, DESIGN-CG-002, DESIGN-MEM-002, DESIGN-MEM-008, DESIGN-RT-001]
---

# 함수 값과 클로저

## Overview

함수와 람다를 다른 값처럼 전달, 저장, 반환, 호출하게 한다. 함수 값은 실행 코드와 캡처한 값을 가진 힙 객체의 포인터다.

## Requirements

- 인자와 반환에 스칼라, 문자열, 컬렉션, 레코드, enum, 옵션, `Result`, 다른 함수 값을 쓸 수 있다.
- 구조체 필드, enum payload, 리스트, 맵, 튜플, 옵션에 저장하고 꺼내 호출할 수 있다.
- 일반 함수(`mut` 매개변수가 있는 함수 포함), 타입 인자를 붙인 제네릭 함수, 다른 모듈의 공개 함수, 람다, 튜플 variant 생성자에서 만들 수 있다.

## Invariants

- 간접 호출의 소유권, 빌림, 참조 카운트 규칙은 같은 시그니처의 직접 호출과 같다. 직접 호출 규약이 다른 함수는 어댑터로 맞춘다.
- 람다와 `async` 블록의 `return`과 `?`는 그 본문만 끝낸다. 결과 타입은 `return` 값과 마지막 값에서 정하고 감싼 함수의 반환 타입과 관계없다.
- 캡처는 만든 시점의 값이다. 이후 바깥 변수의 변경이 보이지 않는다.
- 캡처한 힙 값은 함수 값이 소유하고 함수 값과 함께 해제한다.
- `a.f(x)`의 해석은 하나다. 같은 타입에서 함수 값 필드와 메서드의 이름이 같으면 선언에서 `E4004`다.
- 함수 값은 비교하거나 출력할 수 없다.

- `mut` 매개변수는 함수 타입에 남는다. 호출한 쪽은 값의 주소를 넘기고 호출된 본문은 그 주소의 값을 바꾼다. `E2041`과 `E2042`는 호출 대상의 타입을 보고 검사한다.
- 값을 받는 함수 타입에 넘긴 클로저의 `mut` 매개변수는 클로저가 소유한 복사본이다([ADR-0011](../../adr/0011-borrowed-sort-comparator-elements.md)과 같은 규칙). 호출한 쪽의 값은 바뀌지 않는다.

## Data Structures

클로저 객체는 한 번 할당한다. 앞의 두 워드는 어댑터의 주소와 `ClosureEnvV1`의 주소이고, 그 뒤에 캡처 값이 이어진다. 캡처가 없으면 `ClosureEnvV1`의 주소는 0이다.

- `ClosureEnvV1`은 컴파일러가 만드는 읽기 전용 상수다. ABI 버전, 캡처 수, 값 영역의 크기, 캡처별 `(ValueDescriptorV1 주소, 오프셋, 플래그)`를 갖는다. 같은 캡처 타입 목록은 모듈 안에서 상수 하나를 함께 쓴다.
- 캡처의 오프셋은 같은 타입의 [튜플 본문](../memory/value-layout.md#algorithms)과 같다. `Id<T>`와 `Id<T>?`는 16바이트를 차지하고 좁은 숫자는 자기 폭으로 저장한다.
- 캡처의 복사와 해제는 [`ReleasePlan`](../memory/release-plan.md)에서 만든 descriptor가 맡는다. 계획이 있는 타입은 모두 캡처할 수 있다.
- `CAPTURE_PINNED` 플래그는 C 콜백으로 등록하는 동안 고정할 문자열과 스칼라 리스트를 표시한다. 런타임은 이 플래그로 사슬을 만들 수 없는 캡처도 구분하므로, 다른 객체를 소유하는 타입에는 붙이지 않는다.

함수 타입의 `mut` 매개변수는 `Ty::Fn`의 매개변수 목록에서 `Ty::Mut(T)`로 나타낸다. 이 표현은 매개변수 목록 밖에 나오지 않는다. 클로저의 본문을 함수로 꺼낼 때 값으로 받는 `mut` 매개변수는 새 지역 변수로 복사한다. 백엔드는 `Ty::Mut`를 주소 하나로 전달하므로 `fn(mut f64)`의 어댑터도 정수 워드를 받는다.

`avocet_closure_new_v1(entry, env, values)`은 값의 소유권을 가져간다. 어댑터는 `avocet_closure_env_v1`로 값 영역의 주소를 한 번 얻고 각 캡처를 타입에 맞게 읽는다. `avocet_closure_drop`은 사슬을 만들 수 있는 캡처가 없는 클로저를 바로 해제하고, 나머지는 [지연 해제](../memory/deferred-drop.md)의 공통 작업 목록에 통합해 긴 클로저·컨테이너 사슬도 일정한 스택 깊이로 해제한다. 정의는 [`values.rs`](../../../runtime/avocet-rt/src/values.rs)에 있다.

## Backend-specific Considerations

Cranelift와 LLVM이 같은 객체와 호출 규약을 쓰므로 서로 만든 함수 값을 호출할 수 있다. WASM은 [비공개 함수 테이블과 캡처 해제 설명자](wasm.md#wasm-함수-값)로 같은 소유권 규칙을 구현한다.

## Testing and Verification

[`language_function_values_e2e.rs`](../../../crates/avocet-cli/tests/language_function_values_e2e.rs), [`language_function_value_storage_e2e.rs`](../../../crates/avocet-cli/tests/language_function_value_storage_e2e.rs), [`llvm_closures_and_c_calls_e2e.rs`](../../../crates/avocet-cli/tests/llvm_closures_and_c_calls_e2e.rs), [`memory_multiword_boxes_closures_e2e.rs`](../../../crates/avocet-cli/tests/memory_multiword_boxes_closures_e2e.rs)가 JIT, Debug, Release와 엄격 할당 감사를 검사한다. `language_function_values_e2e.rs`는 `u64` 함수 값의 경계값·트랩(`E3020`/`E3021`)·양방향 Cranelift↔LLVM 호출을 포함하며, 마지막 테스트는 모든 폭의 캡처와 LLVM이 만든 환경을 Cranelift가 읽는 경우를 포함한다. [`values.rs`](../../../runtime/avocet-rt/src/values.rs)의 `closure_deferred_drop_tests`와 [`memory_closure_chain_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_closure_chain_release_e2e.rs)는 긴 클로저·컨테이너 사슬의 지연 해제, 고정(pin), 재진입, 공유 중간 클로저, 스레드 간 해제를 검사한다. `language_defect_cases_e2e.rs`의 `mut_closures`, `mut_closure_copies`, `mut_closures_native`, `mut_function_values`는 `mut` 매개변수를 검사한다. [Elm 구조 예제](../../../examples/elm)는 여러 패키지에서 함께 사용하는 형태를 검사한다.

## Implementation Status

네이티브와 WASM 백엔드에서 위 요구사항을 구현했다. WASM의 타깃별 검증은 [함수 값 hotfix](../../hotfix/completed/2026-12-26-wasm-function-values.md)를 따른다. 네이티브 런타임의 클로저 해제는 [지연 해제](../memory/deferred-drop.md)의 공통 작업 목록을 거친다([hotfix](../../hotfix/completed/2026-12-27-closure-chain-release-recursion.md)).

## Known Limitations

- 메서드 참조와 가변 캡처를 지원하지 않는다.
- C FFI 콜백은 `uint64_t`·`size_t` 매개변수·반환을 아직 지원하지 않는다([FFI 콜백 제한](../runtime/ffi.md#known-limitations)).

## Related Documents

[ABI 하강](abi-lowering.md) · [지연 해제](../memory/deferred-drop.md) · [FFI 콜백](../runtime/ffi.md#콜백)

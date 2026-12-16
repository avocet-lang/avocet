---
title: 함수 값과 클로저
id: DESIGN-CG-006
type: design
status: active
implementation: partial
since: v0.1.1
last-reviewed: 2026-12-16
related: [DESIGN-CG-001, DESIGN-CG-002, DESIGN-MEM-002, DESIGN-RT-001]
---

# 함수 값과 클로저

## Overview

함수와 람다를 다른 값처럼 전달, 저장, 반환, 호출하게 한다. 함수 값은 실행 코드와 캡처한 값을 가진 힙 객체의 포인터다.

## Requirements

- 인자와 반환에 스칼라, 문자열, 컬렉션, 레코드, enum, 옵션, `Result`, 다른 함수 값을 쓸 수 있다.
- 구조체 필드, enum payload, 리스트, 맵, 튜플, 옵션에 저장하고 꺼내 호출할 수 있다.
- 일반 함수, 타입 인자를 붙인 제네릭 함수, 다른 모듈의 공개 함수, 람다, 튜플 variant 생성자에서 만들 수 있다.

## Invariants

- 간접 호출의 소유권, 빌림, 참조 카운트 규칙은 같은 시그니처의 직접 호출과 같다. 직접 호출 규약이 다른 함수는 어댑터로 맞춘다.
- 캡처는 만든 시점의 값이다. 이후 바깥 변수의 변경이 보이지 않는다.
- 캡처한 힙 값은 함수 값이 소유하고 함수 값과 함께 해제한다.
- `a.f(x)`의 해석은 하나다. 같은 타입에서 함수 값 필드와 메서드의 이름이 같으면 선언에서 `E4004`다.
- 함수 값은 비교하거나 출력할 수 없다.

## Backend-specific Considerations

Cranelift와 LLVM이 같은 객체와 호출 규약을 쓰므로 서로 만든 함수 값을 호출할 수 있다. WASM은 함수 값을 지원하지 않는다. [WebAssembly](wasm.md#known-limitations)

## Testing and Verification

[`week87_function_values_e2e.rs`](../../../crates/avocet-cli/tests/week87_function_values_e2e.rs), [`week88_function_storage_e2e.rs`](../../../crates/avocet-cli/tests/week88_function_storage_e2e.rs), [`week95_llvm_closures_ffi_e2e.rs`](../../../crates/avocet-cli/tests/week95_llvm_closures_ffi_e2e.rs)가 JIT, Debug, Release와 엄격 할당 감사를 검사한다. [Elm 구조 예제](../../../examples/elm)는 여러 패키지에서 함께 사용하는 형태를 검사한다.

## Implementation Status

네이티브 백엔드에서 위 요구사항을 구현했다.

## Known Limitations

- `u64`를 인자나 반환으로 쓰는 함수 값은 만들 수 없다. `u64` 바인딩이 네이티브 소유권 경로 밖에 있기 때문이다.
- `Id<T>`는 인자와 반환에 쓸 수 있지만 캡처할 수 없다. 캡처 슬롯이 한 워드이기 때문이다.
- 메서드 참조와 가변 캡처를 지원하지 않는다.

## Related Documents

[ABI 하강](abi-lowering.md) · [FFI 콜백](../runtime/ffi.md#콜백)

---
title: 사용자 타입의 연관 함수를 타입 이름으로 호출한다
id: ADR-0029
type: adr
status: active
implementation: verified
since: v0.1.10
last-reviewed: 2026-12-30
related: [ADR-0028]
---

# ADR-0029: 사용자 타입의 연관 함수를 타입 이름으로 호출한다

## Context

`impl`에는 `self`가 없는 함수를 선언할 수 있고, [압축 명세](../spec/avocet-spec.ko.md)의 규칙 2는 연관 함수의 경로에 `.`을 쓴다고 적는다. 그러나 `Point.origin()`은 `E4002`로 거부된다. 내장 타입의 `Pool.new<T>()`만 동작한다. 호출을 지원하거나 선언을 거부해 둘을 맞춰야 한다.

## Decision

연관 함수의 호출을 지원한다. 같은 모듈의 타입은 `Type.name(args)`, 다른 모듈의 타입은 `mod.Type.name(args)`로 부르며 모든 백엔드에 적용한다.

인스턴스를 통한 호출은 컴파일 오류다. `p.make(2)`처럼 값에 이어 부르면 거부하고 `Point.make(2)`로 쓰도록 안내한다. `self`가 있는 메서드의 호출은 바뀌지 않는다.

이미 있는 규칙을 그대로 적용한다.

- 구조체와 enum에 모두 쓸 수 있다.
- 다른 모듈에서는 `pub` 함수만 부를 수 있다. 비공개 함수는 `E4011`이다.
- 제네릭 타입의 타입 인자는 인자와 기대 타입에서 추론한다.
- `async` 함수는 `await`가 필요하고(`E4029`), 계약식에서는 [ADR-0028](0028-contract-clause-calls.md)의 판정을 따른다.

구현하면서 다음을 정했다(2026-12-30).

- 타입 인자는 함수 이름 뒤에 적는다(`Box.empty<i64>()`). 타입의 매개변수를 먼저, 함수의 매개변수를 다음에 쓴다. 기존 호출 문법과 같아 파서를 바꾸지 않는다.
- 타입과 같은 이름의 지역 변수, 상수, 함수는 타입을 가린다. 다른 이름 해석과 같은 순서다.
- enum의 variant와 같은 이름의 연관 함수는 선언에서 `E4004`로 거부한다. 허용하면 `Shape.Dot(...)`의 뜻이 둘이 된다.
- 인스턴스를 통한 호출은 `E4008`이며 타입 이름으로 바꾸는 수정안을 함께 낸다.

트레이트의 연관 함수를 타입 매개변수로 부르는 `T.make()`와, 호출하지 않고 함수 값으로 쓰는 `Point.origin`은 포함하지 않는다. 뒤의 것은 [메서드 참조](../hotfix/2026-12-26-method-references.md)에서 다룬다.

## Alternatives

`self`가 없는 함수의 선언을 거부하면 구현은 간단하다. 그러나 명세의 규칙 2를 바꿔야 하고, 생성 함수를 타입에 묶을 수 없으며, 지금 선언해 둔 프로그램이 깨진다.

인스턴스를 통한 호출도 허용하면 쓰이지 않는 값을 수신자로 적게 되어, 메서드 호출과 구별하기 어렵다.

## Consequences

구현 전에는 인스턴스를 통한 호출이 `check`를 통과한 뒤 빌드에서 내부 오류로 실패했다. 따라서 이를 거부해도 실행되던 프로그램은 깨지지 않는다.

비공개 필드가 있는 타입은 모듈 함수 대신 `h.Counter.new()` 같은 생성 함수를 제공할 수 있다. 이름 해석, 모듈 export, WIT export, 자동 완성과 심볼 조회가 연관 함수를 다룬다. 상세 규칙은 압축 명세에, 내부 표현은 [제네릭과 타입 추론](../design/frontend/generics-and-type-inference.md)에 있다.

## Verification

- [language_defect_cases_e2e.rs](../../crates/avocet-cli/tests/language_defect_cases_e2e.rs)의 `associated_functions`(JIT, Debug, LLVM Release, WASM)와 `associated_async_function`(네이티브)
- [defect_rules_tests.rs](../../crates/avocet-hir/tests/defect_rules_tests.rs)의 `a_function_without_self_is_called_on_its_type`
- [wasm_wit_tests.rs](../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs), [lsp_protocol_tests.rs](../../crates/avocet-lsp/tests/lsp_protocol_tests.rs)

## Related Documents

- [연관 함수 호출 hotfix](../hotfix/completed/2026-12-28-associated-function-call.md)
- [RFC-0028](../rfcs/0028-struct-field-visibility.md)

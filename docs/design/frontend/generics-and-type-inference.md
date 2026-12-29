---
title: 제네릭과 타입 추론
id: DESIGN-FE-001
type: design
status: active
implementation: verified
since: v0.1.1
last-reviewed: 2026-12-30
related: [ARCH-COMP-001, DESIGN-MIR-001, DESIGN-CG-002]
---

# 제네릭과 타입 추론

## Overview

제네릭 함수와 메서드는 사용한 타입마다 별도 함수로 만든다(단형화). 타입 인자는 호출 인자와 기대 타입에서 추론한다. 같은 모듈과 다른 모듈, `check`와 빌드가 같은 결과를 내야 한다.

## Invariants

- 모듈이 다르더라도 같은 정의와 같은 타입 인자는 하나의 인스턴스다. 여러 모듈이 요청해도 링크 충돌이 없다.
- 인스턴스의 본문은 정의한 모듈이 만든다. 본문은 그 모듈의 비공개 이름을 쓸 수 있다.
- 추론한 호출과 타입 인자를 명시한 호출은 같은 인스턴스가 된다.
- 다른 모듈에서 요청한 인스턴스의 매개변수는 항상 빌림이다.
- 선언 기본값은 선언한 모듈의 이름 규칙으로 해석하고 사용할 때마다 평가한다.

## Algorithms

### 단형화

MIR에서 구체 타입이 정해진 호출을 모아 인스턴스를 만들고, 인스턴스 안의 제네릭 호출도 반복해 처리한다. 그 뒤 CFG를 다시 만들어 소유권 패스가 구체 타입을 보게 한다.

타입 인자가 한도(중첩 64단계, 타입 1,024개)를 넘는 첫 호출에서 단형화를 멈추고 그 호출에 `E4031`을 낸다. 인스턴스의 수가 끝없이 늘려면 타입도 끝없이 커져야 하므로 타입의 크기만 제한한다. 다른 모듈에 요청하는 인스턴스에도 같은 한도를 적용한다.

MIR에서 트레이트 메서드의 이름은 트레이트를 포함한다(`lib--Named-label`, [`trait_method_name`](../../../crates/avocet-mir/src/mvs.rs)). HIR의 호출은 어느 트레이트의 메서드인지 `HirCallee::Method::trait_name`에 기록하고, MIR이 모듈 이름까지 붙여 호출과 구현에 같은 이름을 쓴다. 따라서 한 타입이 같은 이름의 메서드를 가진 트레이트를 여럿 구현해도 단형화, 모듈 간 연결, 모든 백엔드가 이름만으로 구현을 정한다. 식별자에 없는 `-`를 쓰므로 내장 메서드와 겹치지 않는다. 진단에는 `source_method_name`이 준 원래 이름을 쓴다.

메서드 인스턴스는 호출 해석에 쓰는 메서드 이름을 유지하고 CFG 본문 이름에는 구체 수신 타입을 붙인다. 따라서 같은 모듈의 서로 다른 타입이 같은 이름과 타입 인자의 메서드를 가져도 MLIR의 함수 심볼이 충돌하지 않는다. Cranelift의 메서드 탐색과 모듈 간 인스턴스 요청은 기존 이름을 사용한다. [회귀 테스트](../../../crates/avocet-cli/tests/wasm_cross_module_e2e.rs)

### 모듈 간 인스턴스

1. 호출하는 모듈은 `이름$<인코딩한 타입 인자>`로 호출을 바꾸고 인스턴스 요청을 남긴다.
2. 드라이버는 정의한 모듈을 요청과 함께 다시 하강한다.
3. 정의한 모듈이 인스턴스를 다른 구체 함수처럼 내보낸다.

2단계의 각 라운드는 자기 인스턴스 목록과, 호출하는 이름들의 매개변수 소유권(`imported_modes`의 해당 항목)이 지난 하강과 같은 모듈의 MIR을 그대로 쓴다. 소유권 추론은 `imported_modes`를 호출 대상 이름으로만 읽기 때문이다. 이때 모든 소유 항목을 모으는 `owned_imports`만 새로 계산한다. [드라이버](../../../crates/avocet-cli/src/main.rs)

호출하는 쪽은 인스턴스가 만들어지기 전에 컴파일될 수 있다. 모르는 호출 대상은 모든 인자를 빌린다고 보므로, 인스턴스도 매개변수를 소유로 승격하지 않아야 두 쪽의 규약이 맞는다.

### 추론

1. 인자의 타입으로 타입 매개변수를 정한다. 리스트, 튜플, 옵션 안의 인자도 사용한다.
2. 정해지지 않은 매개변수는 기대 타입으로 정한다. 기대 타입은 `let` 주석, `return`, 매개변수, 구조체 필드, 리스트 원소, `if`와 `match` 분기, 기본값에서 오고 중첩 호출 안쪽으로 전달된다.
3. 둘이 충돌하거나 끝까지 정해지지 않으면 `E4001`이다. 정해지지 않은 매개변수의 이름과 타입 인자를 적는 패치를 함께 보고한다.

타입 이름만으로 구현을 정할 수 없는 `impl` 블록이 있다. 내장 타입, 다른 모듈의 타입, 타입 인자를 정한 제네릭 타입이 대상일 때다. HIR은 이런 블록의 메서드를 수신자를 첫 인자로 받는 함수로도 만든다(`HirImpl::functions`, `lib--Named-label$impl$i64`). 수신 타입을 아는 호출은 HIR이 바로 이 함수의 호출로 바꾼다. 수신자가 타입 매개변수면 단형화가 `MirProgram::impl_fns`에서 대상 타입이 맞는 함수를 찾는다. 이 표에는 가져온 모듈의 구현이 들어 있고, 인스턴스를 만드는 모듈에는 `CrossModuleGenerics`가 나머지 모듈의 구현을 더한다. 그 뒤의 모듈 간 호출, 제네릭 인스턴스, 백엔드 처리는 일반 함수와 같다. 구현이 타입에 적용되는지는 어디서나 `Ty::match_target`으로 정한다.

`self`가 없는 함수도 같은 방식으로 함수가 된다(`origin$impl$Point`). `Type.name(args)`는 HIR에서 이 함수의 호출이 되며 `impl`의 타입 매개변수가 함수의 타입 매개변수 앞에 놓인다. `pub` 타입의 `pub` 함수는 WIT에 `point-origin`으로 나간다.

제네릭 트레이트의 구현은 `resolve_trait_path`가 준 타입 매개변수를 구현의 타입 인자로 치환한 시그니처와 비교한다(`lower_impl`). 제약에는 타입 인자를 쓸 자리가 없으므로 제네릭 트레이트를 거부한다.

트레이트 제약은 트레이트와 구현을 모두 정의 모듈 이름으로 한정해 비교한다. `impl`의 제약은 각 메서드 시그니처의 `generic_bounds`에 넣는다. 본문 검사와 호출 검사가 같은 목록을 쓰고, 다른 모듈에도 시그니처와 함께 전달된다. 구조체와 enum의 제약은 `HirProgram::type_bounds`에 있다. 타입 표기와 생성한 값의 타입을 모아 두었다가 모든 구현을 등록한 뒤 `check_type_bounds`가 검사한다. 그래서 선언 순서가 결과에 영향을 주지 않는다.

### 열린 바인딩

타입 주석 없는 `let`의 값이 타입 일부를 모르면(`none`은 `Optional(Error)`, `Err(e)`는 `Result<Error, E>`, `[]`, `{:}`) 바인딩은 열린 타입으로 시작한다. 이후 타입을 기대하는 사용처가 바인딩의 타입을 정한다(`BodyChecker::learn_local_ty`, [`lower.rs`](../../../crates/avocet-hir/src/lower.rs)).

1. 대입, 그리고 기대 타입과 함께 검사하는 식별자(`return`, 꼬리 식, 타입 주석 `let`, 인자, 필드, 원소, payload)에서 `unify_branch_types`로 좁힌다. 생성자가 같을 때만 좁힌다. `T?` 자리의 일반 값은 `Some`으로 감싸지므로 `T`를 배운다.
2. `if`·`match` 분기가 통합되면 분기 값인 바인딩도 통합된 타입을 배운다.
3. 열린 동안 만든 복사본(`let copy = out`, `copy = out`)은 서로 연결되어 한쪽이 배운 타입을 같이 배운다.
4. MIR은 열린 초기화 식(`let m = {:}`)을 바인딩이 배운 타입으로 다듬어 만든다(`refine_expr_ty`, [`mvs.rs`](../../../crates/avocet-mir/src/mvs.rs)). 그래야 바인딩을 저장하고 해제하는 레이아웃이 하나다.

0.1.6-w7 전에는 대입만 바인딩을 좁혔다. 다른 사용처로 흘러간 `none`은 1워드로 저장되어 `Id<T>?`에서 Cranelift가 멈추거나 튜플에서 값을 잘못 읽었다.

## Interfaces and Contracts

- 증분 캐시 키에는 인스턴스 요청이 들어간다.
- 기본값은 선언한 모듈에서 함수로 만들어 다른 모듈이 호출한다. 기본값 표의 키는 파일이 달라도 겹치지 않는다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| 모듈 간 인스턴스, `check`와 실행의 일치 | [cli_check_build_parity_e2e.rs](../../../crates/avocet-cli/tests/cli_check_build_parity_e2e.rs) |
| 선언 기본값 | [language_declaration_defaults_e2e.rs](../../../crates/avocet-cli/tests/language_declaration_defaults_e2e.rs) |
| 기대 타입 추론 | [language_generic_inference_e2e.rs](../../../crates/avocet-cli/tests/language_generic_inference_e2e.rs) |
| 트레이트 구현의 대상 타입 | [language_defect_cases_e2e.rs](../../../crates/avocet-cli/tests/language_defect_cases_e2e.rs)의 `trait_targets`, `trait_std_targets`, [defect_rules_tests.rs](../../../crates/avocet-hir/tests/defect_rules_tests.rs) |
| 연관 함수 | [language_defect_cases_e2e.rs](../../../crates/avocet-cli/tests/language_defect_cases_e2e.rs)의 `associated_functions`, [defect_rules_tests.rs](../../../crates/avocet-hir/tests/defect_rules_tests.rs) |
| 열린 바인딩 | [open_binding_tests.rs](../../../crates/avocet-hir/tests/open_binding_tests.rs), [memory_storage_matrix_e2e.rs](../../../crates/avocet-cli/tests/memory_storage_matrix_e2e.rs)의 `open_bindings_take_the_type_of_their_use_in_every_backend` |

## Implementation Status

구현과 위 테스트가 0.1.1에 포함되어 있다. 소스는 [`monomorph.rs`](../../../crates/avocet-mir/src/monomorph.rs), [`cross_module.rs`](../../../crates/avocet-mir/src/cross_module.rs), [`infer.rs`](../../../crates/avocet-hir/src/infer.rs)다.

## Known Limitations

고계 다형성, `where` 절, 트레이트 객체는 지원하지 않는다.

## Related Documents

[컴파일러 구조](../../architecture/compiler.md) · [최적화 파이프라인](../mir/optimization-pipeline.md) · [ABI 하강](../codegen/abi-lowering.md)

---
title: 계약식 하강
id: DESIGN-MIR-005
type: design
status: active
implementation: complete
since: v0.1.8
last-reviewed: 2027-01-02
related: [RFC-0030, ADR-0028, ADR-0030]
---

# 계약식 하강

## Overview

`requires`와 `ensures`의 조건, `old(...)`의 피연산자를 각각 하나의 MIR 함수로 만든다. 계약이 있는 함수의 CFG는 이 함수를 호출하고 결과를 검사한다. 백엔드는 계약식을 직접 해석하지 않으므로 함수 본문에서 지원하는 식은 계약에서도 같은 결과를 낸다.

구조체 `invariant`의 조건도 같은 방식의 함수다. 레코드를 만들거나 바꾸는 CFG가 이 함수를 호출한다.

## Requirements

- [계약 명세](../../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트), [RFC-0030](../../rfcs/0030-contract-clause-calls.md)
- 허용하지 않는 호출은 HIR에서 `E4030`으로 거부한다. MIR과 백엔드는 이미 허용된 계약식만 받는다.

## Invariants

- 계약 함수는 읽는 매개변수만 빌린다. 인자를 바꾸거나 해제하지 않는다.
- 검사 순서는 `requires`, `old(...)` 평가, 본문, `ensures`다. 비동기 함수는 `requires` 앞에서 취소를 확인한다.
- `ensures`는 정상 반환과 `?` 전파에서 검사한다. 취소되면 반환값이 없으므로 검사하지 않는다.
- 계약 함수가 만든 임시 값은 그 함수가 반환하기 전에 해제된다.
- `invariant`는 레코드를 만든 뒤와 조건이 읽는 필드를 바꾼 뒤에 검사한다. 바뀐 자리를 포함하는 레코드를 안쪽부터 바깥쪽으로 모두 검사하고, Map 엔트리는 다시 저장한 뒤에 검사한다. 바꾸지 않은 레코드는 이미 조건을 만족하므로 함수의 진입과 반환에서 검사하지 않는다. 예외는 호스트가 값을 넘기는 WASM export의 진입뿐이다.
- 계약 함수는 공개 API가 아니다. WIT export와 LLVM 함수 수 집계에서 제외하고, 진단에는 `requires of f`처럼 원래 이름으로 표시한다.

## Data Structures

| 이름 | 역할 | 결과 |
| --- | --- | --- |
| `$requires$<함수>$n` | 사전 조건 | `bool` |
| `$ensures$<함수>$n` | 사후 조건. 매개변수 뒤에 `old` 값과 `result`를 받는다 | `bool` |
| `$old$<함수>$n` | 참조 카운트가 있는 `old` 값 | 소유 값 |
| `$read$<함수>$n` | 참조 카운트가 없는 `old` 값 | 스칼라 |
| `<구조체>$invariant$n` | 불변식. 조건이 읽는 필드만 매개변수로 받는다 | `bool` |

`$old$`와 `$read$`를 나누는 이유는 유일성 분석이다. 스칼라를 반환하는 함수는 빌린 인자를 보관할 수 없으므로 호출 뒤에도 인자는 유일하다. `$old$`의 결과는 인자를 공유할 수 있으므로 뒤따르는 쓰기에 COW 검사를 남긴다.

트레이트 메서드의 계약식은 트레이트의 모듈에서 `Trait$contract$메서드$n`이라는 일반 함수가 된다. 조건마다 하나, `old(...)`마다 하나이며 읽는 매개변수만 받는다. 이름에 쓸 수 없는 문자(`Box<T>`의 `<`)는 `$-3c`처럼 코드로 바꾼다.

표준 라이브러리 함수의 계약은 호출 위치마다 생성한 `std$…$checked$n` 함수가 검사한다. 계약식은 라이브러리의 모듈에서 해석하고 위치는 호출 위치로 바꾼다. [생성 방법](../stdlib/declarations-and-bindings.md#계약-검사)

`MirContract`는 조건의 위치와 원문, 위 함수들의 ID, `requires a.len == b.len`에서 얻은 길이가 같은 리스트 쌍을 보관한다.

## Algorithms

1. **판정.** HIR 검사가 끝난 모듈에서 함수마다 계약에 쓸 수 있는지 판정해 `FnSig.contract_blocker`에 이유와 위치를 기록한다. 모듈 export가 이 값을 전달하므로 의존 모듈은 본문을 다시 분석하지 않는다. 증분 검사는 export가 바뀐 의존 모듈을 다시 검사한다.
2. **상속.** 구현 메서드의 계약 앞에 트레이트의 계약을 넣는다. 조건은 트레이트 모듈의 함수 호출 하나이고, `old`가 있으면 `f(x, old(g(x)), result)` 형태다. 계약식의 이름은 트레이트의 모듈에서 풀리므로 비공개 상수와 함수도 쓸 수 있다. 원문에서는 매개변수 이름만 구현의 이름으로 바꾼다. `HirTrait.contracts`가 함수 이름과 위치를 모듈 export로 전달한다.
3. **생성.** 본문을 MIR 트리로 바꿀 때 계약식도 함께 하강해 함수로 만든다. 제네릭 함수의 계약 함수는 선언한 함수와 같은 타입 인자로 단형화한다.
4. **호출.** CFG 생성기는 `Call`로 결과를 임시 값에 받고 `ContractCheck`로 검사한다. 불변식은 HIR의 `HirInvariant.reads`에 적힌 필드를 인자로 넘긴다. `ContractCheck.site`는 레코드를 만들거나 바꾼 식의 위치다.
5. **불변식의 인스턴스.** 불변식 함수는 구조체를 선언한 모듈에 있으므로 그 모듈의 비공개 상수와 함수를 쓴다. 제네릭 구조체는 단형화에서 나타난 레코드 타입마다 인스턴스를 만들고, 다른 모듈의 인스턴스는 제네릭 함수와 같은 경로로 요청한다.
6. **증분 빌드.** 불변식 호출은 MIR 트리에 없고 CFG에만 있다. 함수 지문은 호출할 불변식 함수의 이름과 조건 원문을 포함하고, AOT의 import 수집은 CFG도 읽는다.
7. **최적화.** 계약 함수도 구조적 비교, Perceus, 유일성, 탈출 분석을 다른 함수와 같은 순서로 거친다.

## Error Handling and Edge Cases

- 거짓인 조건은 `E3012`, `E3013` 또는 `E3014`다. 조건을 평가하다가 발생한 트랩은 계약 함수에서 그대로 전파되어 원래 코드를 유지한다.
- 물려받은 계약의 위반은 트레이트의 계약식을 가리킨다. 트레이트가 다른 모듈에 있으면 그 모듈의 파일을 표시한다.
- 트레이트의 계약식이 규칙을 어기면 트레이트에서 한 번만 보고한다. 구현체에서는 다시 보고하지 않는다.
- JIT의 `E3012`는 계약이 있는 함수를 호출한 위치를 가리킨다. 계약 함수의 호출이 호출 위치를 덮어쓰지 않도록 이전 값을 복원한다.

## Backend-specific Considerations

- **Cranelift.** `requires`만 있는 함수가 인자를 제자리에서 갱신하면 호출 없는 본문 경로를 쓴다. 이때만 [`jit_contracts.rs`](../../../crates/avocet-codegen-cranelift/src/support/contracts.rs)의 래퍼가 본문 앞에서 `requires`를 검사한다.
- **LLVM과 WASM.** 검사 뒤에 `requires`의 원문을 가정으로 남겨 경계 검사 제거에 쓴다. 물려받은 계약의 원문에 매개변수가 아닌 이름이 있으면 구현의 매개변수와 이름이 겹칠 수 있으므로 가정으로 쓰지 않는다.
- **WASM.** export의 진입에서 레코드 매개변수의 불변식을 검사한다. 검사는 모듈을 링크하기 전에 진입 모듈의 MIR에 넣는다. 사후 조건 위반은 `E3013: postcondition_failed` 함수에서 종료한다.

## Performance Considerations

Release에서는 LLVM이 계약 함수를 인라인한다. Cranelift는 인라인하지 않으므로 Debug와 JIT는 조건과 `old`마다 호출 비용을 낸다. 이전 구현과 비교한 값은 [hotfix 결과](../../hotfix/completed/2026-12-26-contract-clause-calls.md#결과)에 있다.

## Testing and Verification

- [`contract_call_tests.rs`](../../../crates/avocet-hir/tests/contract_call_tests.rs): 허용과 거부, 원인 위치, 모듈 export
- [`language_contract_clause_calls_e2e.rs`](../../../crates/avocet-cli/tests/language_contract_clause_calls_e2e.rs): 네 백엔드의 결과, 트랩 코드, 할당, 모듈 경계
- [`language_contract_old_values_e2e.rs`](../../../crates/avocet-cli/tests/language_contract_old_values_e2e.rs): `old(...)`의 평가 시점과 소유권
- [`trait_contracts.avo`](../../../crates/avocet-cli/tests/defect_edges/trait_contracts.avo): 물려받은 계약의 직접 호출, 제네릭 호출, 다른 모듈, `old`와 `result`
- [`invariant_conditions.avo`](../../../crates/avocet-cli/tests/defect_edges/invariant_conditions.avo), [`invariant_modules.avo`](../../../crates/avocet-cli/tests/defect_edges/invariant_modules.avo): 불변식의 조건, 검사 지점, 제네릭과 다른 모듈의 구조체를 네 백엔드에서 실행
- [`stdlib_api_coverage_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs): 모든 공개 내장 연산의 분류

## Implementation Status

상속은 [`trait_contracts.rs`](../../../crates/avocet-hir/src/lower/trait_contracts.rs), 판정은 [`contract_calls.rs`](../../../crates/avocet-hir/src/lower/contract_calls.rs), 함수 생성은 [`contracts.rs`](../../../crates/avocet-mir/src/contracts.rs)와 [`invariants.rs`](../../../crates/avocet-mir/src/invariants.rs), 호출과 검사는 [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)에 있다.

## Related Documents

- [ADR-0028](../../adr/0028-contract-clause-calls.md)
- [ADR-0030](../../adr/0030-trait-contract-inheritance.md): 트레이트 계약의 상속
- [구조적 비교 하강](../frontend/structural-equality-lowering.md)
- [표준 라이브러리 선언의 연결](../stdlib/declarations-and-bindings.md)
- [MIR 최적화 순서](optimization-pipeline.md)

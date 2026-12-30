---
title: MIR 검사와 최적화 파이프라인
id: DESIGN-MIR-001
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-30
related: [ARCH-COMP-001, DESIGN-MEM-002, DESIGN-MEM-003, DESIGN-MEM-004, DESIGN-MEM-005, DESIGN-MIR-002, DESIGN-MIR-006, ADR-0011, RFC-0011, RFC-0013]
---

# MIR 검사와 최적화 파이프라인

## Overview

모든 백엔드는 같은 패스를 거친 MIR을 받는다. 순서는 [`lower_with_imports`](../../../crates/avocet-mir/src/lib.rs)가 정한다. 아래 순서를 바꾸는 것은 설계 변경이다.

## 리스트 읽기

[ADR-0009](../../adr/0009-list-index-out-of-bounds.md)와 [ADR-0014](../../adr/0014-list-index-write-bounds.md)에 따라 [CFG](../../../crates/avocet-mir/src/cfg_builder.rs)의 리스트 인덱스 읽기·쓰기 검사는 원본 대괄호 위치를 갖는다. Cranelift는 부호 없는 비교로 하한과 상한을 함께 검사한다. MLIR은 같은 조건을 명시적 검사로 내리고 동일한 리스트와 인덱스의 양쪽 경계가 모든 유입 경로에서 증명될 때만 중복 검사를 제거한다. 검사와 저장 사이에는 사용자 호출이 없고, 인덱스 대입의 기존 순서대로 수신자·인덱스, RHS, 검사, 저장을 실행한다. 실패 경로는 `avocet_trap_list_bounds(i64 index, i64 len, i32 line, i32 col)`로 전달한다. 위치 미상은 (0, 0)이다. [실행 검증](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)

## 피연산자의 값

CFG는 변수, 필드, 원소를 복사하지 않고 장소로 적으며, 그 장소를 쓰는 명령에서 값을 읽는다. 명세의 평가 순서를 지키려면 뒤의 피연산자가 실행되기 전에 읽어야 하는 경우가 둘 있다. [`evaluation_order`](../../../crates/avocet-mir/src/cfg_builder/evaluation_order.rs)가 이를 찾아 값을 임시 변수로 옮긴다.

- 뒤의 피연산자가 장소의 변수에 대입하거나, 변수를 `mut`로 넘기거나, 내장 변경 메서드를 부른다. 소유 참조가 하나 늘므로 뒤의 변경은 COW로 갈라진다.
- 장소가 리스트·Map 원소를 읽고, 뒤의 피연산자가 상수나 장소보다 복잡하다. 경계 검사 트랩이 뒤의 피연산자보다 먼저 일어나야 한다.

복합 대입의 대상에도 같은 판단을 쓴다. `CompoundAssign`은 우변 값이 준비된 뒤 대상을 읽으므로, 위 두 경우에는 기존 값을 임시 변수로 먼저 읽고 그 임시 변수에 `CompoundAssign`을 적용한 뒤 대상에 저장한다([RFC-0022](../../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md), [실행 검증](../../../crates/avocet-cli/tests/language_compound_assignment_order_e2e.rs)). 그 밖의 복합 대입은 명령 하나로 남는다.

Map 항목 안의 필드나 원소는 항목을 임시 변수로 읽어 고친 뒤 다시 저장한다. 읽기는 우변이나 인자를 실행한 뒤에 한다. 먼저 읽으면 그동안 항목이 받은 변경을 다시 저장할 때 덮어쓴다. 대입, `mut self` 메서드, 내장 변경 메서드, 가변 인자가 모두 자리를 정하는 단계(`lower_update_place`)와 항목을 읽는 단계(`stage_map_entries`)를 나누어 이 순서를 지킨다. 복합 대입은 기존 값을 우변보다 먼저 읽으므로 우변이 Map을 바꿀 수 있을 때만 항목을 두 번 읽는다([실행 검증](../../../crates/avocet-cli/tests/collections_map_entry_update_order_e2e.rs)).

호출이 `mut` 인자나 `mut self`로 갱신하는 변수를 일반 인자도 읽으면(`f(xs, xs)`) 그 힙 값도 임시 변수로 옮긴다. 피호출 함수가 빌린 값을 실행 중에 해제하거나 제자리에서 고치지 않게 하기 위해서다.

그 밖의 피연산자는 그대로 빌리므로 `dup`이나 복사가 생기지 않는다. 범위 `for`의 끝과 간격은 본문이 바꿀 수 있어, `mut` 변수에서 온 값을 항상 옮긴다. HIR에서 펼치는 내장 메서드(`min`, `max`, `get`, `contains`, `index_of`, `fold`)는 [`core_methods.rs`](../../../crates/avocet-hir/src/lower/core_methods.rs)가 같은 순서로 수신자를 먼저 묶는다.

## Algorithms

| 순서 | 패스 | 하는 일 | 이 위치에 있는 이유 |
| ---: | --- | --- | --- |
| 1 | `mvs`, `aliasing` | HIR을 MIR로 하강하고 `E2041`, `E2042`, `E2043`을 검사한다. CFG 만들기 전에 [IterationPlan adapter gate](iteration-plan.md#plan-model)로 증명된 identity `map`만 제거한다. | 사용자가 쓴 구조에서 검사해야 위치가 정확하고, 최적화가 소유권 cleanup 전에 CFG source를 확정한다. |
| 2 | `inline` | 반복문에서 부르는 작은 비재귀 함수를 펼침 | 뒤의 재사용과 스택 승격이 함수 경계를 넘어 동작한다. |
| 3 | `async_lower` | `async` 상태 기계, 태스크 탈출 검사 `E2044`. `TaskScope` 값은 `task.scope` 클로저의 매개변수에서만 나오고 스코프 밖으로 나갈 수 없으므로, 스코프를 받은 함수의 `spawn`은 검사하지 않는다. | 태스크 핸들의 수명은 소유권 분석 전에 확정한다. |
| 4 | `ffi_safety` | `E6010`, `E6022`, `W6030` | 변환되지 않은 사용자 코드를 검사한다. |
| 5 | `monomorph`, `cross_module` | 구체 인스턴스 생성, 모듈 간 요청 | 참조 카운팅이 필요한지는 구체 타입이 있어야 안다. |
| 5a | `kernel_safety`, `par_kernel` | `E5010` 검사, 커널이 부르는 함수를 펼침 | 제네릭 함수가 스칼라만 쓰는지는 타입 인자가 정한다. |
| 6 | `task_outline` | 태스크 콜백을 함수로 분리(코드 생성할 때만) | 캡처가 소유권 분석에 보여야 한다. |
| 7 | [`perceus`](../memory/perceus.md) | `dup`, `drop`, 빌림 추론 | 뒤의 패스는 명시된 소유권을 바꾼다. |
| 8 | [`fbip`](../memory/fbip.md) | 재사용과 `dup`/`drop` 상쇄 | `drop` 위치가 정해진 뒤에 짝을 찾는다. |
| 9 | `promote` | 스레드 경계에 원자적 승격 삽입 | 승격되는 값을 10이 탈출로 보아 스택에 두지 않는다. |
| 10 | [`escape`](../memory/stack-promotion.md) | 탈출하지 않는 값을 스택으로 | 남은 힙 할당만 11의 대상이 된다. |
| 11 | [`uniqueness`](../memory/copy-on-write.md) | 제자리 갱신 전에 `make_unique` 삽입 | 스택에 둔 값에는 검사가 필요 없다. |
| 12 | `codegen_support` | 미지원 조합을 `E4017`로 보고 | 실제로 코드 생성할 형태를 본다. |
| 13 | [`large_functions`](../codegen/llvm.md#매우-큰-함수) | 매우 큰 함수를 `W7001`로 경고 | 백엔드가 받는 명령을 센다. |

CFG를 만들 때 `for`에 직접 넣은 `str.chars()`와 `str` 순회를 UTF-8 바이트 오프셋 루프로 하강한다. 순회 원본을 한 번 평가해 루프 동안 소유 참조를 보존하고, 연속 바이트는 건너뛴다. 바이트 읽기는 오프셋이 원본 길이보다 작다고 확인한 경로에서만 실행한다. 본문이 `str` 값을 사용하면 스칼라 하나의 바이트만 복사해 독립적인 문자열로 만든다. 바인딩의 모든 사용이 단일 ASCII 리터럴과의 동등 비교일 때는 첫 바이트로 비교한다. ASCII 바이트와 멀티바이트 스칼라의 첫 바이트 범위는 겹치지 않는다. 리스트 값으로 사용하는 `chars()` 호출은 기존 방식으로 하강한다. CFG 생성에서 도입한 참조와 문자 값의 수명은 Perceus가 분석한다.

`sort_by`는 비교 함수를 인라인한 안정적인 bottom-up 병합 정렬로 하강한다. 원본은 읽기 전용으로 두고, 전체 범위 `__slice`로 독립적인 두 작업 목록을 만든 뒤 번갈아 쓴다. 리스트 슬라이스 결과는 새 저장소를 소유하므로 유일성 분석이 루프를 가로질러 소유권을 추적하고 원소 쓰기의 COW 검사를 제거한다. 네이티브 Release에서 리스트 `__slice`는 LLVM의 `avocet.list_slice` 연산으로 런타임 범위 복사를 호출한다. 힙 원소의 참조는 `CoreShared` 메서드 계약에 따라 복사 결과에서 증가한다. 인덱스 검사는 증명된 범위만 제거하며, 나머지는 유지한다.

인라인한 비교 클로저의 `mut` 없는 매개변수는 일반 함수의 기본 매개변수처럼 원소를 읽기 전용으로 빌린다([RFC-0011](../../rfcs/0011-borrowed-sort-comparator-elements.md)). HIR 하강은 해당 지역 변수에 `borrowed`를 표시하고, CFG 생성은 범위 검사하는 원소 위치를 임시 값 없이 그 지역 변수에 바로 묶는다. 클로저는 컴파일러가 만든 작업 목록을 이름으로 가리킬 수 없고, 비교가 끝날 때까지 작업 목록에 쓰지 않으므로 빌림은 비교 본문 동안 유효하다. Perceus의 처리는 [빌린 지역 변수](../memory/perceus.md#algorithms)에 있다. `mut` 매개변수는 기존처럼 원소의 복사본을 소유한다. 함수 이름 비교자는 일반 호출 규칙을 따른다.

일반 함수의 인라인 인자도 CFG에 한 번만 평가해 묶는다. 합성한 지역 변수가 참조를 소유하는지는 [Perceus의 인라인 인자 빌림 검사](../memory/perceus.md#인라인-호출의-인자)가 정한다.

힙 원소의 병합 쓰기는 전용 `list_move` MIR 명령으로 워드를 옮기며 원소별 `dup`·교체·해제를 하지 않는다. 코드 생성용 CFG를 만든 직후 병합 인덱스가 작업 목록의 범위 안임을 증명하고, 증명한 이동은 백엔드가 범위를 검사하지 않는다([RFC-0013](../../rfcs/0013-sort-merge-element-moves.md), [설계](sort-merge-element-moves.md)). Cranelift 네이티브와 LLVM Release에 구현되어 있다. WASM의 `__slice` 미지원 때문에 WASM 정렬 경로는 아직 완료되지 않았다.

## Invariants

- 오류 검사는 사용자의 프로그램을 근거로 한다. 최적화가 진단을 바꾸지 않는다. 예외는 컴파일 비용을 알리는 경고 `W7001`이며, 백엔드가 받는 크기를 근거로 한다.
- 7 이후의 패스는 각 값의 소유 개수를 보존한다. 어떤 실행 경로에서도 소유한 값은 정확히 한 번 소비되거나 해제된다.
- CFG의 지역 변수 이름은 본문 안에서 하나의 변수만 가리킨다. 내장 메서드 호출은 수신자와 그 안의 첨자를 이름으로 적기 때문이다(`b.items.push`, `t[i].push`). [CFG 생성](../../../crates/avocet-mir/src/cfg_builder.rs)이 매개변수의 이름은 그대로 두고, 이미 쓰인 이름이거나 임시 값처럼 보이는 이름(`_t0`)의 변수는 `이름#번호`로 바꾼다. 계약 식의 이름은 매개변수를 가리킨다. 사용자에게 보이는 메시지에는 `source_callee`로 원래 이름을 쓴다.
- 패스와 백엔드는 지역 변수를 [`MirCfgLocals`](../../../crates/avocet-mir/src/cfg_locals.rs)의 `by_id`, `by_name`, `position`으로 찾고, callee에 적힌 이름은 `MirCfgBody::named_place`로 해소한다. 명령마다 목록을 훑으면 긴 함수의 컴파일 시간이 길이의 제곱으로 는다. 색인은 첫 조회에서 만들고 목록을 가변으로 빌리면 버리므로, 한 순회 안에서 조회와 변경을 번갈아 하지 않는다. 색인은 직렬화와 동등 비교에 들어가지 않는다.
- 패스 사이의 분석 결과는 [분석 결과 공유 설계](analysis-sharing.md)의 규칙에 따라 재사용하고 무효화한다.
- 값을 읽는 모든 위치를 사용으로 센다. 메서드의 수신 객체, 계약 식, `defer`도 포함한다.
- 5에서 본문이 바뀌면 CFG를 다시 만든 뒤 7로 넘어간다.
- 백엔드는 소유권 명령을 추가하거나 빼지 않는다.

## Testing and Verification

피연산자의 순서와 값은 [`value_eq_evaluation.avo`](../../../tests/llvm_values/value_eq_evaluation.avo)를 네 실행 경로에서 돌리는 [`language_generated_equality_functions_e2e.rs`](../../../crates/avocet-cli/tests/language_generated_equality_functions_e2e.rs)와 [`value_eq_mir_tests.rs`](../../../crates/avocet-mir/tests/value_eq_mir_tests.rs)가 확인한다.

큰 함수의 기준과 대상은 [`large_function_tests.rs`](../../../crates/avocet-mir/tests/large_function_tests.rs)가 확인한다.

지역 변수 조회, 순환 판정, 긴 함수의 처리 시간은 [`cfg_lookup_and_cycle_tests.rs`](../../../crates/avocet-mir/tests/cfg_lookup_and_cycle_tests.rs)가 확인한다.

패스별 단위 테스트는 [`crates/avocet-mir/tests`](../../../crates/avocet-mir/tests)에 있다. `avocet check --dump-mir`로 결과를 볼 수 있다. 실행 의미는 [`language_mvs_value_semantics_e2e.rs`](../../../crates/avocet-cli/tests/language_mvs_value_semantics_e2e.rs)가 JIT, Debug, Release에서 확인한다. 가려진 변수는 같은 파일의 `a_shadowed_binding_is_updated_on_its_own`과 `a_shadowed_binding_is_released_on_its_own`이 WASM까지 확인한다.

UTF-8 순회의 값 및 할당은 [JIT 실행 검사](../../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)와 [Debug·LLVM 실행 검사](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)가 확인한다.

## Implementation Status

표의 모든 패스가 구현되어 있다.

## Known Limitations

호스트 네이티브 검사에서는 MIR 검사 후 [Cranelift 선택 분석](../../../crates/avocet-codegen-cranelift/src/support/project.rs)을 실행한다. 거부된 본문의 진단은 [ADR-0008](../../adr/0008-native-check-rejected-bodies.md)을 따른다.

## Related Documents

[컴파일러 구조](../../architecture/compiler.md) · [메모리 관리 구조](../../architecture/memory-management.md)

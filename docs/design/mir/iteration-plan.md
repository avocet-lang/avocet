---
title: 공통 IterationPlan과 MIR 소유권 cleanup
id: DESIGN-MIR-003
type: design
status: active
implementation: complete
since: v0.1.4
last-reviewed: 2026-12-30
related: [RFC-0018, ADR-0019, ADR-0032, RFC-0021, RFC-0008, RFC-0017, DESIGN-MIR-001, DESIGN-MEM-002]
---

# 공통 IterationPlan과 MIR 소유권 cleanup

## Overview

[RFC-0018](../../rfcs/0018-common-iteration-design.md)과 [ADR-0019](../../adr/0019-common-iteration-semantics.md)에 따라 source, item type, iteration order와 item access를 HIR/MIR의 typed plan으로 표현하고 MIR CFG에서 backend-independent하게 낮춘다. 어댑터의 클로저와 source가 할 수 있는 일은 [Effect Summary](#plan-model)로 기록한다. 새 융합 최적화는 별도 RFC에서 정한다([ADR-0032](../../adr/0032-sequential-collection-operations.md)).

## Goals and Non-goals

- List, Map, Range 및 eager adapters에 같은 방문 대상, 평가, effect 및 ownership 의미를 적용한다.
- direct plan에 runtime iterator object와 per-item allocation을 요구하지 않는다.
- read-only item borrow와 escape 지점의 ownership 획득을 MIR에서 구별한다.
- LLVM/Cranelift backend selection은 기존 함수 단위 fallback 정책을 유지한다.
- user-defined iterator API, `break`/`continue`, 새 early-termination API, lazy/parallel iteration은 구현하지 않는다.

## Invariants

- Source expression은 한 번 평가되고 source owner는 마지막 cleanup edge까지 살아 있다.
- Active item은 source 안에서만 read-only borrowed 상태다. Escape는 명시적 owned-value 획득 또는 진단이다.
- Snapshot의 item membership는 loop 실행 중 변경되지 않는다. List/Range/String의 정의된 순서는 유지한다. Map 기본 순회 순서는 미정이며 백엔드 간 같을 필요가 없다. Mutation은 별도 MVS/COW branch에 반영한다.
- Cursor는 `0 <= i <= len`을 만족하며 각 정상 step은 유한 sequence에서 정확히 한 칸 진행한다.
- 모든 exit에서 live owner, owned temporary와 closure environment는 정확히 한 번 정리된다.
- Backend lowering은 정의된 source order, 관찰 가능한 event, 언어가 정의한 오류와 ownership result를 보존한다. 내부 allocation count 및 복구 불가능한 OOM의 발생·시점은 보존 계약이 아니다([RFC-0021](../../rfcs/0021-memory-exhaustion-optimization-policy.md)).

## Plan Model

현재 HIR `HirIterationPlan`과 MIR `MirIterationPlan`은 source(`Expression` 또는 `Range`), concrete item type, iteration order(`SourceDefined` 또는 `Unspecified`), item access(`ReadOnlyBorrow`) 및 source Effect Summary를 운반한다. Summary는 side effects, traps, evaluation order, termination, ownership 및 item dependencies 축마다 `Known` 또는 `Unknown`을 기록한다. 뒤의 네 축은 반복 계약이 정한다. Source는 한 번 평가되고 유한하며, 보유된 source에서 원소를 빌리고, 원소는 source의 위치로 정해진다. Side effects와 traps는 source 식을 분석해 채운다.

`map`, `filter`, `count`, `fold`가 만드는 HIR loop에는 adapter graph를 함께 둔다. 각 node는 입력/출력 타입, 클로저의 Effect Summary와 source span을 기록한다. 노드의 span이 식의 span과 같을 때만 그 식의 graph로 본다. 다른 목적으로 어댑터를 실행하는 블록은 graph가 없다. `find`, `any`, `all`은 index loop로 낮아지므로 graph가 없다.

클로저와 source는 같은 분석([`iteration_effects.rs`](../../../crates/avocet-hir/src/iteration_effects.rs))을 쓴다. 분석은 아는 식에서만 효과가 없음을 증명하고, 나머지는 `Unknown`으로 둔다.

| 축 | 없음 또는 확정 | 일어날 수 있음 | `Unknown` |
| --- | --- | --- | --- |
| Side effects | 읽기, 연산, 클로저가 선언한 변수의 변경, 순수 내장 메서드 | `print`, 바깥 변수의 변경 | 함수·메서드·함수 값 호출, `await` |
| Traps | 비교, 논리·비트 연산, 실수 산술, 문자열 연결 | 정수 산술과 시프트, 인덱스, 정수로의 변환, `assert`, 0일 수 있는 범위 step | 호출, 내장 메서드, 구조체 생성(`invariant`), 구조적 비교 |
| Termination | `while`과 호출이 없음 | 해당 없음 | `while`, 호출 |
| Ownership | 빌린 원소나 스칼라 반환, 또는 새 값 반환(`OwnedResult`) | 해당 없음 | 부작용이 있는 스칼라 클로저 |
| Item dependencies | 독립 | `fold`, 바깥 변수를 바꾸는 클로저 | 호출 |

부작용이 없는 내장 메서드의 목록은 계약식 검사([RFC-0030](../../rfcs/0030-contract-clause-calls.md))와 함께 쓴다.

MIR은 graph를 보존하고 CFG lowering 전에 `IterationAdapterGraph::permits_pure_fusion`으로 판정한다. 모든 클로저가 순수·무trap·유한·독립이고 빌린 원소나 스칼라만 반환할 때 열린다. 열린 graph에서는 same-type identity `map`의 결과 리스트를 만들지 않고 원본 source를 쓴다. `xs.map(|x| x).filter(|x| x > 0)`의 `map`은 제거되고, `filter(|x| f(x))` 앞에서는 남는다. 일반 map/filter fusion, callback 재배치와 vectorization은 구현하지 않으며 [ADR-0032](../../adr/0032-sequential-collection-operations.md)에 따라 별도 RFC에서 정한다. Runtime adapter result가 eager list이어도 내부 allocation 자체를 요구하는 의미 계약으로 보지 않으며, 명시적으로 정의된 recoverable/observable failure는 보존한다.

List/String/Map collection source와 Range 모두 공통 plan을 사용하고, CFG builder는 source variant로 기존 정적 loop lowering을 선택한다.

각 finite source는 방문 대상 sequence와 cursor `i`로 모델링한다. `0 <= i <= |S|`; 정상 item step은 `i`에서 `i+1`로 전진한다. `i == |S|`는 exhaustion이다. 기본 Map traversal은 snapshot의 각 entry를 한 번 방문하고 order를 정의하지 않는다. Map 기본 순회는 정렬 및 ordering scratch allocation 없이 구현할 수 있어야 한다. 결정적인 순서가 필요하면 `m.keys().sorted()`를 순회하고 `m[key]`로 읽는다. 별도 API는 두지 않는다. WASM은 `sorted()`를 지원하지 않는다.

## Ownership and Snapshot

- Source expression은 한 번 평가하고 owner를 plan 시작부터 모든 exit까지 유지한다.
- Current item은 기본적으로 source 안의 read-only borrow다. Body local use와 synchronous non-escaping callback은 borrow를 유지할 수 있다.
- Return, heap storage, owned adapter output, escaping capture 및 await를 넘는 값은 typed ownership 획득이 필요하다. 획득할 수 없는 borrow escape는 compiler 진단이다.
- 원본 List/Map binding의 변경은 retained snapshot에 영향을 주지 않는다. MVS가 공유 경로를 copy하고 수정 branch를 변경한다.
- 분석이 source 및 모든 alias에 쓰기가 없음을 증명하면 snapshot은 논리적으로 유지하되 전용 retain/release를 제거할 수 있다. 쓰기 가능성이 `Unknown`이면 제거하지 않는다.
- Adapter output이 owned value를 만들면 결과 collection이 이를 소유하고, 버려진/미선택 임시 값은 해당 edge에서 drop한다.

## Source Contracts

### List and String

List는 index 증가 order다. List `push`/mutation이 source와 alias를 변경하면 COW가 원래 plan의 sequence를 보존한다. `str.chars()`는 기존 eager `[str]` API로, Unicode scalar 하나를 담은 각 `str`을 source order로 반환한다. Grapheme iteration은 지원하지 않는다.

### Map

Map은 순서 없는 key-value correspondence다. Default traversal visits every entry in its starting snapshot exactly once, without guaranteeing order. Iterator borrows key and value. Snapshot 중 update/delete는 source binding과 alias에 따라 COW branch에 반영되고 plan의 원래 membership은 유지된다. Backend parity는 방문 대상과 횟수, snapshot 및 ownership contract를 보장하며 순회 순서는 보장하지 않는다. 결과가 순서에 의존하면 명시적 sorted traversal을 쓰거나 순서 독립성을 증명한다. Unsupported target의 Map diagnostic은 반복 source expression span을 가리킨다.

#### Native LLVM Map cursor

A generated Map loop gives LLVM a distinct iteration site, with the retained source and a private key-snapshot operand. Cranelift and WASM lower that operand to their existing owned key list. LLVM uses the operand's MIR temporary ID to reserve one aligned cursor and output area per site, in the function entry for synchronous functions and in the coroutine frame for async functions. The LLVM cursor occupies fixed-size storage. Explicit `Map.keys()` continues to return an owned list.

The loop header advances `avocet_map_iter_next_v1` and branches on `found`. An entry's key and value are read from those outputs. Values use the same concrete layout as borrowed Map lookup. Owned destinations retain heap values through the existing release plan. Tuple patterns and projection-only whole-item bindings read the components directly. A whole item used as a first-class tuple uses the ordinary owned tuple representation.

The loop scope emits the cursor end on exhaustion, return, propagation and cooperative cancellation, while the snapshot owner is live. That use keeps the source alive for Perceus and prevents in-place mutation through the source binding. Nested loops end inside out. A nonrecoverable trap follows the existing trap contract. The currently supported source-level exits follow the [accepted RFC](../../rfcs/0018-common-iteration-design.md#mir-cleanup-and-exits).

This uses the existing allocation-free runtime cursor and shared MIR exit paths. A heap iterator would add an object per traversal. Rebuilding an owned key list would retain the extra O(n) storage and hashing work. The [Map storage design](../memory/generic-map-value-storage.md) specifies the string-key representation needed to read keys as ordinary strings.

### Range

`start..end`는 half-open이며 `start..end by step`은 step을 지정한다. Start/end/step은 같은 concrete integer type이고 default step은 +1이다. Bound가 정수가 아니면 type-check error이고, 이후 pass에는 정수 Range plan만 간다. Zero step은 static이면 type-check error, dynamic이면 iteration start trap이다. Positive step은 증가하며 `current < end`일 때 item, negative step은 signed type만 허용하고 `current > end`일 때 item이다. Wrong direction은 empty sequence다. 다음 candidate를 만들 필요가 없을 때는 advance하지 않는다. 표현 범위를 넘는 유효한 다음 candidate는 checked arithmetic trap이다.

### Enumerate and adapters

`enumerate()`는 지원 source의 eager adapter로 `[(i64, T)]`를 돌려주며 index 0에서 시작한다. Returned list items own their values. Index increment is checked; overflow before another source item traps. The list methods follow the [evaluation contract of RFC-0017](../../rfcs/0017-functional-iteration-and-early-termination.md#평가-계약). `map`, `filter`, `count` and `fold` lower to a `for` loop over the source; `find`, `any` and `all` lower to an index loop that ends at the first decisive item ([`core_methods.rs`](../../../crates/avocet-hir/src/lower/core_methods.rs)). An inline closure body is expanded into that loop, so it reads and updates the enclosing locals directly and can suspend at an `await`; the next item starts after the body ends ([await tests](../../../crates/avocet-cli/tests/async_inline_closure_await_e2e.rs)).

## Exit Cleanup

MIR builds one cleanup path for each dynamic exit class. Borrowed item lifetime ends before its source owner. Owned item temporaries and adapter environments drop once. Result transfer is excluded from cleanup after ownership moves to output. `return` and `?` clean lexical scopes LIFO. Cooperative async cancellation uses existing cancellation edges and runs task-scope `defer`. Nonrecoverable trap follows runtime trap semantics without promising cleanup.

A `return` in an inline closure ends only that call ([RFC-0017](../../rfcs/0017-functional-iteration-and-early-termination.md#클로저의-return)). It runs the `defer` bodies and drops the owned values of the closure's scopes, then continues in the adapter loop with the call's result. The source owner, the adapter result and the enclosing scopes stay alive. In `sort_by` it ends one comparison, never the merge pass, so the [element moves](sort-merge-element-moves.md) stay valid. `?` in an inline closure stays `E4015` by decision.

The expansion puts the closure body in a block. When the body contains a `return` of its own, the block is marked `ends_return` ([`HirBlock`](../../../crates/avocet-hir/src/hir.rs), [`MirBlock`](../../../crates/avocet-mir/src/mir.rs)): a `return` in it, but not one in a nested marked block, ends the block. Bodies without `return` get no mark and produce the same code as before. A pass that asks whether a `return` leaves the function has to stop at such a block; `MirBlock::leaves_function` does this for the inliner and the parallel kernels. The [CFG builder](../../../crates/avocet-mir/src/cfg_builder.rs) keeps a stack of the calls being lowered. A `return` stores its value in the temporary of the innermost call, emits the cleanup of the scopes inside that call and jumps to the block after it. No backend has code for this.

Every exit takes a `defer` off its scope before it lowers the body. A `defer` inside a `defer` body therefore runs when that body ends, and after a `return` in a `defer` body the remaining `defer`s still run. In the cleanup of a cancelled task, a `return` in a `defer` body does not resume the task. A block whose scope has a `defer` copies its value before the `defer` runs.

Fusion, reordering, SIMD and parallelization are allowed only when the required Effect Summary facts are known and prove preservation of return values, evaluation order, observable side effects, language-defined errors and memory safety. Unknown facts block the corresponding optimization. Internal allocation counts and unrecoverable exhaustion are governed by [RFC-0021](../../rfcs/0021-memory-exhaustion-optimization-policy.md); they are not required to match before and after optimization. Defined recoverable allocation errors and observable allocator effects remain protected.

## Backend and Scope

Cranelift and LLVM lower identical plan events. Release keeps existing per-function fallback: unsupported LLVM functions go to Cranelift with an explicit reason and backend counts. A target unsupported source is diagnosed rather than silently changing semantics. Map iteration on WASM was out of 0.1.4 and is implemented by WASM-1 ([WASM Map](../codegen/wasm.md#wasm-map)).

0.1.4 includes current List/String for-in and eager adapter lowering, native List/Map iteration, half-open range, eager enumerate and backend parity. It excludes custom source APIs, public lazy iterators, parallel iteration, async streams, `break`/`continue` and new early-termination operations such as `fold_while`.

## Verification and Performance

See [RFC-0018 Verification](../../rfcs/0018-common-iteration-design.md#verification). Existing fixtures: [`std_core_collections.avo`](../../../tests/ui/pass/std_core_collections.avo), [`strings_utf8_for.avo`](../../../tests/llvm_values/strings_utf8_for.avo), and [`string_chars.avo`](../../../tests/benchmarks/language_features/string_chars.avo).

Benchmark workloads separate list iteration, default Map traversal, any explicit sorted traversal, range iteration, enumerate and adapter combinations. Run 15 interleaved samples, report median/spread/checksum/allocation/backend selection. Baseline median slowdown target is <=5%; >10% regression fails pending an accepted remediation plan. Direct List/Range lowering has no per-item allocation. Default Map traversal has no ordering scratch allocation; explicit sorted traversal and eager adapter outputs are counted separately.

## Implementation Status

Complete. Map iteration uses a shared snapshot owner, pattern projections and exit cleanup. LLVM Release advances a [borrowed cursor](#native-llvm-map-cursor). Cranelift JIT and Debug AOT and WASM use a key list and keyed reads on the same snapshot. [Map traversal E2E](../../../crates/avocet-cli/tests/collections_map_borrowed_iteration_e2e.rs) checks the four execution paths and LLVM allocation scaling. The [hotfix record](../../hotfix/completed/2026-12-26-llvm-map-borrowed-iteration.md) has the commands, results and target limits.

The earlier [map iteration fixtures](../../../tests/llvm_values/map_iteration_kinds.avo) cover key types, nested loops, empty maps, snapshot mutation and early return. [List mutation](../../../tests/llvm_values/list_mutation.avo) and the [LLVM collections E2E](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs) cover `pop`, `insert`, `remove`, `clear`, empty and `0..=len` boundaries, the out-of-range `insert` trap, COW snapshots and removed string ownership.

LANG-5 has an initial implementation: direct half-open integer ranges lower to a cursor loop, and List, Range and native Map `enumerate()` eagerly build indexed pairs through HIR/CFG lowering. HIR/MIR share source summaries and composable graphs for expanded `map`, `filter`, `count`, and `fold` loop plans, as the [plan model](#plan-model) describes. [`iteration_adapter_tests.rs`](../../../crates/avocet-mir/tests/iteration_adapter_tests.rs) pins the effects of each kind of closure, graph composition, accepted identity-map elision, and Unknown rejection. [`iteration_identity_adapter.avo`](../../../tests/llvm_values/iteration_identity_adapter.avo) checks output and allocation behavior under JIT, Debug, and actual LLVM Release. This is not general eager-adapter fusion. [`range_iteration.avo`](../../../tests/llvm_values/range_iteration.avo) covers ascending/descending/wrong-direction/empty ranges, all eight integer widths including signed i64 and unsigned u64 boundary cases, List, `str.chars()`, Range and Map enumerate composition, single evaluation order, nested loops, return/`?` ownership and COW. The corresponding CLI E2E checks JIT with strict allocation audit, Cranelift Debug and actual LLVM Release; dynamic zero-step traps, checked enumerate index lowering, async cancellation cleanup and WASM execution of List/Range enumerate have regressions. An actual LLVM Release paired workload comparison is recorded in the [W6 baseline report](../../reports/benchmarks/0.1.4-w6-iteration-baseline.md). General adapter fusion is not implemented and needs its own RFC. [`language_iteration_contract_e2e.rs`](../../../crates/avocet-cli/tests/language_iteration_contract_e2e.rs) checks snapshots of lists, maps and nested values, escaping items, exits from nested loops, sources of other forms, `await`, cancellation, the type limits of every integer width and the order of a zero-step trap. [`language_list_evaluation_e2e.rs`](../../../crates/avocet-cli/tests/language_list_evaluation_e2e.rs) checks the evaluation contract and [`language_closure_return_e2e.rs`](../../../crates/avocet-cli/tests/language_closure_return_e2e.rs) checks `return` and `defer` in closures, on JIT, Debug, LLVM Release and WASM with strict allocation audit on the native targets. Map `enumerate()` runs on WASM too.

## Related Documents

[RFC-0018](../../rfcs/0018-common-iteration-design.md) · [ADR-0019](../../adr/0019-common-iteration-semantics.md) · [RFC-0017](../../rfcs/0017-functional-iteration-and-early-termination.md) · [ADR-0032](../../adr/0032-sequential-collection-operations.md) · [RFC-0021](../../rfcs/0021-memory-exhaustion-optimization-policy.md) · [MIR 최적화 파이프라인](optimization-pipeline.md) · [Perceus](../memory/perceus.md) · [Map 값 저장](../memory/generic-map-value-storage.md)

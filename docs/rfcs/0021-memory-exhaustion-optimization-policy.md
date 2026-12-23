# RFC-0021 — 메모리 자원 고갈에 대한 공통 최적화 정책

- **상태:** Draft
- **작성일:** 2026-12-21
- **관련 구성 요소:** HIR/MIR 최적화, Perceus, 런타임 할당기, Cranelift, MLIR/LLVM, WASM
- **관련 RFC:** [RFC-0018](0018-common-iteration-design.md)

## Summary

컴파일러 최적화는 충분한 메모리 자원이 있는 조건에서 프로그램의 반환값, 평가 순서, 관찰 가능한 부작용, 언어가 정의한 오류 및 메모리 안전성을 보존해야 한다. 최적화 전후의 내부 메모리 할당 횟수와 복구 불가능한 메모리 자원 고갈의 발생 여부·시점은 의미론적 동등성 기준에 포함하지 않는다. 따라서 의미 보존을 증명할 수 있으면 중간 자료구조와 그 전용 할당을 제거할 수 있다.

언어가 명시적으로 복구 가능하거나 관찰 가능한 오류로 정의한 할당 실패는 이 예외에 포함되지 않는다. 그러한 실패의 값, 평가 순서, 관찰 가능한 부작용과 오류 결과는 기존 의미론대로 보존한다.

## Motivation

반복 융합, source materialization 제거, snapshot 소유권 단순화 등은 중간 자료구조나 이를 유지하기 위한 참조 카운트 연산을 제거할 수 있다. 기존의 최적화 검토가 모든 allocation 및 OOM 시점을 완전히 관찰 가능한 동작으로 취급하면 유효한 최적화를 막는다. 반대로 모든 allocation failure를 무시하면 명세된 복구 가능 오류나 사용자에게 관찰되는 부작용을 바꿀 수 있다.

Iteration optimization needs a common boundary above individual loop rules. The same rule must apply to collection adapters, snapshots, backend lowering and future optimizations rather than inventing an allocation exception for each feature.

## Proposed Design

### Semantic preservation with sufficient resources

Under sufficient runtime resources, an optimization must preserve:

- the program's return value and other language-defined result values;
- the order of source evaluation and observable program effects;
- language-defined errors, including their documented recoverability and propagation;
- memory safety, ownership and lifetime guarantees.

This policy does not grant permission to reorder, remove or duplicate a defined effect, error or trap. A transformation whose proof requires a fact that is unknown or unproven must not rely on that fact.

### Internal allocations and unrecoverable exhaustion

The number and placement of compiler/runtime-internal allocations are not, by themselves, language-visible events. A program does not acquire an observable contract that an internal allocation occurs a particular number of times or at a particular point solely because the current implementation performs it.

Unrecoverable exhaustion means a resource failure for which the language and runtime define no recoverable program result, such as process termination by an operating system OOM killer. Whether this failure occurs, and when it occurs, may differ after an optimization changes internal resource use. The optimizer is not required to preserve allocation counts or the occurrence or timing of this failure.

This rule permits eliminating an intermediate collection, a sorting scratch buffer, a temporary snapshot retain, or another internal allocation when the semantic-preservation conditions above hold. It does not require an optimizer to perform such an elimination, nor does it specify a performance target.

### Recoverable and observable allocation failures

An allocation failure is not covered by the unrecoverable-exhaustion exception when the language or an API explicitly exposes it as a recoverable or otherwise observable error. Examples include a documented `Result`/error return, a defined trap with a specified source location, an allocator callback whose calls are observable, or an FFI contract that exposes allocation behavior.

For those cases, optimizations must preserve the defined result/error and the ordering of its observable effects. They may remove an allocation only if they can prove that doing so does not change the language-defined behavior. This RFC does not add a recoverable allocation API or assign new error semantics to existing allocation paths.

### Relationship to optimization proofs

Each optimization states which semantic facts it requires. Evidence may come from typed IR, control-flow and ownership analysis, effect summaries, or another sound analysis. If required facts are unknown, the optimization is rejected or a semantics-preserving lowering is used. Backend choice cannot weaken this rule: Cranelift, LLVM, MLIR and WASM implementations share the same boundary.

RFC-0018 applies this policy to iteration. In particular, source evaluation, item visitation, closure effects, language-defined errors, snapshot semantics and ownership remain protected. Unrecoverable OOM occurrence and internal allocation counts do not block fusion or removal of an intermediate allocation once the remaining semantic conditions are proved.

## Compatibility

This RFC defines an optimization boundary and does not change source syntax, public APIs, the meaning of `Result`, or existing documented allocation errors. Programs that depend on internal allocation counts or on the exact point of unrecoverable process exhaustion have no portable language guarantee for that behavior.

## Alternatives

- **Treat every allocation and OOM point as observable.** This is simple but blocks optimizations that remove internal temporary storage even when all defined program behavior is preserved.
- **Ignore every allocation failure.** This is too broad because it can erase a recoverable error or an observable allocator/FFI effect.
- **Define a policy separately for every optimization.** This duplicates rules and can make equivalent transformations differ across passes or backends.

## Unresolved Questions

- Which current allocation failures, if any, are explicitly recoverable or otherwise observable in the public language contract?
- Should a future public allocator API specify allocation calls and failure behavior as effects for optimization analysis?
- What diagnostics or test harnesses should be used for defined recoverable allocation failures when fault injection is available?

## Verification

After acceptance, verification should show:

- semantic parity for optimized and conservative lowering under ordinary resource availability, including return values, evaluation traces, side effects, language-defined errors and ownership cleanup;
- recoverable allocation failures remain observable with the documented result and effect ordering when exercised through fault injection or an explicit allocator API;
- internal allocation counts may change when an optimization removes temporary storage, with no claim that unrecoverable OOM occurrence or timing is identical;
- the same optimization eligibility and semantic result across supported backends, or a documented unsupported-target diagnostic.

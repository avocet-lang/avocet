---
title: 공통 IterationPlan과 MIR 소유권 cleanup
id: DESIGN-MIR-003
type: design
status: active
implementation: not-started
since: pending
last-reviewed: 2026-12-21
related: [RFC-0018, ADR-0019, RFC-0008, RFC-0017, DESIGN-MIR-001, DESIGN-MEM-002]
---

# 공통 IterationPlan과 MIR 소유권 cleanup

## Overview

[RFC-0018](../../rfcs/0018-common-iteration-design.md)과 [ADR-0019](../../adr/0019-common-iteration-semantics.md)에 따라 source 평가, item access, adapter composition과 exit cleanup을 공통 `IterationPlan` 및 MIR CFG로 표현한다. 이 설계는 구현 전 기준이다.

## Goals and Non-goals

- List, Map, Range 및 eager adapters에 같은 order/effect/ownership 의미를 적용한다.
- direct plan에 runtime iterator object와 per-item allocation을 요구하지 않는다.
- read-only item borrow와 escape 지점의 ownership 획득을 MIR에서 구별한다.
- LLVM/Cranelift backend selection은 기존 함수 단위 fallback 정책을 유지한다.
- user-defined iterator API, `break`/`continue`, 새 early-termination API, lazy/parallel iteration은 구현하지 않는다.

## Invariants

- Source expression은 한 번 평가되고 source owner는 마지막 cleanup edge까지 살아 있다.
- Active item은 source 안에서만 read-only borrowed 상태다. Escape는 명시적 owned-value 획득 또는 진단이다.
- Snapshot의 item membership와 order는 loop 실행 중 변경되지 않는다. Mutation은 별도 MVS/COW branch에 반영한다.
- Cursor는 `0 <= i <= len`을 만족하며 각 정상 step은 유한 sequence에서 정확히 한 칸 진행한다.
- 모든 exit에서 live owner, owned temporary와 closure environment는 정확히 한 번 정리된다.
- Backend lowering은 source order, event trace, allocation/trap 경계와 ownership result를 보존한다.

## Plan Model

HIR은 type checking 뒤 source를 평가한 한 owner, concrete item type, deterministic order, effect summary, adapter nodes 및 exit contract를 가진 plan을 만든다. Adapter node는 immutable compiler data로 compose한다. Runtime adapter result가 eager list이면 그 list allocation과 failure point는 source semantics의 일부다.

각 finite source는 ordered sequence `S`와 cursor `i`로 모델링한다. `0 <= i <= |S|`; 정상 item step은 `i`에서 `i+1`로 전진한다. `i == |S|`는 exhaustion이다. Map sequence는 typed key-order comparator로 생성한다. Map scratch list는 borrowed key refs만 담고 source owner가 이를 지키며, scratch refs는 plan exit 때 release한다.

## Ownership and Snapshot

- Source expression은 한 번 평가하고 owner를 plan 시작부터 모든 exit까지 유지한다.
- Current item은 기본적으로 source 안의 read-only borrow다. Body local use와 synchronous non-escaping callback은 borrow를 유지할 수 있다.
- Return, heap storage, owned adapter output, escaping capture 및 await를 넘는 값은 typed ownership 획득이 필요하다. 획득할 수 없는 borrow escape는 compiler 진단이다.
- 원본 List/Map binding의 변경은 retained snapshot에 영향을 주지 않는다. MVS가 공유 경로를 copy하고 수정 branch를 변경한다.
- Adapter output이 owned value를 만들면 결과 collection이 이를 소유하고, 버려진/미선택 임시 값은 해당 edge에서 drop한다.

## Source Contracts

### List and String

List는 index 증가 order다. List `push`/mutation이 source와 alias를 변경하면 COW가 원래 plan의 sequence를 보존한다. `str.chars()`는 기존 eager `[str]` API로, Unicode scalar 하나를 담은 각 `str`을 source order로 반환한다. Grapheme iteration은 지원하지 않는다.

### Map

Map은 key ascending order다: signed `i64`, `false < true`, `str` UTF-8 bytes lexicographic. Iterator는 key와 value를 borrow한다. Snapshot 중 update/delete는 source binding과 alias에 따라 COW branch에 반영되고 plan의 원본 membership/order는 유지된다. Deterministic order를 위해 borrowed key ref buffer와 sort를 사용하며 complexity는 O(n log n), scratch memory O(n)이다.

### Range

`start..end`는 half-open이며 `start..end by step`은 step을 지정한다. Start/end/step은 같은 concrete integer type이고 default step은 +1이다. Zero step은 static이면 type-check error, dynamic이면 iteration start trap이다. Positive step은 증가하며 `current < end`일 때 item, negative step은 signed type만 허용하고 `current > end`일 때 item이다. Wrong direction은 empty sequence다. 다음 candidate를 만들 필요가 없을 때는 advance하지 않는다. 표현 범위를 넘는 유효한 다음 candidate는 checked arithmetic trap이다.

### Enumerate and adapters

`enumerate()`는 지원 source의 eager adapter로 `[(i64, T)]`를 돌려주며 index 0에서 시작한다. Returned list items own their values. Index increment is checked; overflow before another source item traps. `map`/`filter` are eager and stable; `fold` visits every item in order; `any`/`all`/`find` stop at the first decisive result. Existing callback restrictions remain.

## Exit Cleanup

MIR builds one cleanup path for each dynamic exit class. Borrowed item lifetime ends before its source owner. Owned item temporaries and adapter environments drop once. Result transfer is excluded from cleanup after ownership moves to output. `return` and `?` clean lexical scopes LIFO. Cooperative async cancellation uses existing cancellation edges and runs task-scope `defer`. Nonrecoverable trap follows runtime trap semantics without promising cleanup.

Fusion is disabled unless effect/trace analysis proves preservation of order, call counts, callback effects, checked arithmetic, error/trap sequence, early exit and eager allocation/failure events. This prevents eliminating or moving an observable OOM trap.

## Backend and Scope

Cranelift and LLVM lower identical plan events. Release keeps existing per-function fallback: unsupported LLVM functions go to Cranelift with an explicit reason and backend counts. A target unsupported source is diagnosed rather than silently changing semantics. Map iteration on WASM remains out of 0.1.4 and is owned by WASM-1.

0.1.4 includes current List/String for-in and eager adapter lowering, native List/Map iteration, half-open range, eager enumerate and backend parity. It excludes custom source APIs, public lazy iterators, parallel iteration, async streams, `break`/`continue` and RFC-0017 additions.

## Verification and Performance

See [RFC-0018 Verification](../../rfcs/0018-common-iteration-design.md#verification). Existing fixtures: [`std_core_collections.avo`](../../../tests/ui/pass/std_core_collections.avo), [`strings_utf8_for.avo`](../../../tests/llvm_values/strings_utf8_for.avo), and [`string_chars.avo`](../../../tests/benchmarks/language_features/string_chars.avo).

Benchmark workloads separate list iteration, map iteration, range iteration, enumerate and adapter combinations. Run 15 interleaved samples, report median/spread/checksum/allocation/backend selection. Baseline median slowdown target is <=5%; >10% regression fails pending an accepted remediation plan. Direct List/Range lowering has no per-item allocation. Map key scratch and eager adapter outputs are counted separately.

## Implementation Status

Contract accepted; implementation has not started. LANG-1 Map iteration and LANG-5 Range/`enumerate` are scheduled for 0.1.4. Completion requires actual Cranelift/LLVM backend evidence and the tests listed in RFC-0018.

## Related Documents

[RFC-0018](../../rfcs/0018-common-iteration-design.md) · [ADR-0019](../../adr/0019-common-iteration-semantics.md) · [MIR 최적화 파이프라인](optimization-pipeline.md) · [Perceus](../memory/perceus.md) · [Map 값 저장](../memory/generic-map-value-storage.md)

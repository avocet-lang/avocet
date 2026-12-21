# RFC-0018 — 반복 연산의 공통 설계

- **상태:** Accepted
- **작성일:** 2026-12-21
- **관련 구성 요소:** HIR/MIR, 컬렉션, 클로저, Perceus, Cranelift, MLIR/LLVM, WASM
- **관련 작업:** LANG-1, LANG-5, [RFC-0008](0008-generic-map-value-storage.md), [RFC-0017](0017-functional-iteration-and-early-termination.md)
- **결정:** [ADR-0019](../adr/0019-common-iteration-semantics.md)
- **현행 내부 설계:** [IterationPlan](../design/mir/iteration-plan.md)

## Summary

모든 반복 source와 adapter를 backend-independent `IterationPlan`으로 표현하고 같은 단일 평가, 순서, read-only borrow, early-exit 및 cleanup 의미를 적용한다. 직접 반복은 source를 보유하는 정적 MIR CFG로 낮추며 iterator object allocation을 요구하지 않는다. List·Map 수정은 MVS snapshot을 보존하고 COW로 분리한다.

이 RFC는 반복 semantics와 내부 계획을 승인한다. 새로운 범위 문법과 `enumerate`는 아래 계약대로 LANG-5 구현 범위에 둔다. `break`·`continue`, 신규 함수형 조기 종료 API, 사용자 정의 iterator protocol, lazy iterator object, 병렬 반복은 승인하거나 0.1.4에 포함하지 않는다.

## Motivation

현재 리스트 `for-in`과 list adapters가 반복을 별도 lowering 경로로 표현한다. Map 반복은 native code generation에서 지원되지 않으며, range와 `enumerate`의 source-level 계약도 없다. 각 feature를 별도로 구현하면 source evaluation, item ownership, order, error propagation, cancellation 및 cleanup이 backend마다 달라질 수 있다. 하나의 typed plan으로 구체화하면 semantics를 backend와 adapter 사이에서 공유할 수 있다.

## Proposed Design

### IterationPlan

HIR은 type checking 뒤 반복식의 concrete type에서 plan을 만든다. conceptually plan은 다음을 갖는다.

```text
IterationPlan {
    source: SourcePlan,
    item_type: T,
    order: Order,
    access: ReadOnlyBorrow<T>,
    effects: EffectSummary,
    adapters: [AdapterPlan],
    exit: ExitContract,
}
```

`source`는 expression을 한 번만 평가해 얻은 owner/borrow 및 cursor state를 표현한다. adapter composition은 compiler IR의 정적 data로 연결되며 계획 자체를 runtime heap object로 만들지 않는다. plan은 item type, allocation, callback effects, trap/error points와 order를 보존한다. 이는 앞으로 user-defined source와 parallel plan에 확장할 내부 seam이지 public trait, user-defined iterator API, task scheduler 또는 parallel feature 승인이 아니다.

IterationPlan의 실행 의미는 finite ordered sequence `S = [s0, ..., sn-1]`에 대한 index `i`와 adapter state의 step relation으로 정의한다. List, Map, String scalar sequence 및 finite Range는 유한 source다. 각 정상 step은 정확히 한 source item에 전진한다. plan별 invariant는 source 범위 안의 cursor, 활성 borrowed item의 source lifetime 내 생존, 정해진 order 및 single cleanup을 보장한다. 종료성 증명 기반으로는 `n - i`를 loop variant로, Range는 endpoint 방향과 step에서 계산한 남은 거리/경계를 사용한다. 무한 source는 이 RFC 범위가 아니다.

### Evaluation, order and source lifetime

- Source expression과 iterator receiver는 반복 진입 전 정확히 한 번 평가한다. 새 iterator object는 만들지 않는다.
- Owner source는 반복 전체 동안 유지하고 loop 종료 cleanup에서 한 번 release/drop한다. Source를 빌린 consumer는 자기 lifetime 동안 source owner를 붙잡는다.
- List 원소 순서는 index `0..len`이다. String source는 `str.chars()`가 반환하는 eager `[str]`이며 각 원소는 정확히 하나의 Unicode scalar value를 담는 `str`이다. Grapheme cluster 단위가 아니다. `for c in text.chars()`는 collection order를 따른다.
- Map source는 snapshot Map의 key 오름차순이다: signed `i64` 수치 오름차순, `false` 이전 `true`, `str` UTF-8 byte lexicographic 오름차순. Hash iteration order를 노출하지 않는다. 구현은 borrowed key reference를 수집·정렬하는 scratch buffer를 사용할 수 있다. 이 scratch storage는 source lifetime을 넘지 않으며 언어 값으로 탈출하지 않는다.
- Direct List iteration은 per-item allocation이 없다. Map의 deterministic key order는 최대 O(n) scratch pointer/key-reference buffer와 O(n log n) 정렬 비용을 허용한다. 이 비용은 Map iteration의 공개 성능 특성으로 benchmark한다.

### Snapshot and item ownership

Iteration source의 시작 시점에 owner/snapshot을 잡는다. 반복 본문이 같은 binding이나 alias를 변경하면 기존 source snapshot을 읽고 변경 경로는 MVS가 필요할 때 COW한다. 따라서 iteration 중 mutation으로 source의 원소/키 membership/order가 바뀌지 않는다. 중첩 mutable alias도 기존 MVS 규칙을 따른다. 원소는 내부적으로 read-only borrow이며 반복 변수의 일반 사용은 ownership clone을 강제하지 않는다.

Borrowed item이 loop body나 adapter callback 범위를 넘어 살아야 하면 escape point에서 typed ownership을 획득한다. Return/output, heap/container 저장, escaping closure capture 또는 await를 건너는 저장은 source lifetime 내 borrow를 내보낼 수 없으며, 가능한 concrete type이면 `clone_into`/기존 Perceus retain으로 owned value를 만들고 불가능하면 기존 borrow/escape 진단을 낸다. Owned adapter output은 결과 collection이 소유하고, 임시 owned item은 다음 step/exit에서 drop한다. Loan은 반환, 저장 또는 escaping capture에 의해 암묵적으로 연장되지 않는다.

Map key/value는 iteration source snapshot에서 빌려 읽는다. key/value의 독립 사본이 필요할 때에만 소유권을 획득한다. Map value가 heap object이면 snapshot과 Perceus가 이를 살아 있게 유지한다. key ordering과 lookup은 source Map을 바꾸지 않는다.

### Range

LANG-5는 `start..end`와 `start..end by step`의 half-open range를 도입한다. `..=`은 지원하지 않는다. 시작/끝은 같은 concrete 정수 타입이어야 하며 `step`도 해당 타입이다. 기본 step은 `+1`; step은 0이 될 수 없고, literal zero는 compile-time error, dynamic zero는 range iteration 시작 시 checked trap이다.

Positive step은 `start < end`일 때만 값을 내고 `start, start + step, ... < end` 순서다. Negative step은 signed type에서만 가능하고 `start > end`일 때 `start, start + step, ... > end` 순서다. 반대 방향 또는 같은 endpoint면 빈 range다. Unsigned range는 positive step만 갖는다. 각 step 계산은 checked integer arithmetic을 사용한다. 다음 수가 endpoint를 넘는지 현재 값과 endpoint를 먼저 비교해 판단하므로, 정상 종료를 위해 불필요한 endpoint 밖 addition을 수행하지 않는다. 유효한 다음 원소 계산이 표현 타입을 넘으면 기존 checked arithmetic overflow trap을 낸다. Range는 값을 list로 만들지 않고 cursor/current/step으로 수행한다.

### `enumerate` and eager adapters

`enumerate()`는 List, `str.chars()` 결과, Map iteration source, Range에 적용 가능하며 `(index: i64, item: T)` 쌍의 eager list를 반환한다. Index는 0부터 시작한다. 쌍의 `item`은 결과 list가 소유한다. `i64::MAX` 원소를 index한 뒤 추가 원소가 남아 있으면 다음 index 생성에서 checked overflow trap이 난다. Returned list는 기존 `[T]` adapters와 합성할 수 있다. Plan이 직접 `for` source에 쓰이면 정적 cursor plan으로 lower할 수 있지만 eager `enumerate()`의 독립 반환값 semantics는 바꾸지 않는다.

기존 `map`, `filter`는 eager이며 입력 순서를 보존한다. `map`은 입력마다 closure를 한 번 호출하고 결과 list를 만들며, `filter`도 각 입력에 한 번 호출하고 선택 원소를 보존한다. `fold`는 source 순서대로 모든 원소를 처리한다. `any`, `all`, `find`는 결과가 결정되는 첫 item 뒤에는 closure를 호출하지 않는다. Callback은 순차적으로 한 번씩 실행된다. 기존 closure body의 `return`/`?` 제한을 그대로 유지한다. Call-site의 `?`/`return`은 일반 MIR exit로 cleanup한 뒤 전파한다.

Loop fusion은 기본적으로 금지한다. 허용하려면 item/closure 순서와 개수, side effect, checked arithmetic, error/trap 지점, early exit, observable allocation 및 그 allocation failure를 포함한 관찰 가능한 event trace가 그대로 같음을 compiler가 증명해야 한다. Eager adapter의 중간 결과 allocation이나 OOM trap 시점을 없애거나 옮기는 fusion은 금지한다. 승인된 최적화 증거와 회귀 검증 없이 allocation 제거를 가정하지 않는다.

### MIR cleanup and exits

MIR은 source owner, adapter intermediate/result, active owned item과 closure environment의 단일 소유자를 추적한다. Borrowed item은 source/owner보다 오래 살 수 없다. 모든 탈출은 다음 cleanup을 정확히 한 번 수행한다.

| Exit | Required cleanup |
| --- | --- |
| 정상 exhaustion | active temporary drop, adapter/source owner release, 결과 소유권 반환 |
| adapter short-circuit (`any`/`all`/`find`) | active temporary 정리, 미방문 원소 미평가, source/intermediate release |
| `return` 또는 `?` propagation | loop와 바깥 scope의 live owned temporaries를 lexical LIFO 순서로 정리하고 결과/error 전달 |
| async task cancellation | suspension/poll cancellation edge에서 source, adapter, item과 scope `defer`를 정리한 뒤 cancellation 전달 |
| nonrecoverable trap | 기존 runtime trap/process termination contract 적용; trap 뒤 cleanup을 보장한다고 주장하지 않음 |

`for`의 `break`/`continue` 및 신규 `fold_while`는 이 RFC로 추가하지 않는다. 추가되면 각 제어 edge에 같은 cleanup state machine을 적용해야 하며 RFC-0017/별도 승인 범위를 따른다. 동기 iteration에는 cancellation poll을 새로 삽입하지 않는다. Async body는 기존 cooperative cancellation point에서만 취소된다.

### Backend selection and 0.1.4 boundary

IterationPlan 의미는 Cranelift JIT/Debug/AOT, MLIR/LLVM Release와 WASM 간에 같다. Existing LLVM–Cranelift function-level fallback은 유지한다: LLVM lowering 가능한 함수는 LLVM, 나머지는 Cranelift로 가고 빌드는 함수 이름/사유와 실제 backend counts를 보고한다. Unsupported source/type은 fallback이 지원성 오류를 숨기지 않도록 기존 target diagnostics로 거부한다. Tests는 실제 선택 backend 증거를 포함한다.

0.1.4 범위는 기존 List/String `for-in`과 eager adapters의 공통 lowering, native List/Map iteration, half-open Range, eager `enumerate` 및 Cranelift/LLVM parity 검증이다. Map iteration의 WASM 지원은 WASM-1으로 미룬다. User-defined iterator API, lazy public adapters, `break`/`continue`, RFC-0017의 추가 early-termination API, 병렬 iteration, async stream은 제외한다. `@cfg` 및 기타 Attribute는 RFC-0020 범위다.

## Compatibility

Existing eager list adapter behavior, order, closure invocation count, Result/trap semantics and backend fallback remain unchanged. Map iteration, Range and `enumerate` are new source contracts only after the 0.1.4 implementation and public specification updates. String iteration is explicitly through existing `str.chars()` and yields one-scalar strings, not a new `for str` protocol. The common plan is internal; adding it does not require a public trait or iterator object.

## Alternatives

- **Backend별 반복 구현 유지:** 작은 단위로 만들 수 있지만 소유권, cancellation 및 callback 순서의 drift를 허용하므로 제외한다.
- **Heap iterator object/lazy public API:** composition을 표현하기 쉽지만 direct loop에도 object/lifetime/dispatch 비용을 넣고 별도 public contract가 필요하다.
- **모든 source materialize:** 단일 list loop를 쓸 수 있지만 range/Map/List iteration에 불필요한 value allocation을 추가하며 eager OOM 동작을 바꾼다.
- **Map hash traversal 순서 노출:** scratch sort는 피하지만 결과가 hash seed/backend에 따라 달라진다. 안정된 key order를 채택한다.

## Unresolved Questions

핵심 반복 의미와 0.1.4 범위는 이 RFC에서 확정했다. 구현 단계의 결정 항목은 다음과 같다.

- Map key scratch buffer의 실제 representation과 overflow-safe capacity 계산
- target별 Map unsupported 진단의 정확한 source location
- Map 정렬·`enumerate`·adapter 조합의 기준선과 0.1.4 quantitative gate 충족 여부
- 이미 eager인 `str.chars()`를 direct scalar source로 최적화할 수 있는지, 그리고 allocation failure trace 보존 증명
- 내부 plan effect summary가 후속 custom/parallel iterator 확장에 필요한 purity/order facts를 충분히 표현하는지

이 항목들은 승인 semantics를 변경할 수 없다. 변경이 필요하면 후속 RFC/ADR로 다룬다.

## Verification

승인 후 완료 검증은 다음을 포함한다.

- 빈/한/여러 원소, 정확한 source 1회 평가, 순서, closure 호출 수, nested iteration 및 source alias mutation 중 snapshot 보존
- Borrowed item의 local use, owned return/store/escaping capture, `await` 경계 검사, 정확히 한 번 retain/clone/drop 및 strict allocation audit
- Range의 half-open/빈/양·음 step/zero/wrong-direction, 각 integer width와 overflow 전후 경계
- Map key ordering의 세 key kinds, 같은 key order가 backend/seed와 무관함, source Map COW 중 iteration snapshot 보존
- `enumerate`의 start/index boundary, item ownership, eager result, adapters와 composition order
- `map`/`filter`/`fold` call trace, `any`/`all`/`find` short-circuit, `?`/return cleanup, async cancellation cleanup, trap contract
- Existing LLVM–Cranelift fallback selection report와 실제 `llvm-fns`/Cranelift function evidence, WASM unsupported Map diagnostic
- 측정: workload별 15회 interleaved runs, median과 spread, output checksum, allocations, 실제 backend 기록. Existing list loop/fold 및 range의 candidate median regression은 baseline 대비 5% 이내가 목표이며, 10% 초과 회귀는 사유·개선 계획과 함께 검토될 때까지 gate 실패로 처리한다. Direct List/Range plan에는 per-item heap allocation이 없어야 한다. Map sort scratch와 eager adapter output allocation은 별도 측정한다.

기존 시작 fixture는 [`std_core_collections.avo`](../../tests/ui/pass/std_core_collections.avo), [`strings_utf8_for.avo`](../../tests/llvm_values/strings_utf8_for.avo), [`string_chars.avo`](../../tests/benchmarks/language_features/string_chars.avo)다. 새 Map/Range/ownership fixtures와 backend-selection e2e는 구현과 함께 추가한다.

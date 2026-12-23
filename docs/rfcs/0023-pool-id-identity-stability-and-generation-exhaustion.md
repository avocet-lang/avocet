# RFC-0023 — Pool/Id Identity Stability and Generation Exhaustion Policy

- **상태:** Accepted
- **작성일:** 2026-12-22
- **관련 구성 요소:** `std.arena.Pool<T>`, `Id<T>`, `avocet-rt` arena, Value Layout, Cranelift, MLIR/LLVM, WASM
- **관련 RFC:** [RFC-0001](0001-memory-mvs-perceus.md), [RFC-0019](0019-structural-value-comparison.md)
- **현행 문서:** [ADR-0004](../adr/0004-pool-identity.md), [Pool과 핸들 설계](../design/memory/pool-and-handle.md)

## Summary

`Id<T>`의 기존 128-bit ABI와 `u32` generation 표현을 유지하면서, generation이 소진된 slot을 영구 폐기하여 과거 Pool/Slot/Generation identity가 다시 만들어지지 않게 한다. 폐기 slot은 free list에서 제외하며 새 객체는 다른 사용 가능한 slot에 넣는다. 더 이상 새 slot이나 재사용 가능한 slot이 없으면 `Pool.insert`는 명시적인 runtime trap으로 실패한다.

이 RFC는 [RFC-0019](0019-structural-value-comparison.md)의 `IdentityEq`가 전제하는 identity 안정성을 해결한다. `Id` equality는 pool identity word와 packed slot word의 두 64-bit word로 된 논리적 handle identity 비교이고, stale인지 또는 Pool에서 접근 가능한지는 별도의 validity 검사다.

## Motivation

현행 `Id<T>`는 private `u64` Pool identity와 `(generation: u32, index: u32)`로 된 128-bit 값이다. Pool identity는 process 안에서 재사용하지 않지만, runtime의 generation 증가는 `u32::MAX` 뒤에 `1`로 순환한다. 따라서 같은 Pool의 같은 slot이 충분히 재사용되면 과거 `Id`와 같은 세대를 다시 발급할 수 있다. 이는 stale handle이 새 객체를 가리킬 수 있게 하며, RFC-0019의 identity 재사용 금지 요구와 충돌한다.

generation 폭 또는 Id ABI를 넓히면 모든 backend의 값 표현과 호출 ABI가 바뀐다. slot 폐기는 현재 128-bit carrier와 공개 `Id<T>` 형태를 그대로 유지하면서 ABA 재사용을 제거하는 가장 작은 해결책이다.

## Proposed Design

### Identity와 validity

`Id<T>` identity는 pool identity word와 `(generation << 32) | slot_index` packed word다. equality와 hash는 두 word를 모두 비교·해시하며, stale handle도 같은 두 word를 가진 복사본과는 같다. `get`, `remove`, `contains`, `set`은 별도로 Pool identity, slot 범위, generation 및 live value를 검사한다. equality가 true라고 해서 어느 Pool에서도 현재 접근 가능하다는 뜻은 아니다.

Pool의 물리적 재배치, 용량 증가와 컨테이너 내부 주소 변경은 identity를 바꾸지 않는다. Pool identity 생성기는 process 안에서 값을 재사용하지 않으며, `u64` 공간을 소진하면 Pool 생성은 runtime trap으로 실패한다.

Pool의 값 복사와 COW 분기는 [ADR-0004](../adr/0004-pool-identity.md)의 기존 결정대로 Pool identity를 공유한다. 복사 전 Id는 양쪽에서 계속 해석된다. 독립적으로 변경한 복사본은 같은 `(slot, generation)` Id를 발급할 수 있고 런타임은 분기 간 충돌을 검출하지 않으며, 복사 후 발급한 Id를 다른 복사본과 섞지 않는 것은 프로그래머의 책임이다. 이 RFC는 모든 COW 분기에 걸친 전역 객체 identity 유일성을 도입하지 않는다. 여기서 금지하는 재사용은 **단일 Pool 상태 변경 경로**에서 제거된 slot을 다시 생존시키며 과거 handle과 같은 triple을 만드는 경우다.

### Generation exhaustion과 slot 폐기

slot은 논리적으로 `Live(g)`, `Free(g)`, `Retired` 중 하나다. 새 slot은 `Live(1)`로 시작한다. `Live(g)`에서 `g < u32::MAX`이면 `remove` 또는 `clear` 뒤 `Free(g + 1)`이 되고, `Free(g)`를 재사용하면 `Live(g)`가 된다. `Live(u32::MAX)`를 제거하면 generation을 순환시키지 않고 `Retired`로 전환한다. `clear`는 이미 `Free` 또는 `Retired`인 slot의 상태를 바꾸지 않는다.

- `Live` slot은 nonzero generation과 live value를, `Free` slot은 nonzero generation과 빈 value를 가진다. 모든 free slot은 free list에 정확히 한 번 있고, live/retired slot은 free list에 없다.
- `Retired`는 기존 `u32` generation field의 `0` internal sentinel과 빈 value로 표현한다. 이 표현은 slot 크기와 정렬을 바꾸지 않는다. Retired slot은 영구적으로 재사용하지 않는다.
- live Id에 generation `0`을 발급하거나 nonzero live/free generation을 0으로 바꾸는 것은 금지한다. 내부 Retired 상태에만 generation 0을 쓸 수 있다. `u32::MAX`에서 1로 순환해 과거 identity를 재발급하는 것도 금지한다.
- `insert`는 retired slot을 재사용하지 않고, 기존 free list의 재사용 가능한 slot을 먼저 쓴 뒤 새 index slot을 할당한다.
- clone/COW, drop, iteration, layout, 저장소 재배치·축소 및 backend 전달은 generation 이력과 retired 상태를 보존하고 retired slot을 live slot으로 해석하지 않는다.
- stale `Id`는 equality에서 보존된 값을 비교할 수 있지만, retired slot에 대한 접근은 기존 invalid-handle 결과(`get`/`remove`는 `none`, `contains`/`set`은 `false`)를 반환한다.

따라서 Pool identity와 slot generation의 재사용으로 과거 identity가 충돌하지 않는 보장은 단일 Pool 상태 변경 경로에 한정한다. ADR-0004가 보존하는 COW 분기 간 post-copy Id 충돌은 이 RFC의 범위 밖이다.

### 저장소 관리

물리적 저장소 재배치 또는 capacity 축소는 논리적 slot index 공간을 줄이는 것과 다르다. Pool identity를 유지하는 동안 기존 slot의 generation 이력이나 retired 상태를 버려 과거 Id를 재발급해서는 안 된다. 0.1.4에서는 별도 generation-history 저장소를 만들지 않고 기존 slot metadata의 nonzero generation 또는 retired sentinel을 보존한다.

### Slot 및 Pool identity 고갈 실패

`Pool.insert`의 반환형 `Id<T>`는 바꾸지 않는다. reusable free slot이 없고 새 `u32` slot index를 만들 수 없으면 `insert`는 `pool_slot_identity_exhausted` runtime trap으로 실패한다. 구현은 slot index, slot count 및 next-index 계산에서 정수 overflow가 없도록 검사하고, 예약 index가 있다면 그 index와 실제 표현 가능한 마지막 index를 명시적으로 확인한다. 이 실패는 retired slot이 많아도 새 index 공간이 남아 있으면 발생하지 않는다.

Pool identity 생성기는 이미 새 nonzero `u64` identity를 더 만들 수 없으면 Pool 생성을 중단하는 계약을 가진다. 동시 Pool 생성에서도 atomic allocation과 overflow 전 검사로 중복 발급과 wraparound를 막고, identity 재사용으로 계속 실행해서는 안 된다. identity 고갈은 메모리 부족 또는 target 주소 공간 한계와 별도의 실패 원인이다.

두 identity 고갈 실패는 `E3026` runtime trap으로 보고한다. `kind` field는 각각 `pool_slot_identity_exhausted`와 `pool_identity_exhausted`이고, `operation` field는 실패한 `Pool.insert`, `Pool.new` 또는 `Pool.with_capacity`다. diagnostic은 해당 call expression의 source span을 가리킨다. 호출 인자 평가는 기존 언어 순서와 한 번 평가 계약을 따른다. Pool 내부에서는 고갈을 먼저 확인하고 삽입을 수행하므로, 고갈 trap은 기존 slot 상태, generation, free list 또는 live value를 바꾸지 않는다. 실패 경로의 입력 value 정리와 소유권은 기존 MVS/Perceus 및 runtime trap 계약을 따른다.

## Compatibility

`Id<T>`의 크기, word layout, equality/hash 입력, source API 및 호출 ABI는 유지한다. 보통의 slot 재사용은 generation이 소진되기 전까지 기존과 같다. 다만 약 2^32번 재사용한 slot은 더 이상 쓰이지 않으며, 모든 slot index가 소진되면 기존에 정의되지 않았던 identity 충돌 대신 명시적 trap이 발생한다.

이는 공개 generation 순환 규칙을 바꾸며 [ADR-0004](../adr/0004-pool-identity.md), Pool 설계, 영문·국문 명세와 target 지원표에 반영했다. 각 backend는 retired 상태와 `E3026` trap을 같은 의미로 구현하거나 정확한 unsupported-target diagnostic을 내야 한다.

## Alternatives

- **Generation을 순환한다:** 추가 상태가 없지만 stale `Id`가 새 객체와 충돌한다.
- **generation 또는 Id를 넓힌다:** 재사용 횟수는 늘지만 기존 128-bit ABI·값 표현·backend ABI를 바꾼다.
- **소진 때 Pool identity를 바꾼다:** Pool에 든 모든 기존 live `Id`와 COW 공유 계약을 깨뜨린다.
- **slot을 영구 폐기한다:** 약간의 slot capacity를 잃지만 ABI를 유지하고 identity 충돌을 막는다.

## Verification

- 128-bit `Id<T>` 크기·정렬·두 word ABI, Pool identity의 비재사용 및 `u64` 경계 실패를 모든 native backend와 WASM carrier에서 검사한다.
- generation `1`, 중간값, `u32::MAX - 1`, `u32::MAX` 경계에서 insert/remove/clear/reinsert를 검사한다. Live/Free/Retired의 generation·value·free-list 불변식, free-list의 정확히 한 번 포함, clear의 free/retired 보존을 확인한다. `u32::MAX` slot은 retired되고 새 객체는 다른 slot을 받는지 확인한다.
- 재사용 slot의 stale `Id`와 retired slot의 stale `Id` 각각에 대해 두 word equality와 `get`/`remove`/`contains`/`set`의 validity 결과를 분리해 검사한다. 같은/다른 Pool·Slot·Generation, Pool 재배치, COW identity 공유와 독립 변경의 기존 분기 간 충돌 제한도 회귀로 고정한다.
- 저장소 재배치·capacity 축소·clone/COW 뒤에도 slot metadata와 retired 상태가 보존되고 과거 Id가 재발급되지 않는지 검사한다. 별도 generation-history 저장소를 만들지 않는 0.1.4 표현을 회귀로 고정한다.
- 모든 slot index가 exhausted된 fixture 또는 test-only fault injection으로 `pool_slot_identity_exhausted`를, 동시 allocator 경계 주입으로 `pool_identity_exhausted`를 검증한다. E3026 고갈 실패가 Pool 상태·free list·live value·입력 ownership을 바꾸지 않는지도 검사한다. 실제 2^32 반복이나 2^64 Pool 생성을 요구하지 않는다.
- JIT, Debug/AOT, 실제 LLVM Release와 지원 WASM의 값·trap·진단을 비교한다. Cranelift fallback은 LLVM 구현 또는 성능 완료 근거가 아니다.
- strict allocation audit, ASAN/LSAN 및 Pool 삽입·삭제·COW workload의 성능 기준선을 실행한다. retired slot bookkeeping이 double drop, leak 또는 기존 일반 재사용 성능의 합의된 회귀 게이트 위반을 만들지 않는지 확인한다.

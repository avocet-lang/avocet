---
title: 풀과 핸들
id: DESIGN-MEM-007
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-25
related: [ADR-0004, RFC-0023, DESIGN-MEM-006, DESIGN-MEM-004, ARCH-MEM-001]
---

# 풀과 핸들

## Overview

`std.arena.Pool<T>`는 값을 연속된 슬롯에 저장하고 `Id<T>`로 가리킨다. 포인터 순환을 허용하지 않는 Avocet에서 그래프, 이중 연결 리스트, DOM 트리를 표현하는 방법이다. 풀 식별자를 ID에 넣은 이유와 대안은 [ADR-0004](../../adr/0004-pool-identity.md)에 있다.

## Data Structures

ID는 두 개의 64비트 워드다.

| 워드 | 내용 |
| --- | --- |
| 슬롯 워드 | `(세대 << 32) \| 인덱스`. 각각 `u32`다. |
| 풀 식별자 | 0이 아닌 `u64` |

풀은 식별자, 슬롯 배열, 빈 슬롯 목록을 가진다. 슬롯은 `Live(g)`, `Free(g)`, `Retired` 상태다. live/free generation은 1부터 `u32::MAX`까지이며, `Retired`는 기존 `u32` generation field의 내부 값 0과 빈 value로 표현한다. generation 0은 내부 retired sentinel에만 쓰며 live Id에 발급하지 않는다.

## Invariants

- 풀을 새로 만들면 프로세스에서 사용한 적 없는 식별자를 받는다. 식별자는 1부터 증가하고 재사용하지 않는다. 다 쓰면 재사용하지 않고 트랩한다.
- 풀의 복사와 [Copy-on-Write](copy-on-write.md) 분기, `clear`, 슬롯 재사용은 식별자를 바꾸지 않는다.
- `Live(g < u32::MAX)`를 제거하면 `Free(g + 1)`이 되어 이전 ID가 무효가 된다. `Free(g)` 재사용은 `Live(g)`가 된다.
- `Live(u32::MAX)`를 제거하면 generation을 순환하지 않고 `Retired`가 된다. retired slot은 free list에 없고 영구적으로 재사용하지 않는다. `clear`는 기존 free/retired 상태를 바꾸지 않는다.
- Live는 nonzero generation과 value를, Free는 nonzero generation과 빈 value를 가진다. 모든 Free slot은 free list에 정확히 한 번 있고 Live/Retired slot은 없다.
- ID의 비교와 해시는 두 워드를 모두 사용한다.
- 사용자 코드는 ID를 직접 만들 수 없다. `id.index`와 `id.generation`은 읽기 전용이고 풀 식별자는 공개하지 않는다.
- ID는 참조 카운팅 대상이 아니고 힙을 할당하지 않는다.
- 새 reusable/free slot과 새 `u32` index slot이 모두 없으면 `insert`는 `E3026` (`pool_slot_identity_exhausted`)으로 trap한다. Pool identity 공간이 소진되면 생성은 같은 코드의 `pool_identity_exhausted`로 trap한다. 실패는 Pool 상태와 소유권을 바꾸지 않는다.
- 저장소 재배치·capacity 축소는 논리적 slot index/generation 이력이나 retired 상태를 버릴 수 없다. 0.1.4는 별도 generation-history 저장소 없이 기존 slot metadata를 보존한다.

## Interfaces and Contracts

식별자, 세대, 범위 중 하나라도 맞지 않으면 다음을 반환한다.

| 연산 | 결과 |
| --- | --- |
| `get`, `remove` | `none` |
| `contains`, `set` | `false` |

풀은 저장한 값마다 참조 하나를 소유하고 `clear`, 교체, 풀 해제에서 놓는다. 값을 복제하고 해제하는 방법은 풀을 만들 때 넘긴 [`ValueDescriptorV1`](generic-map-value-storage.md)이 정한다. 같은 원소 타입의 Map과 Pool은 모듈 안에서 descriptor 하나를 함께 쓴다. descriptor는 [`ReleasePlan`](release-plan.md)에서 만들며, 계획을 도출할 수 없는 원소는 `check`부터 `E4017`이다. 스코프에 묶인 핸들(`Pool<TaskHandle<T>>`, `Pool<ffi.View<T>>` 등)은 언어 규칙으로 금지되어 프런트엔드가 먼저 `E2044`·`E6010`으로 거부하고, `ReleasePlan`도 따로 거부한다([명세 3장 규칙 8](../../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)).

생성 코드는 값을 스택 슬롯의 주소로 주고받는다. 상태는 `i32`다. trivial 1-word 값의 `set`만 값을 레지스터로 넘기는 진입점을 따로 둔다(아래 표의 `avocet_arena_set_word_v1`).

| 함수 | 소유권 |
| --- | --- |
| `avocet_arena_new_v1(cap, desc, out)` | descriptor를 복사해 보관한다. |
| `avocet_arena_insert_owned_v1(pool, value, out_id)` | 값을 소비한다. slot이 고갈되면 값을 해제하고 풀은 그대로 둔다. |
| `avocet_arena_get_owned_v1(pool, pool_id, raw, out)` | `clone_into`로 만든 새 소유 값을 준다. |
| `avocet_arena_replace_owned_v1(pool, pool_id, raw, value)` | 슬롯과 `value`를 맞바꾼다. ID가 무효면 `value`는 그대로다. 어느 쪽이든 호출자가 `value`에 남은 값을 해제한다. |
| `avocet_arena_set_word_v1(pool, pool_id, raw, value: u64)` | trivial 1-word 값(`clone_into`·`drop_at`이 없고 `Inline8`에 저장하는 1·2·4·8바이트 값)의 `replace`. 값을 레지스터로 받아 slot을 제자리에서 덮어쓰고 상태만 돌려준다. 밀려난 값은 해제할 것이 없으므로 돌려주지 않는다. 결과는 `ARENA_OK`·`ARENA_STALE`·`ARENA_INVALID`(trivial 1-word가 아닌 풀)뿐이다. |
| `avocet_arena_remove_owned_v1(pool, pool_id, raw, out)` | 풀의 값을 복제 없이 넘긴다. |
| `avocet_arena_copy_v1`, `avocet_arena_cow_owned_v1` | 값마다 `clone_into`를 한 번 부른다. 실패하면 이미 복제한 값을 해제한다. COW는 실패해도 받은 참조를 소비한다. |
| `avocet_arena_contains`, `len`, `clear`, `drop` | 값의 배치와 무관하므로 이름과 시그니처를 유지한다. |

| 상태 | 값 | 생성 코드의 처리 |
| --- | ---: | --- |
| `ARENA_OK` | 0 | 계속 |
| `ARENA_INVALID`, `ARENA_ALLOC`, `ARENA_CLONE` | 1, 2, 3 | 내부 불변식 트랩 |
| `ARENA_EXHAUSTED` | 4 | `E3026` |
| `ARENA_STALE` | 5 | `none` 또는 `false` |

슬롯은 Map과 같은 저장 분류를 쓴다: 크기 0, 8바이트 이하, 16바이트 이하(`Id<T>`, `Id<T>?`), 그 밖의 간접 저장. 네 분류가 하나의 `Pool<S>` 상태 기계를 공유하므로 위 불변식은 분류와 무관하다.

## Error Handling and Edge Cases

풀을 복사하면 복사 전의 ID는 양쪽에서 유효하다. 복사본을 각각 고친 뒤 같은 인덱스와 세대로 발급한 ID는 서로 구별되지 않는다. 런타임은 이를 검출하지 않는다.

```text
let mut b = a          // a와 b는 식별자를 공유한다
let x = a.insert(1)    // 인덱스 3, 세대 1
let y = b.insert(2)    // 인덱스 3, 세대 1
b.get(x)               // 2: 값이 다르지만 유효한 ID로 처리된다
```

복사본 사이에서 복사 이후의 ID를 섞지 않아야 한다.

ID는 프로세스 밖에 저장하는 키가 아니며, 이번 설계는 `Id<T>`를 새 Map key 타입으로 추가하지 않는다. COW 복사본의 shared identity와 복사 이후 Id 충돌은 기존 계약대로 유지한다.

## Backend-specific Considerations

| 백엔드 | ID 전달 |
| --- | --- |
| Cranelift | `i128` 값에 두 워드를 담는다. 정수 연산은 하지 않는다. |
| LLVM | 함수 경계에서 Cranelift와 같은 방식으로 맞춘다. [ABI 하강](../codegen/abi-lowering.md#두-워드-값) |
| WASM | 두 개의 `i64` |

## Performance Considerations

ID 저장 공간은 16바이트다. 조회에는 식별자 비교가 추가된다. 슬롯 순회의 캐시 효과는 [지역성 보고서](../../reports/benchmarks/week49-arena-cache-locality.md), 식별자 추가 후의 측정은 [Week 82 보고서](../../reports/release-validation/v0.1.0-week82-value-layout-backend-validation.md)에 있다.

크기가 8바이트인 값(`i64`, `f64`와 참조를 세는 모든 값)은 `_v1` 함수 안에서 저장 분류와 크기 분기를 건너뛴다. [ADR-0025](../../adr/0025-unified-value-storage-and-release.md) Q4의 측정 조건(15회 교대에서 `> 3%` 회귀)이 Cranelift `Pool.set`에서 충족되어, trivial 1-word 값의 `set`에 한해 레지스터 진입점 `avocet_arena_set_word_v1`을 둔다([hotfix](../../hotfix/completed/2026-12-25-value-storage-performance-regressions.md)). 이 진입점은 호출 규약만 다르다. 같은 `NativePool`의 `Inline8` slot과 같은 `Pool` 상태 기계(세대, `Retired`, 세대 0 무효)를 지나므로 descriptor 진입점과 섞어 불러도 결과가 같다. 저장 방식이나 소유권 규칙을 따로 두지 않는다. 런타임은 풀을 만들 때 descriptor에서 값의 폭(`word_size`, trivial 1-word가 아니면 0)을 한 번 구해 두고, 진입점은 그 한 바이트만 검사한다. Cranelift는 원소 타입이 trivial 1-word일 때만 이 진입점을 부르고 `ARENA_INVALID`를 불변식 트랩으로 바꾼다. descriptor 경로로 조용히 돌아가지 않는다. LLVM·WASM과 다른 연산(`get`·`insert`·`remove`)은 descriptor 진입점만 쓴다. LLVM은 COW 전에 객체 헤더를 직접 검사해, 단독 소유한 풀을 고치는 루프에서 런타임을 부르지 않는다. [이관 전후 측정](../../reports/benchmarks/0.1.6-w4-pool-descriptor-windows.md)

## Testing and Verification

[`stdlib_core_arena_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_core_arena_e2e.rs), [`std_arena_graph.avo`](../../../tests/ui/pass/std_arena_graph.avo), [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs), [`pool_enum_release.avo`](../../../tests/ui/pass/pool_enum_release.avo), [`memory_pool_id_layout_e2e.rs`](../../../crates/avocet-cli/tests/memory_pool_id_layout_e2e.rs)(모든 저장 분류와 `Id<T>` 원소, Cranelift와 LLVM 혼합)와 런타임의 `arena` 테스트가 검사한다. 런타임의 `word_set_*` 테스트는 1·2·4·8바이트 값에서 단어 진입점과 descriptor 진입점을 한 풀에 섞어 부르고(이전 세대, 해제), trivial 1-word가 아닌 풀을 `ARENA_INVALID`로 거부하는지 확인한다. [`memory_storage_matrix_e2e.rs`](../../../crates/avocet-cli/tests/memory_storage_matrix_e2e.rs)는 `i64`·`u8`·`i32`·`f32`·`f64`·`bool` 풀의 `set`을 JIT·Debug·Release에서 비교한다. [`verify-map-asan.py`](../../../tools/verify-map-asan.py)는 풀 픽스처의 생성 코드와 런타임을 ASAN·LSan으로 검사한다.

## Implementation Status

기존 128-bit Id ABI, Pool 연산과 [RFC-0023](../../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)의 `Retired` sentinel(`generation == 0`), `clear`/COW/재배치 시 generation·retired 보존, `E3026`(`pool_slot_identity_exhausted`, `pool_identity_exhausted`) 트랩을 런타임([`arena.rs`](../../../runtime/avocet-rt/src/arena.rs), [`aot.rs`](../../../runtime/avocet-rt/src/aot.rs)), Cranelift JIT/AOT, LLVM Release, WASM([`wasm_runtime.wat`](../../../crates/avocet-codegen-mlir/src/wasm_runtime.wat), [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs))에 구현하고 회귀 검증을 완료했다(`0.1.6-w2`). Cranelift와 LLVM의 풀은 [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md) 3단계에 따라 `ValueDescriptorV1`을 쓰며 `Pool<Id<T>>`, `Pool<Id<T>?>`, `Pool<enum>`을 두 백엔드가 지원한다(`0.1.6-w4`). WASM은 자체 풀 구현을 유지하고 16바이트 원소를 빌드 오류로 거부하므로 `implementation: partial`을 유지한다.

## Known Limitations

풀 메서드의 수신자는 지역 변수나 매개변수여야 한다. `holder.pool.get(id)`처럼 필드에서 바로 부르면 `E4017`이다. 먼저 `let pool = holder.pool`로 꺼낸다.

LLVM은 `ffi.Ptr<T>` 원소의 풀을 다루는 함수를 Cranelift로 넘긴다.

## Related Documents

[ADR-0004](../../adr/0004-pool-identity.md) · [RFC-0023](../../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md) · [Value Layout](value-layout.md) · [명세의 메모리 모델](../../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)

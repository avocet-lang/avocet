---
title: 풀과 핸들
id: DESIGN-MEM-007
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-24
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

풀은 저장한 값마다 참조 하나를 소유하고 `clear`, 교체, 풀 해제에서 놓는다. 해제 방법은 풀을 만들 때 정한다.

| 값 | 생성 함수 | 해제 |
| --- | --- | --- |
| 참조를 세지 않는 워드, `str`, 크기가 고정된 상자 | `avocet_arena_new_owned` | 종류와 고정 크기, 자식 스캐너 |
| enum | `avocet_arena_new_sized` | variant마다 상자 크기가 다르므로 값마다 크기 함수를 부른다. 리스트의 `avocet_list_drop_sized`와 같은 함수를 쓴다. |

참조를 세는 타입의 해제 방법을 정할 수 없으면 코드 생성을 오류로 끝낸다. 해제할 것이 없는 값으로 처리하지 않는다. LLVM은 enum 값의 풀을 다루는 함수를 Cranelift로 넘긴다. 이 방식을 descriptor로 바꾸는 제안은 [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md)에 있다.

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

## Testing and Verification

[`std_core_arena_e2e.rs`](../../../crates/avocet-cli/tests/std_core_arena_e2e.rs), [`std_arena_graph.avo`](../../../tests/ui/pass/std_arena_graph.avo), [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs), [`pool_enum_release.avo`](../../../tests/ui/pass/pool_enum_release.avo)와 런타임의 `arena` 테스트가 검사한다.

## Implementation Status

기존 128-bit Id ABI, Pool 연산과 [RFC-0023](../../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)의 `Retired` sentinel(`generation == 0`), `clear`/COW/재배치 시 generation·retired 보존, `E3026`(`pool_slot_identity_exhausted`, `pool_identity_exhausted`) 트랩을 런타임([`arena.rs`](../../../runtime/avocet-rt/src/arena.rs), [`aot.rs`](../../../runtime/avocet-rt/src/aot.rs)), Cranelift JIT/AOT, LLVM Release, WASM([`wasm_pool.rs`](../../../crates/avocet-codegen-mlir/src/wasm_pool.rs), [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs))에 구현하고 회귀 검증을 완료했다(`0.1.6-w2`). `Pool<Id<T>>` 등 다중 워드 슬롯 저장은 [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md)(`0.1.6-w4`) 범위로 남아 있어 `implementation: partial`을 유지한다.

## Known Limitations

Cranelift arena slots currently pass one-word values through the Pool runtime ABI. `Pool<Id<T>>` and `Pool<Id<T>?>` are rejected with `E4017`; descriptor-sized slots are proposed in [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md). [The diagnostic regression](../../../crates/avocet-cli/tests/pool_id_layout_e2e.rs) checks local, field, parameter and return positions.

클로저의 캡처 슬롯은 한 워드라서 `Id<T>`를 캡처할 수 없다. [함수 값](../codegen/function-values.md#known-limitations)

## Related Documents

[ADR-0004](../../adr/0004-pool-identity.md) · [RFC-0023](../../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md) · [Value Layout](value-layout.md) · [명세의 메모리 모델](../../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)

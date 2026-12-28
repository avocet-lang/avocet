---
title: 지연 해제
id: DESIGN-MEM-008
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-28
related: [DESIGN-MEM-001, DESIGN-MEM-002, DESIGN-CG-006, ARCH-RT-001]
---

# 지연 해제

## Overview

노드가 100만 개인 연결 리스트나 긴 클로저 사슬을 재귀로 해제하면 호출 스택이 넘친다. 런타임은 자식을 소유할 수 있는 모든 힙 객체(상자, 클로저, 맵, 풀, 리스트)를 하나의 스레드별 지연 해제 작업 목록으로 통합해 반복문으로 해제한다.

## Algorithms

### 공통 작업 목록과 직접 해제 빠른 경로

1. 카운트가 다하고 고정되지 않은 객체를 스레드별 LIFO 작업 목록(`DEFERRED_FREE_LIST`)에 넣는다.
2. 목록에서 하나를 꺼내 항목 종류에 따라 자식을 해제한다.
   - 일반 객체(`Object`): 타입별 스캐너 또는 소멸자(`child_scan`)를 호출한 뒤 객체 메모리를 해제한다.
   - 범용 슬롯 리스트(`DropAtList`): 각 요소 슬롯에 `drop_at`을 호출한 뒤 리스트 버퍼와 헤더를 해제한다.
3. 스캐너·소멸자가 놓은 자식 가운데 카운트가 다한 힙 객체는 재귀하지 않고 같은 작업 목록에 쌓인다.
4. 목록이 빌 때까지(또는 예산 `max_nodes`에 도달할 때까지) 반복한다.

노드 수를 제한해 나누어 해제하는 진입점(`avocet_drop_deferred_budget`, `avocet_drain_deferred`)도 있다.

작업 목록은 LIFO이므로 해제가 진행 중이 아닐 때(`draining == false`) 카운트가 다한 객체는 목록에 넣지 않고 바로 2~4단계를 거친다. 스레드별 상태(`draining`, `pending`, `enqueued_total`, `reclaimed_total`, `max_queue_len`)는 한 구조체(`DeferredCounters`)에 모아 두어, 해제 중 아무 자식도 목록에 쌓이지 않았다면(`pending == 0`) `DEFERRED_FREE_LIST`(`RefCell`)를 빌리지도 `drain_pending`을 부르지도 않고 끝난다. 넣자마자 꺼내던 것과 해제 순서·스택 깊이·통계(`enqueued_total`, `reclaimed_total`, `max_queue_len`)가 같으며, 자식을 쌓지 않는 `Option<str>` 상자 등의 해제 비용을 최소화한다. `push_deferred`와 `drain_pending`은 인라인하지 않아 빠른 경로의 스택 프레임을 작게 유지한다.

### 힙 객체별 통합 경로

모든 가변 깊이 소유 경로가 클로저 전용 별도 큐 없이 이 단일 작업 목록을 사용한다.

| 객체 종류 | 해제 진입점 | 작업 목록 통합 방식 |
| --- | --- | --- |
| 상자(레코드·튜플·enum·`Option`·`Result`) | `avocet_drop_deferred`, `avocet_enqueue_deferred_child` | `Object { size, align, child_scan }`으로 직접 통합 |
| 클로저 | `avocet_closure_drop` | 다른 객체를 소유할 수 있는 캡처가 없으면 바로 해제한다. `drop_at`이 없는 캡처와 `CAPTURE_PINNED`가 붙은 캡처(문자열과 스칼라 리스트)는 사슬을 만들 수 없다. 그 밖의 캡처가 있으면 `Object { CLOSURE_HEADER + env.size, align, Some(drop_captures) }`로 공통 작업 목록에 통합 |
| 맵(`NativeMap`) | `avocet_map_drop_v1` | 값 `drop_at`이 없으면 기존 `drop_typed` 리프 경로를 유지하고, `drop_at`이 있으면 `Object { size, align, Some(drop_native_map) }`로 공통 작업 목록에 통합 |
| 풀(`NativePool`) | `avocet_arena_drop` | 요소 `drop_at`이 없으면 `avocet_drop_with_dtor` 리프 경로를 유지하고, `drop_at`이 있으면 `Object { size, align, Some(drop_native_pool) }`로 공통 작업 목록에 통합 |
| 클로저 리스트(`[fn]`) | `avocet_list_drop_closures` | `Object { size_of::<AvocetList>(), align, Some(drop_closure_list_buffer) }`로 공통 작업 목록에 통합 |
| 범용 `drop_at` 리스트(`[[fn]]`, `[Map]`, `[Pool]` 등) | `avocet_list_drop_with_drop_at` | `DropAtList(drop_at)` 항목으로 공통 작업 목록에 통합 |
| 상자·가변 크기 리스트(`[Record]`, `[Enum]`) | `avocet_list_drop_boxed`, `avocet_list_drop_sized` | 각 요소를 `avocet_enqueue_deferred_child`로 목록에 넣은 뒤 리스트를 해제하고 `avocet_drain_deferred(usize::MAX)` 호출 |
| 리프 리스트(`[scalar]`, `[str]`, `[[scalar]]`, `[[str]]`, `[(str, str)]`, `[[str?]]`) | `avocet_list_drop*` | 중첩 깊이가 상수(최대 2)이므로 직접 해제 |

### 해제 순서·재진입·고정·스레드 간 해제

- **해제 순서**: 단일 사슬은 바깥에서 안쪽으로 해제되며 `max_queue_len`은 1 이하를 유지한다. 클로저의 여러 캡처나 컨테이너의 여러 요소는 스캐너가 순회한 순서대로 작업 목록에 쌓이고, LIFO 순서로 해제된다.
- **해제 도중 재진입**: `draining == true`인 동안 들어온 모든 `avocet_drop_deferred`, `avocet_closure_drop`, `avocet_map_drop_v1`, `avocet_arena_drop`, `avocet_list_drop_closures`, `avocet_list_drop_with_drop_at`, `release_unpinned` 호출은 즉시 작업 목록에 넣고 반환하며, `avocet_drain_deferred`는 0을 반환한다. 소멸자 도중 임시 객체를 만들고 해제하거나 다른 고정 객체를 해제해도 바깥쪽 루프가 빠짐없이 회수한다.
- **고정(pin)**: 카운트가 다한 객체가 고정되어 있으면 종류(상자·클로저·맵·풀·리스트)와 관계없이 직접 해제하거나 작업 목록에 넣지 않고 소멸 정보와 함께 [고정 표](../runtime/ffi.md#고정pin)에 맡긴다. 고정되지 않은 클로저가 고정된 캡처를 소유한 경우 바깥 클로저는 해제되고 고정된 캡처는 자기 해제 함수에서 보류된다. 마지막 `avocet_pin_exit`은(다른 스레드에서 호출되어도) 잠금 밖에서 `release_unpinned` 또는 `release_list`를 호출해 해당 스레드의 작업 목록으로 보류 객체와 모든 자손을 O(1) 스택으로 해제한다.
- **스레드 간 해제**: `SharedAtomic` 객체의 `drop_ref`는 `Release`/`Acquire` 동기화로 정확히 한 스레드만 `DropAction::Free`를 관측하게 보장한다. 그 스레드가 자기 스레드별 작업 목록에서 객체와 자손을 회수하므로 작업 목록 자체에는 잠금이 필요 없다.

## Invariants

- 해제에 쓰는 호출 스택의 깊이는 객체 종류와 조합(상자, 클로저, 리스트, 맵, 풀)과 구조의 깊이에 관계없이 일정하다.
- 스캐너는 [Value Layout](value-layout.md)의 포인터 필드만 따라간다. `Id<T>`의 두 워드를 포인터로 해석하지 않는다.
- 작업 목록은 스레드마다 있고 다른 스레드가 접근하지 않는다.
- `DeferredCounters::pending`은 항상 `DEFERRED_FREE_LIST.len()`과 같다.
- 목록을 비우는 함수를 해제 도중에 다시 부르면 바로 반환하고 바깥쪽 호출이 남은 객체를 처리한다.
- 고정된 객체는 고정이 풀릴 때까지 해제하지 않는다. 목록에 들어간 객체는 소유자가 없어 다시 고정될 수 없으므로 꺼낼 때는 검사하지 않는다.

## Testing and Verification

CI의 ASAN 작업이 `remediation_r2_deferred` 프로그램의 깊은 구조 해제를 검사한다. [`rt_deferred_drop_tests.rs`](../../../runtime/avocet-rt/tests/rt_deferred_drop_tests.rs)는 100만 단계 연결 리스트와 예산 해제·공유 DAG를 검사한다. [`rt_pin_release_tests.rs`](../../../runtime/avocet-rt/tests/rt_pin_release_tests.rs)는 고정된 객체와 자식을 직접 해제·예산 해제·자식 넣기로 놓았을 때 보류되고 마지막 고정 해제에서 남김없이 해제되는지 확인한다. [`arena.rs`](../../../runtime/avocet-rt/src/arena.rs)의 `reentrancy_tests`는 10만 단계로 중첩한 풀과 직접 중첩한 풀을 256 KiB 스택에서 해제하고, 풀 1,000개를 담은 풀의 값이 각각 한 번 해제되는지 확인한다. [`values.rs`](../../../runtime/avocet-rt/src/values.rs)의 `closure_deferred_drop_tests`는 10만 단계 클로저·섞인 컨테이너 사슬의 256 KiB 스택 해제, 고정된 클로저·캡처, 재진입, 공유 중간 클로저, 스레드 간 해제를 검사하고, [`memory_closure_chain_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_closure_chain_release_e2e.rs)는 20만 단계의 직접 사슬, 리스트나 맵만 낀 사슬, 섞인 사슬을 JIT·Debug·엄격 LLVM Release·WASM에서 확인한다. 초기 측정은 [Perceus 감사 보고서](../../reports/memory-audits/v0.1.0-alpha.3-perceus-memory-audit.md)에 있다.

## Implementation Status

[`deferred.rs`](../../../runtime/avocet-rt/src/deferred.rs)의 공통 작업 목록에 상자, 클로저([`values.rs`](../../../runtime/avocet-rt/src/values.rs)), 맵([`values.rs`](../../../runtime/avocet-rt/src/values.rs)), 풀([`arena.rs`](../../../runtime/avocet-rt/src/arena.rs)), 리스트([`collections.rs`](../../../runtime/avocet-rt/src/collections.rs))를 모두 통합해 구현했다. 클로저와 컨테이너의 통합은 [hotfix](../../hotfix/completed/2026-12-27-closure-chain-release-recursion.md)에서 검증했다.

## Related Documents

[객체 배치](object-layout.md) · [Perceus](perceus.md) · [함수 값과 클로저](../codegen/function-values.md) · [FFI의 고정](../runtime/ffi.md)

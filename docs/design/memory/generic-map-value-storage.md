---
title: 범용 Map 값 저장
id: DESIGN-MEM-009
type: design
status: active
implementation: partial
since: pending
last-reviewed: 2026-12-24
related: [RFC-0008, ADR-0018, DESIGN-MEM-006, DESIGN-MEM-002, DESIGN-CG-001, DESIGN-CG-002]
---

# 범용 Map 값 저장

## Overview

Map 엔트리에 복합 값과 다중 워드 값을 저장하면서 Avocet의 공통 Value Layout과 MVS 소유권을 보존한다. HIR의 구체화된 레이아웃과 MIR의 typed 소유권 연산으로 공통 ValueDescriptor를 만들고, Map은 이를 사용하는 첫 저장소다. 이후 List, Pool, Closure가 같은 계약을 사용할 수 있다.

## Goals and Non-goals

- 자료형별 `ValueKind` 저장 분기 없이 저장 가능한 값 조합을 처리한다.
- 소유권을 복제, 이동, 해제하는 공통 연산과 초기화 상태 전이를 정의한다.
- Cranelift와 LLVM이 같은 논리 런타임 계약을 사용한다.
- 키 타입, 공개 Map API, JSON 직렬화 가능 타입, WIT ABI를 확대하지 않는다.
- 초기 구현에서 클로저 환경 전체를 재작성하지 않는다.

## Requirements

- 기존 Map 키 동등성·해싱, 마지막 값 보관, `len`, 인덱스 부재 트랩과 CoW 의미를 유지한다.
- 레이아웃은 [`Value Layout`](value-layout.md), 실행 표현은 [값 표현](../codegen/value-representation.md), 함수 경계는 [ABI 하강](../codegen/abi-lowering.md)을 따른다.
- HIR/MIR 내부 Rust 타입 객체는 런타임에 전달하지 않는다.
- 미지원 값 레이아웃 또는 타깃은 초기화 전 정확히 진단한다.

## Design Principles

- Descriptor는 타입 레이아웃과 타입에 맞는 값 연산만 기술한다. 슬롯마다 달라지는 초기화 및 소유 상태는 저장소와 MIR 제어 흐름이 관리한다.
- 저장 정책은 타입 이름이 아니라 크기와 정렬로 선택한다.
- 모든 초기화된 저장 위치에는 단일 소유자만 둔다.
- 키 부재는 슬롯 바이트나 null 값으로 표현하지 않는다.

## Invariants

- `clone_into(dst, src)`는 초기화된 `src`와 미초기화 `dst`를 요구하고 둘 다 초기화 상태로 끝난다.
- `move_into(dst, src)`는 같은 사전 조건을 요구하고 `src`를 미초기화, `dst`를 초기화 상태로 끝낸다. retain/dup을 하지 않으며 소스는 이후 해제하지 않는다.
- `drop_at(slot)`은 초기화된 슬롯의 소유권 하나를 해제하고 슬롯을 논리적으로 미초기화 상태로 만든다.
- 연산 대상 슬롯은 서로 겹치지 않는다. 초기화 여부를 값 바이트로 추측하지 않는다. 유효한 값 바이트만 읽고 padding은 관찰하지 않는다.
- enum·Option·Result는 활성 payload만 해제한다. 두 워드 ID는 포인터로 해석하지 않는다.
- 키 중복 시 기존의 동등 문자열 키는 유지한다. 입력 키와 기존 값은 각각 정확히 한 번 정리되고 새 값이 저장된다.
- Map 생성 시 descriptor 버전, 예약 플래그, 정렬과 ABI 호환성을 인자 소유권 이전 전에 검증한다. 문자열 중복 키 삽입은 입력 키 문자열을 한 번 정리하고, 저장된 키는 유지하며 기존 값만 한 번 drop한다.
- 소비형 런타임 진입 뒤에는 callee가 소비 입력을 소유한다. 복구 가능한 실패에서도 callee가 소비 입력과 부분 상태를 정리하고 호출자는 이를 다시 해제하지 않는다.
- Map이 살아 있는 동안 descriptor와 typed 함수 코드가 유효하다. 초기 구현에서 이 수명은 프로그램 또는 JIT 세션 전체다.

## Data Structures

`ValueDescriptorV1`은 `abi_version`, 예약 `flags`, 저장 표현의 `size`·`align`, 선택적 `clone_into`·`drop_at` callback으로 구성한다. `clone_into` 성공은 미초기화 목적지를 초기화하고, 실패는 callback이 부분 복제 자원을 정리해 목적지를 미초기화로 남긴다. source는 보존한다. callback이 없는 clone/drop은 각각 bitwise clone 또는 trivial drop에만 허용한다. `move_into`는 callback이 아니라 겹치지 않는 정렬 슬롯 사이의 raw move와 source 미초기화 상태 전이다. descriptor는 `(concrete type, ABI version)`으로 캐시하고 Map보다 오래 유지한다.

Map 객체는 값 타입 descriptor 하나를 보유한다. Map 생성 시 크기와 정렬만으로 `ZeroSized`(0B), `Inline8`(1..=8B, align ≤ 8), `Inline16`(9..=16B, align ≤ 8), `Indirect`(그 외) 정책을 선택한다(S3 측정에서 `Inline8` 분리가 1M `i64` 기준 메모리 32.0% 절감 및 조회 19.6% 개선을 확인). 이 정책은 저장소 내부 구현이며 descriptor ABI에 고정 슬롯 폭을 추가하지 않는다.

## Algorithms

- **삽입:** 호출자는 키와 값을 소유한 채 평가한다. 소비형 삽입 진입에서 키와 값 소유권이 callee로 이전된다. Map은 문자열 키 내용을 독립 저장하고 입력 키 문자열을 정리한다. 새 키면 값을 초기화해 저장한다. 중복 키면 기존 키를 유지하고 기존 값을 typed drop한 뒤 새 값을 저장한다.
- **조회:** 키와 Map은 빌린다. 키가 있으면 descriptor로 결과 저장소에 독립 소유 값을 초기화하고 `found=true`를 반환한다. 없으면 out은 미초기화 상태로 두고 false를 반환한다.
- **복사/COW:** 엔트리 테이블은 독립 복사한다. 각 값은 descriptor clone으로 소유권 하나를 얻고 내부 힙 객체는 MVS 규칙에 따라 공유한다. 독점 Map은 그대로 사용하고 공유 Map은 복사한다.
- **재배치:** HashMap 재배치에서는 descriptor move 계약에 따라 바이트와 소유권을 옮긴다. 이동된 소스 슬롯은 해제하지 않는다. 실제 런타임 구현은 Rust 컨테이너의 이동/Drop과 typed drop이 같은 값을 이중 해제하지 않도록 단일 소유자를 둔다.
- **해제:** 마지막 Map 참조에서 초기화된 모든 값에 descriptor drop을 적용하고 키 및 테이블 저장소를 해제한다. 깊은 해제는 [deferred drop](deferred-drop.md)을 따른다.

복구 가능한 런타임 실패는 소비된 입력과 부분 초기화 Map 상태를 callee에서 정리하고 실패를 반환한다. Map을 변경한 뒤 실패하는 경로는 변경을 롤백하거나 Map을 유효 상태로 정리해야 한다. 복구 불가능한 trap은 기존 런타임 종료 계약을 따른다.

## Interfaces and Contracts

Map 런타임 ABI는 버전 suffix `_v1`을 사용하며 상태 함수는 0 성공, 비영 값 복구 가능 오류를 반환한다. `map_new`, `map_copy`의 out은 성공 때만 초기화한다. `map_get_owned`는 부재를 오류로 반환하지 않고 `found=false`와 미초기화 out을 둔다. `map_insert_owned`는 키와 값을 소비하고 Map은 호출자에게 남긴다. 진입 전 preflight 실패는 caller 소유를 유지한다. 소비 호출 내부의 복구 가능 실패는 callee가 입력과 부분 결과를 정리한다. 삽입은 commit 전에 키/값 준비와 reserve를 끝내고 commit 이후 fallible 작업을 두지 않는다. `map_cow_owned` 실패는 입력 Map 및 부분 복사본을 callee가 정리한다. 복구 불가능한 trap은 기존 runtime 종료 계약을 따른다. 구체적인 C 서명은 [RFC-0008](../../rfcs/0008-generic-map-value-storage.md#3-런타임-abi와-소유권)을 따른다.

기존 Map ABI와 생성 코드 캐시는 버전이 구분되어야 한다. 구 호출자는 모두 새 계약 또는 동일 구현을 부르는 어댑터로 전환하고, 이전 ABI 오브젝트는 무효화하거나 거부한다. JSON의 빌린 값 조회는 맵 수명 및 재배치 전까지만 유효하다. JSON의 지원 타입은 별도 직렬화 계약을 유지한다.

## Error Handling and Edge Cases

- 0바이트 유닛도 키가 존재하면 초기화된 값으로 취급한다. 슬롯 크기 0을 키 부재로 쓰지 않는다.
- `none` 값은 성공한 조회 결과이며 키 부재와 구분한다.
- 큰 크기 또는 정렬이 초기 저장 정책에서 지원되지 않으면 정확한 위치에서 진단한다.
- 스택의 간접 값이 Map에 탈출하면 저장 전에 필요한 힙 승격을 한다.
- 부분 clone 실패 시 이미 초기화된 요소만 drop하고 미초기화 슬롯은 건너뛴다.
- 동적 JIT 모듈 해제는 초기 구현 범위가 아니다. Map이 JIT 세션을 넘어 생존하는 상태를 허용하지 않는다.

## Backend-specific Considerations

- **Cranelift:** JIT/AOT에서 descriptor 크기·정렬로 임시 저장소를 만들고 SSA 표현과 typed storage 사이를 변환한다.
- **LLVM:** MLIR lowering과 LLVM 런타임 선언은 Cranelift와 같은 논리 descriptor 및 소유권 계약을 사용한다. 혼합 모듈 간 Map 전달을 지원한다.
- **WASM:** 네이티브 callback 주소를 사용하지 않는다. 선형 메모리 레이아웃과 타깃의 타입별 함수 인덱스 또는 정적 dispatch를 쓴다. 확장 지원은 WASM-1에서 검증한다.

## Performance Considerations

스칼라 및 기존 한 워드 객체에 값별 추가 힙 박싱을 하지 않는다. 16바이트 슬롯의 메모리·캐시 비용은 기존 Map 기준선과 비교한다. 측정은 스칼라 삽입·조회, 문자열 조회, 레코드 삽입, Optional 조회, COW, 중첩 drop 및 메모리 사용량을 분리한다. 기준선과 허용 기준은 검증 결과에 기록한다.

## Testing and Verification

구현 검증 행렬과 명령은 [RFC-0008 Verification](../../rfcs/0008-generic-map-value-storage.md#verification)에 둔다. 대표 회귀는 [`option_more_cases.avo`](../../../tests/option_test/option_more_cases.avo)와 [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)에서 시작한다. 추가할 검증에는 상태 전이, 동일 문자열 내용의 서로 다른 힙 키, 강제 재배치, 부분 실패 정리, Map 이동, 중첩 COW, 무작위 참조 모델 비교, JIT 세션 수명이 포함된다.

## Implementation Status

LANG-7 runtime implementation is in progress. `ValueDescriptorV1` and status-returning `_v1` Map creation, insertion, lookup, copy, COW, and drop entry points are implemented in `values.rs`. `avocet_map_contains_v1` performs borrowed key-presence lookup without cloning a value. Cranelift exposes `Map.contains(key)`, `Map.get(key) -> V?`, mutable `Map.remove(key) -> V?`, and `Map.keys() -> [K]` for supported key and value layouts. Missing keys become `none`; `get` clones present values and `remove` moves them into the owned `Some` result after making the receiver unique. Map removal preserves aliases through COW. `keys` creates owned string keys where needed and does not promise iteration order. Scalar values, strings, lists, nested Maps, `str?`, optional native records, and direct 128-bit `Id<T>` values are covered by current Cranelift lowering. Cranelift uses a trivial 16-byte descriptor and inline stack staging for `Id<T>` and niche `Id<T>?`; LLVM covers Map values of both types with the same trivial two-word descriptor. Optional-record Map descriptors use JIT-generated clone/drop callbacks specialized to the record scanner and release nested fields through deferred cleanup. LLVM now builds a common module-global `ValueDescriptorV1` from the concrete `ValueLayouts` size/alignment and typed release layout. LLVM and Cranelift pass a key-only `MapKeyKind` discriminator to Map creation; generic value storage uses `MapKeyKind` for keys; Cranelift and JSON still use legacy `ValueKind` descriptor factories for some values. `Entry?`, direct `Entry`, `(i64, str)`, `Result<i64, str>`, and the exercised `Change` enum pass strict JIT audit and actual LLVM Release execution for create, `[]` lookup, replacement, COW, and drop. Cranelift also releases owned record lookup temporaries after field projection, retaining reference fields before dropping the parent. `Map<i64, List<str>>` and `Map<i64, Map<i64, str>>` pass strict JIT audit and LLVM Release for creation, snapshot, replacement, lookup, nested length, and drop. LLVM composite fixture also checks `contains`, `keys`, and `len`, and removal on optional record values. Tuple, Result, enum, `List<str>`, and nested Map values also exercise owned `get` or `remove` results. LLVM lowers `Map.get(key)` through `avocet_map_get_owned_v1` and creates an owned Optional result. The composite fixture distinguishes a missing key from a present key whose stored value is `none`; `get` for `Id<T>?` Map values returns `Id<T>??`, which current native lowering rejects with `E4017`. Other nested value types and the full composite operation matrix remain unverified. Runtime descriptors cover over-aligned values, but the source language currently has no direct over-aligned value type to lower into a Map. The runtime copies descriptor metadata into each Map; callback code must remain valid while any Map using it is live. The initial lifetime policy is the whole program or JIT session. JSON Map creation and Cranelift creation, insertion, lookup, copy, and drop call sites use v1; LLVM creation, insertion, `[]` lookup, owned `get`, `contains`, `keys`, `remove`, and COW use v1 for the layouts currently lowered, while legacy entry points remain thin adapters where their signatures cannot return v1 status. LLVM's Id descriptor factory is runtime-registered; [`map_id_values.avo`](../../../tests/llvm_values/map_id_values.avo) checks 128-bit and optional-128-bit create/insert/get behavior, direct Id remove/COW/drop, actual LLVM function selection, and v1 IR calls. The `str?` path selects the runtime's `avocet_value_descriptor_v1_for_optional_str`; [`map_optional_str.avo`](../../../tests/llvm_values/map_optional_str.avo) checks create, lookup, `contains`, update, removal, COW, and drop. Its E2E checks the generated LLVM IR for the descriptor factory and Map v1 create, insert, get, remove, contains, and drop calls. [`map_remove_scalars.avo`](../../../tests/llvm_values/map_remove_scalars.avo) verifies that removal preserves `i64`, `bool`, `f32`, and `f64` payload bits. General operation and ownership verification remains outstanding.

Runtime tests now cover two-word clone/move/drop, values larger than 16 bytes with 16-byte alignment, ZST presence, equal string keys from separate allocations, nested Map clone and COW, forced HashMap rehash, partial-copy failure cleanup, and invalid descriptor rejection. Counting callbacks pin the v1 ABI clone/drop behavior: owned get and Map copy invoke two clones, remove invokes no additional clone, final output and Map release invoke three drops, and shared Map COW invokes one clone and two final drops. The COW test also checks the shared Map header reference count transitions from unique to shared and back to unique after the owned reference is consumed. Avocet allocation stats confirm that creating and copying a Map with an Inline16 value allocates only the two Map heap objects, get/insert/remove allocate no separate Avocet payload object, and all Map objects are freed; Rust `HashMap` bucket allocations are not included in these stats. The `CORE_FNS` signature test pins every v1 entry point, and a descriptor version other than 1 is rejected before outputs are initialized. Inline slot assertions verify that scalar and two-word values do not receive a separate per-value payload allocation. Persistent Cranelift function and LLVM object caches also exist; their keys and compatibility requirements are described in [ADR-0023](../../adr/0023-persistent-object-cache.md) and [the common Map implementation](common-map-implementation.md). JSON and scalar Map compatibility are covered by `std_json_e2e` and `week97_llvm_pools_maps_e2e`.
The week9 [`map_mixed.avo`](../../../tests/llvm_values/map_mixed.avo) and [`map_mixed workspace`](../../../tests/workspaces/map_mixed/Avocet.toml) regressions verify both directions of scalar, `(i64, str)`, and `{i64: str}` nested Map creation, return, and consumption across mixed backend function and package-module boundaries. The workspace mutates maps in both backend directions and checks that scalar, composite, and nested Map snapshots retain their original values, covering COW behavior and cleanup. It selects LLVM for 11/13 functions in 2/3 modules; Debug and Release output agree under strict JIT allocation audit, and the mixed workspace passes Linux nightly ASAN with `detect_leaks=0`. Exact per-operation clone/drop counts remain unverified.

0.1.5-w1 aligns Cranelift Map descriptors and temporary value slots with `ValueLayouts`; the existing runtime descriptor factories supply ownership callbacks, while size and alignment come from the concrete type. JSON Map creation uses its schema's corresponding storage layout. Narrow `bool` and `f32` reads convert from memory to SSA without reading unused bytes, and the legacy one-word lookup zero-extends narrow values. Function and workspace mixed-backend regressions and the old-pack rejection test are in [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs), [`week94_llvm_workspace_e2e.rs`](../../../crates/avocet-cli/tests/week94_llvm_workspace_e2e.rs), and [`object_cache.rs`](../../../crates/avocet-codegen-cranelift/src/object_cache.rs). The runtime slot test poisons bytes outside narrow values in [`values.rs`](../../../runtime/avocet-rt/src/values.rs).

0.1.5-w2 and 0.1.5-w3 unify Map support decisions, descriptor generation, and operation lowering on `MapValuePlan` and the v1 runtime ABI. Cranelift caches read-only `ValueDescriptorV1` constants and generated callbacks per `(concrete type, ABI version)` in each module and shares unified `emit_map_insert_owned`, `emit_map_read`, and `emit_map_make_some` helpers. LLVM replaces `value_llvm_ty` string tables with `MlirAttr::Type` and `MapValuePlan` size/alignment attributes, shares unified insert/read/`make_some` lowering (including zero-sized `unit` slots), and lowers Map COW to `avocet_map_cow_owned_v1`. Legacy Map entry points (`avocet_map_new`, `avocet_map_insert`, `avocet_map_get`, `avocet_map_copy`, `avocet_map_drop`, `avocet_cow_map`) and typed descriptor factory symbols (`avocet_value_descriptor_v1_for_*`) have been removed from `avocet-rt` and `CORE_FNS`, and object cache identities were bumped to invalidate pre-v1 packs.

0.1.5-w4 stores a single `ValueDescriptorV1` per `NativeMap`, separates initialized table storage (`RawSlot` + Map-level `MapTable` selecting `ZeroSized`/`Inline8`/`Inline16`/`Indirect` × `Scalar`/`String`) from RAII temporary `OwnedSlot`, and eliminates temporary key allocations in string-key `get`, `contains`, `remove`, and duplicate-key replacement. Entry sizes on 64-bit drop from 88 bytes to 8–24 bytes for scalar keys (16 bytes for `Inline8`) and 16–32 bytes for string keys (24 bytes for `Inline8`), reducing 1M `i64` live memory to 35.65 B/entry (Windows x64 `--release`, down from 186.7 B/entry). Zero-allocation string lookups, 1M memory/throughput comparisons of `Inline8` vs `Inline16`, and 128-case `proptest` reference-model checks are verified in [`rt_map_storage_tests.rs`](../../../runtime/avocet-rt/tests/rt_map_storage_tests.rs).

0.1.5-w5 implements partial RFC-0025 §2 approval (D2) for two-word `Optional` and `Result` tagged boxes (`ValueLayouts::tagged_box_size`: 16 bytes via `avocet_tagged_new1` for 0..=8B payloads, 24 bytes via `avocet_tagged_alloc(tag, 2)` for 9..=16B payloads) across HIR, MIR, Cranelift, and LLVM. Both standalone and Map values of `(Id<T>?)?`, `((Id<T>?)?)?`, `Result<Id<T>, E>`, `Result<T, Id<E>>`, and `Result<Id<T>?, E>` — including Map `get`/`remove` distinguishing `none`, `Some(none)`, and `Some(Some(id))`, structural `==`/`!=`, cross-size 16B↔24B `Result` `?` propagation, FBIP records, lists, and bidirectional Cranelift↔LLVM boundaries — pass strict JIT audit, Debug, and actual LLVM Release (`week97_llvm_pools_maps_e2e.rs`), while unapproved multi-word enum payloads remain rejected with `E4017` and persistent object cache identities were bumped to invalidate pre-w5 packs.

0.1.5-w6 adds the automated table-driven Map verification matrix in [`map_matrix_e2e.rs`](../../../crates/avocet-cli/tests/map_matrix_e2e.rs), generating `O1`–`O9` plus bidirectional Cranelift↔LLVM tests from one template across all 26 concrete rows covering `T1`–`T22` (with `T23` Indirect tracked as runtime-only), verifying JIT strict allocation audit, Debug AOT, actual LLVM Release (with zero unintended Cranelift fallbacks and v1-only IR assertions), `O2` missing-key traps, `i64`/`bool`/distinct-heap-`str` keys, a 4-package mixed workspace (`types`, `clif_pkg`, `llvm_pkg`, `app`), `check`/`run`/`build` `E4017` parity, and WASM-1 `E4017` source spans. Two Cranelift gaps uncovered by the matrix (`specialize_cfg_records` skipping `Ty::Map`/`Ty::Fn` generic records and `index_list` rejecting `ConstStr` keys in string-keyed Map field projections) were fixed alongside it.

0.1.5-w7 adds zero-release-cost feature-gated Map ownership counters (`map-counters` Cargo feature in `avocet-rt`/`avocet-cli`, `MapOwnershipStats`, `AVOCET_DUMP_MAP_COUNTERS=1`, and deterministic feature-marker artifact matching in `linker.rs`), exhaustive preflight/clone/OOM failure-injection tests (`values.rs` and thread-local `GlobalAlloc` OOM injection in `rt_map_storage_tests.rs`, fixing `alloc_owned_bytes` to use `try_reserve_exact`), expanded 256-case runtime property tests across all 33 valid `(size, align)` layouts with per-step live-entry and counter invariants, 256-case depth-3 composite-type planner property tests (`map_value_plan_tests.rs`), and [`map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/map_ownership_e2e.rs) verifying exact per-boundary ownership counts across JIT strict audit, Debug AOT, actual LLVM Release, Cranelift↔LLVM function and 3-package workspace boundaries, 32-case composite-type `check`/execution parity, random operation-sequence Cranelift-vs-LLVM differential execution, and `E3099`/`E4017` failure-behavior parity.

## Known Limitations

ABI v1 논리 계약은 정해졌으며 플랫폼별 ABI 적합성과 callback 재진입/deferred drop 상호작용은 구현 검증이 필요하다. 초기 16바이트 경계와 Indirect 정책의 비용은 기준선 측정 전이다. 동적 JIT 모듈 해제 및 WASM Map 지원 확대는 이 구현 단계의 범위가 아니다.

## Related Documents

[공통 Map 구현](common-map-implementation.md) · [RFC-0008](../../rfcs/0008-generic-map-value-storage.md) · [ADR-0018](../../adr/0018-generic-map-value-storage.md) · [Value Layout](value-layout.md) · [값 표현](../codegen/value-representation.md) · [ABI 하강](../codegen/abi-lowering.md) · [Perceus](perceus.md) · [지연 해제](deferred-drop.md)

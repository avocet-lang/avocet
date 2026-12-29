---
title: 범용 Map 값 저장
id: DESIGN-MEM-009
type: design
status: active
implementation: complete
since: v0.1.5
last-reviewed: 2026-12-24
related: [RFC-0001, RFC-0008, RFC-0018, RFC-0019, RFC-0023, RFC-0025, ADR-0006, ADR-0018, ADR-0023, DESIGN-MEM-002, DESIGN-MEM-006, DESIGN-MEM-010, DESIGN-CG-001, DESIGN-CG-002]
---

# 범용 Map 값 저장

Map 값의 저장 레이아웃, 소유권 계획, 런타임 저장소, 백엔드 하강 및 검증 계약의 단일 기준 문서다. 이전 0.1.5 이관 계획 문서([공통 Map 구현](common-map-implementation.md), `DESIGN-MEM-010`)의 승인된 구조와 결정(`D0`~`D5`)을 이 문서에 통합했다.

## Overview

Map 엔트리에 스칼라, 복합 값, 다중 워드 값을 자료형별 `ValueKind` 분기 없이 저장하면서 Avocet의 공통 Value Layout과 MVS/Perceus 소유권을 보존한다. 구체 타입 하나의 저장 크기·정렬·소유권 분류를 MIR의 `MapValuePlan` 한 곳에서 계산하고, `check`, Cranelift, LLVM, Runtime이 같은 계획과 `ValueDescriptorV1` / `avocet_map_*_v1` 계약을 사용한다. 이 descriptor 계약은 향후 List, Pool, Closure 등 다른 저장소도 재사용할 수 있도록 중립적으로 정의한다.

```text
          구체 타입 V
              │
   ┌──────────▼───────────┐
   │ HIR  ValueLayouts    │  크기 · 정렬 · 표현 · 필드 오프셋
   └──────────┬───────────┘
   ┌──────────▼───────────┐
   │ MIR  MapValuePlan    │  레이아웃 + 해제 그래프, 또는 구조적 거부 사유
   └───┬──────┬───────┬───┘
       │      │       │
     check  Cranelift  LLVM
       │      │  모듈당 (구체 타입, ABI v1) descriptor·callback 1벌
       │      └───┬───┘
       │   ┌──────▼──────────────────────────┐
       │   │ avocet_map_*_v1                 │  값은 typed 주소로만 전달
       │   │ NativeMap { descriptor, table } │  Map당 descriptor 1개
       │   └─────────────────────────────────┘
       └─ 거부 사유가 있으면 E4017 (source span + 구조적 사유)
```

## Goals and Non-goals

**목표**

- 구체 타입 하나의 저장 결정을 `MapValuePlan` 한 곳에서 계산하고 `check`·Cranelift·LLVM이 같은 결과를 사용한다.
- 지원 여부를 타입 이름이 아니라 `ValueLayouts`와 구조적 해제 계획으로 판정한다.
- 생성·삽입·`[]`·`get`·`remove`·COW·해제를 `avocet_map_*_v1` 공통 ABI와 레이아웃 기반 load/store로 통합한다.
- 스칼라 및 16바이트 이하 trivial 값에는 값별 힙 할당, callback 호출, RC 연산을 두지 않는다.
- 두 백엔드가 생성한 Map을 함수·모듈·패키지 경계 양방향으로 전달·변경·해제할 수 있음을 정확한 소유권 횟수까지 검증한다.

**비목표**

- 공개 Map API, 키 타입(`i64`·`bool`·`str`), `ValueDescriptorV1` C ABI, JSON 직렬화 지원 범위를 확장하지 않는다.
- Map 순회([RFC-0018](../../rfcs/0018-common-iteration-design.md))와 구조적 동등 비교([RFC-0019](../../rfcs/0019-structural-value-comparison.md))의 알고리즘을 재설계하지 않는다.
- List·Pool·Closure 저장소 이관([RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md)), 상자 없는 Optional(PERF-2), 다중 워드 Tuple·Enum·Closure payload 확장은 별도 작업으로 분리한다.

## Requirements

- 기존 Map 키 동등성·해싱, 중복 키의 마지막 값 보관, `len`, 부재 키 인덱스 트랩(`E3099`), CoW 의미론을 유지한다.
- 레이아웃은 [Value Layout](value-layout.md), 실행 표현은 [값 표현](../codegen/value-representation.md), 함수 경계는 [ABI 하강](../codegen/abi-lowering.md)을 따른다.
- HIR/MIR 내부 Rust `Ty` 객체를 런타임에 노출하지 않는다.
- 미지원 값 레이아웃 또는 타깃은 `check`·`run`·`build`가 동일한 위치와 구조적 사유로 `E4017`을 진단한다.

## Design Principles

- **단일 저장 결정:** `ValueLayouts`가 크기·정렬·필드 오프셋의 유일한 출처이고, `MapValuePlan`([`map_value.rs`](../../../crates/avocet-mir/src/map_value.rs))이 소유권 분류와 지원 판정의 유일한 출처다.
- **함수 값의 저장 판정:** 공통 [해제 계획](release-plan.md#invariants)이 함수 시그니처의 구체 매개변수와 반환 타입까지 확인한다. 이 검사는 빈 맵과 중첩 값에도 적용한다.
- **WASM 진단:** `check`와 `build`는 같은 해제 계획에서 맵 값의 구조적 거부 사유와 네이티브 전용 런타임 자원을 찾아 바인딩, 매개변수, 반환 선언 또는 값 표현식에 `E4017`을 보고한다. 런타임 저장 형식은 기존 descriptor 계약을 따른다.
- **메모리와 레지스터 표현 분리:** `bool`(1/1), `u8`(1/1), `i32`/`f32`(4/4) 등은 메모리 표현 그대로 저장하고 load/store 경계에서만 SSA 표현으로 변환한다.
- **상태와 메타데이터 분리:** Descriptor는 타입 레이아웃과 `clone_into`·`drop_at`만 기술한다. 슬롯 초기화 상태와 소유권 수명은 MIR 제어 흐름과 런타임(`NativeMap`, `OwnedSlot`)이 관리한다.
- **크기·정렬 기반 저장 정책:** 저장 정책은 타입 이름이 아니라 `(size, align)`만으로 결정하며, 모든 초기화된 저장 위치에는 단일 소유자만 둔다.
- **키 부재 분리:** 키 부재는 슬롯 바이트나 null로 추론하지 않고 `out_found` 및 엔트리 존재 상태로 구분한다.

## Invariants

| ID | 불변식 | 보장 계층 | 검증 |
| --- | --- | --- | --- |
| I1 | 모든 살아 있는 Map에는 검증된 레이아웃과 `ValueDescriptorV1`(abi_version=1, flags=0, 2의 거듭제곱 align)이 있다 | `MapValuePlan`, `avocet_map_new_v1` | 백엔드 descriptor 일치 테스트, preflight 거부 테스트 |
| I2 | 미초기화 슬롯은 복제하거나 해제하지 않는다 (`clone_into`/`move_into`는 초기화된 `src`와 미초기화 `dst`를 요구) | `NativeMap`, `OwnedSlot` | 상태 전이 단위 테스트, ASAN/LSan |
| I3 | `move_into`로 이동한 원본은 미초기화되며 다시 해제하지 않는다 (RC 변화 0) | 런타임 `move_into`, MIR | 소유권 카운터, 엄격 할당 감사 |
| I4 | `enum`·`Option`·`Result`는 활성 variant의 payload만 해제하며 비활성 영역을 읽지 않는다 | 백엔드 callback | variant별 회귀, LLVM `sanitize_address` |
| I5 | 값 load/store는 유효 바이트 밖의 padding·인접 바이트에 접근하지 않는다. 테이블 복제는 슬롯 내부 padding을 해석하지 않고 `MaybeUninit<u8>`로 옮긴다 | `load/store_layout_value`, `RawSlot` | 0B~32B 슬롯 오염·canary 테스트, `AVOCET_MAP_SLOT_CANARY=1` |
| I6 | 빌린 조회(`contains`, `lookup_borrowed`, 순회, 동등 비교)는 값 복제·RC·COW 및 임시 문자열 키 할당을 하지 않는다 | `avocet-rt` | 소유권 카운터(복제 0), 전역 계수 할당기(할당 0) |
| I7 | 소유 조회(`[]`, `get`)는 독립 소유권 하나만 만든다 (`clone_into` 1회) | `avocet_map_get_owned_v1` | 소유권 카운터 `B4` |
| I8 | `remove`는 저장된 소유권을 결과로 이동한다 (추가 `clone_into` 0회, `raw_moves` +1) | `avocet_map_remove_owned_v1` | 소유권 카운터 `B5` |
| I9 | 중복 키 교체는 기존 동등 문자열 키를 유지하고 입력 키와 기존 값을 각각 정확히 한 번 해제한다 | `avocet_map_insert_owned_v1` | 소유권 카운터 `B6`, 별도 힙 `str` 키 회귀 |
| I10 | 독점 Map 변경은 COW 복사 없이 제자리 수행하고, 공유 Map 변경만 엔트리 수 n만큼 복제한다 | MIR `make_unique`, `avocet_map_cow_owned_v1` | 소유권 카운터 `B6`·`B7` |
| I11 | 스냅샷은 원본 Map 변경과 무관하게 내용을 보존한다 | COW | 참조 모델 `proptest`, 행렬 `O7` |
| I12 | descriptor callback 코드는 그 Map이 살아 있는 동안 유효하다 (초기 수명: 프로그램 또는 JIT 세션 전체) | Cranelift/LLVM 모듈, JIT 세션 | 세션 수명·모듈 캐시 회귀 |
| I13 | preflight 실패는 caller 소유를 유지하고, 진입 후 복구 가능 실패(할당·부분 clone 실패)는 callee가 소비 입력과 부분 상태를 정리한다 | `avocet-rt` | preflight/clone/OOM 실패 주입 테스트 |
| I14 | 동일 구체 타입의 `(size, align, clone 유무, drop 유무)`는 Cranelift·LLVM·JSON 어디서 만들든 같다 | `MapValuePlan`, JSON schema | 32개 타입 백엔드 descriptor 비교, 양방향 혼합 실행 |
| I15 | `check`를 통과한 Map 값은 코드 생성에서 거부되지 않는다 | `MapValuePlanner::plan` | 32케이스 합성 타입 차등 `proptest`, `check`/`run`/`build` 일치 |

## Data Structures

### 1. MIR `MapValuePlan` ([`map_value.rs`](../../../crates/avocet-mir/src/map_value.rs))

구체 타입을 `ReleaseId` 인덱스로 참조하는 유한 그래프다. 각 노드는 `MemoryLayout`(크기·정렬), `ValueRepresentation`, `ReleaseClass`를 갖는다.

- `ReleaseClass::Trivial`: callback 없음(`clone_into = null`, `drop_at = null`), 바이트 복사. (`unit`, 모든 폭 정수·실수·`bool`, `time.Duration`, `Id<T>`, niche `Id<T>?`)
- `ReleaseClass::Runtime(RuntimeRelease)`: `str`, `Map`, `Pool`, 함수 값, Python 핸들 등 런타임 공용 RC/해제.
- `ReleaseClass::List(ReleaseId)`: 원소 해제 노드를 참조하는 리스트.
- `ReleaseClass::Product { fields: Vec<(usize, ReleaseId)> }`: 필드 오프셋과 타입 노드를 갖는 레코드·튜플 상자.
- `ReleaseClass::Variant { variants: Vec<Vec<ReleaseId>> }`: 태그별 payload 노드를 갖는 enum·`Result`·태그 `Option` 상자.

재귀 타입의 같은 구체 타입은 같은 노드를 재사용해 무한 전개를 막는다. 다형 재귀의 무한 확장을 방지하기 위해 깊이 128 또는 노드 4096 초과 시 구조적 거부 사유를 반환한다.

### 2. `ValueDescriptorV1`과 `NativeMap` ([`values.rs`](../../../runtime/avocet-rt/src/values.rs))

`ValueDescriptorV1`은 `abi_version(1)`, `flags(0)`, `size`, `align`, 선택적 `clone_into`·`drop_at` callback을 담는다(C 서명: [RFC-0008 §3](../../rfcs/0008-generic-map-value-storage.md#3-런타임-abi와-소유권)).

`NativeMap`은 Map 객체당 `ValueDescriptorV1` 하나만 보유하고, `(MapKeyKind, size, align)`에 따라 Map 단위의 `MapTable`을 선택한다. 테이블 내부 슬롯(`RawSlot`)은 항상 초기화된 상태이며, 테이블 밖 임시 슬롯은 RAII `OwnedSlot`이 초기화 상태와 descriptor를 함께 관리한다.

| 저장 정책 | 선택 조건 | 64-bit 엔트리 크기 (스칼라 키 / 문자열 키) | 엔트리별 payload |
| --- | --- | :---: | --- |
| `ZeroSized` | `size == 0` | 8 B / 16 B | 없음 (키 존재와 초기화 상태로 표현) |
| `Inline8` | `1..=8`B, `align <= 8` | 16 B / 24 B | 8B 정렬 inline 바이트열 |
| `Inline16` | `9..=16`B, `align <= 8` | 24 B / 32 B | 8B 정렬 16B inline 바이트열 |
| `Indirect` | `size > 16` 또는 `align > 8` | 16 B / 24 B | descriptor `(size, align)` 별도 할당 |

`Inline8` 분리는 1M `i64` 기준 `Inline16` 대비 메모리 32.0% 절감 및 1M 조회 19.6% 개선이 실측되어 유지한다. 네이티브 테이블은 `hashbrown`에 기존 `RandomState`를 사용한다. 문자열 키는 원자적 참조 계수를 쓰는 변경되지 않는 Avocet 문자열이다. 삽입은 넘겨받은 참조를 복사 없이 저장하면서 문자열을 원자적 참조 계수로 승격한다. 공유되거나 원자적인 문자열은 어떤 연산도 제자리에서 바꾸지 않으므로 다른 소유자가 있어도 안전하다. 정적 문자열과 고정된 문자열만 복사한다. 키 엔트리는 문자열의 주소와 길이를 보유하므로 `Borrow<[u8]>` 조회에는 참조 계수 접근이 필요 없다. 각 엔트리는 키 참조 하나를 소유하며 `get`·`contains`·`remove` 및 중복 키 교체의 임시 힙 할당은 0회다.

### 3. 두 워드 `Optional`·`Result` 태그 상자 (D2 부분 승인)

[RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md) §2 중 `Optional`·`Result` 상자만 승인(D2)하여 `ValueLayouts::tagged_box_size` (`8 + round_up(max_payload, 8)`, 정렬 8)로 통합했다.

- `0..=8`B payload: 기존 16바이트 상자(`avocet_tagged_new1`)와 비트 배치·성능 유지.
- `9..=16`B payload (`Id<T>??`, `Result<Id<T>, E>`, `Result<T, Id<E>>`, `Result<Id<T>?, E>` 등): 24바이트 상자(`avocet_tagged_alloc(tag, 2)`). `Id<T>?` Map의 `get`/`remove`는 `none`(null), `Some(none)`(24B 상자, 0 payload), `Some(Some(id))`(24B 상자, `id` payload) 세 상태를 구분한다.
- 다중 워드 enum·튜플·클로저 payload는 미승인 범위로 유지하며 `E4017`을 보고한다.

## Algorithms

- **공통 하강 (`emit_map_insert_owned`, `emit_map_read`, `emit_map_make_some`):** Cranelift([`jit.rs`](../../../crates/avocet-codegen-cranelift/src/map_ops.rs))와 LLVM([`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)) 모두 `MapValuePlan`의 `(size, align)`으로 스택 스테이징 슬롯을 만들고, 삽입 시 `store_layout_value` → `avocet_map_insert_owned_v1`, 읽기·삭제 시 `avocet_map_get_owned_v1` / `avocet_map_remove_owned_v1` → `load_layout_value` → (`[]` 부재 트랩 또는 `make_some`) 순서로 하강한다.
- **삽입·교체:** 커밋 전에 키/값 준비와 `try_reserve_exact`를 끝내고 커밋 뒤에는 실패 가능한 연산을 두지 않는다. 중복 키면 기존 키를 유지하고 기존 값만 `drop_at` 1회 호출 후 새 값을 이동한다.
- **복사·COW:** 독점 Map(`ref_count == 0`)은 `avocet_map_cow_owned_v1`이 원본을 그대로 반환한다. 명시적 복사와 공유 COW는 같은 복사 경로를 쓴다. 두 callback이 모두 없는 `ZeroSized`·`Inline8`·`Inline16` 테이블은 원본과 버킷 수가 같은 빈 테이블을 먼저 실패 가능하게 할당한다. `hashbrown`의 버킷 복제로 해시 시드, 제어 바이트, 삭제 표시, 엔트리 위치를 보존한다. 값은 인라인 슬롯으로 복사하고 문자열 키는 살아 있는 엔트리마다 참조를 하나 늘린다. 따라서 할당된 용량이 큰 희소 테이블도 그 용량을 복제한다. Map 순회 순서의 공개 계약은 [명세](../../spec/avocet-spec.ko.md)를 따른다.
- **복사 실패:** 콜백을 가진 값과 `Indirect` 값은 엔트리별로 복제해 독립 저장소와 callback 계약을 유지한다. 테이블 또는 Map 객체의 할당 실패는 `MAP_ALLOC`을 반환하며 출력 위치에 쓰지 않는다. 실패 시 `NativeMap::drop`과 `OwnedSlot::drop`이 부분 복사본을 정리한다. 공유 COW가 소비한 입력 참조도 해제한다.
- **재배치·해제:** HashMap 재배치는 raw move로 소유권을 이전한다. 마지막 참조 해제 시 모든 초기화된 엔트리에 `drop_at`을 적용하고 깊은 중첩 구조는 [지연 해제](deferred-drop.md)를 따른다.

버킷·시드·키 소유권은 [런타임 단위 테스트](../../../runtime/avocet-rt/src/values.rs)와 [할당 실패 테스트](../../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)가 검사한다. 공통 동작은 [네 백엔드 종단 간 테스트](../../../crates/avocet-cli/tests/collections_map_cow_trivial_e2e.rs)와 [hotfix 검증 기록](../../hotfix/completed/2026-12-26-map-cow-trivial-clone.md)에 연결한다.

## Interfaces and Contracts

Map 런타임 ABI는 버전 suffix `_v1` 함수군(`avocet_map_new_v1`, `avocet_map_insert_owned_v1`, `avocet_map_get_owned_v1`, `avocet_map_remove_owned_v1`, `avocet_map_contains_v1`, `avocet_map_keys_v1`, `avocet_map_len_v1`, `avocet_map_copy_v1`, `avocet_map_cow_owned_v1`, `avocet_map_drop_v1`, `avocet_map_lookup_borrowed_v1`, `avocet_map_iter_*_v1`)만 제공하며 이전 레거시 Map 심볼과 타입별 descriptor factory는 모두 제거했다. `CORE_FNS` 서명 테스트로 모든 v1 시그니처를 고정한다.

영구 오브젝트 캐시([ADR-0023](../../adr/0023-persistent-object-cache.md), [오브젝트 캐시 설계](../codegen/object-cache.md))는 저장 레이아웃 및 24B 태그 상자 변경에 맞춰 식별자(`avocet-cranelift-functions-tagged-box-v4`, `avocet-llvm-object-v5-tagged-box`)를 갱신해 이전 팩 재사용을 차단한다.

JSON([`json.rs`](../../../runtime/avocet-rt/src/json.rs))은 스키마의 `ValueLayouts` 저장 크기·정렬과 동일한 descriptor로 Map을 생성하고 빌린 조회 계약을 유지한다.

## Backend-specific Considerations

- **Cranelift:** [`MapDescriptorCache`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)가 모듈당 `(구체 타입, ABI v1)`별 읽기 전용 `ValueDescriptorV1` 데이터 객체와 관리형 callback(공유 포인터 clone 1개 + 타입별 drop 1개)을 재사용하고 trivial 값에는 callback을 생성하지 않는다. 테스트 전용 `AVOCET_MAP_SLOT_CANARY=1`로 스테이징 슬롯 앞뒤 8B canary와 `0xA5` 오염을 검증할 수 있다(기본 비활성, 비용 0, 별도 캐시 식별자).
- **LLVM:** `MapValuePlan`의 `value_size`/`value_align`과 `MlirAttr::Type`으로 모듈 상수 descriptor와 callback을 타입별 중복 제거해 생성하며 COW에 `avocet_map_cow_owned_v1`을 사용한다.
- **혼합 실행 ABI:** Map은 생성 백엔드의 callback을 보유하고 소비 백엔드는 `ValueLayouts` 크기·정렬만 일치시킨다(I14). 함수·모듈·패키지 경계 양방향 호출에서 복제·해제·COW·RC 횟수가 예상과 일치한다.
- **WASM:** [WASM 런타임의 Map](../codegen/wasm.md#wasm-map)이 값 타입의 크기와 정적 해제 설명자로 같은 계약을 구현한다. [함수 값](../codegen/wasm.md#wasm-함수-값)의 설명자는 각 클로저의 캡처 레이아웃을 읽어 해제한다.

### 승인된 설계 결정 (`D0`~`D5`)

| ID | 결정 | 결과 |
| --- | --- | --- |
| D0 | P1·P2 정확성 결함 선행 수정 | `0.1.5-w1`에서 `ValueLayouts` 기반 저장 폭 통일로 해결 |
| D1 | `MapValuePlan`을 Map 첫 사용자로 MIR에 도입 | `0.1.5-w2`에서 구현, 향후 RFC-0025 공유 가능한 구조 유지 |
| D2 | 두 워드 태그 상자 범위 | `0.1.5-w5`에서 RFC-0025 §2 중 `Optional`·`Result` 24B 상자만 승인·구현(16B 1-word 상자 불변). Tuple·Enum·Closure는 `0.1.6-w5`에서 구현 |
| D3 | PERF-5 성능·메모리 허용 기준 | `0.1.5-w8`(Windows) 및 `0.1.5-w9`(Linux)에서 전 항목 통과 |
| D4 | 64-bit 엔트리 ≤40B 축소 및 할당 없는 문자열 조회 | `0.1.5-w4`에서 구현(8~32B 엔트리, 1M `i64` 35.65 B/entry, 문자열 조회 0 할당) |
| D5 | 언어 공통 미지원 타입 처리 | 다중 워드 enum payload, `[{i64: str}]`, `fn(u64) -> ()` 등은 Map 예외 없이 공통 `E4017` 유지(`[{i64: str}]`은 `0.1.6-w3`, 다중 워드 enum payload는 `0.1.6-w5`, `fn(u64) -> ()`는 후속 hotfix에서 지원; 미지원 맵 키를 포함한 함수 시그니처 등 미지원 호출 규약은 공통 `E4017` 유지) |

### String keys and borrowed iteration

Native string keys own an atomic Perceus `str` containing the key bytes. The table hashes and compares bytes as before. Insertion copies the incoming bytes into one fallible allocation, including the string header, length and trailing NUL. Key copies used by trivial COW share that immutable allocation. `avocet_map_iter_str_key_v1` projects the iterator's string bytes to the corresponding `str` payload while the snapshot owns the key. The separate symbol makes a compiler/runtime mismatch fail at link time on this path. Existing LLVM string operations and ownership transfers use the same string ABI. Keeping separate byte-only keys would require a new allocation for every visited string key or a second string representation.

See [native LLVM Map cursor](../mir/iteration-plan.md#native-llvm-map-cursor) for the lifetime and cleanup requirements.

## Performance Considerations

승인된 D3 성능·메모리 기준과 Windows([`0.1.5-w8`](../../reports/benchmarks/0.1.5-w8-map-perf5-windows.md))·Linux([`0.1.5-w9`](../../reports/benchmarks/0.1.5-w9-map-perf5-linux.md)) 실측 결과:

- **0.1.4 회귀 해소 (`v0.1.3` 대비):** Windows `map_int` −17.39%/−17.41%, `map_str` −5.04%/−5.20%; Linux `map_int` −11.86%/−19.33%, `map_str` −6.43%/−7.29% (목표 ≤ +5%).
- **엔트리 크기·메모리:** 64-bit 8~32B(≤40B), 1M `i64` live memory 35.65 B/entry(기존 186.7 B/entry 대비 −80.9%, 동일 조건 Rust `HashMap<u64, u64>`와 동일).
- **불필요 할당 0회:** 스칼라·`Id<T>` 값별 Avocet 힙 할당 0회, 문자열 키 `get`·`contains`·`remove` 임시 할당 0회.
- **코드 크기:** 4종 복합 타입 × 10리터럴 기준 Cranelift 오브젝트 Windows −41.5%, Linux −32.8%; LLVM descriptor/callback 수 `3/6` 고정.
- **후속 최적화 후보:** Cranelift의 `map[k].field` 빌린 투영, `get`/`remove`의 `Some` 상자 제거는 [성능 백로그](../../roadmap/backlog.md#성능-최적화)에서 추적한다.

## Testing and Verification

대표 타입 23범주(`T1`~`T22` 26개 구체 타입 + `T23` 32B/16B 정렬 런타임 전용 Indirect) × 연산 9종(`O1`~`O9`) × 실행 방식 5종(JIT 엄격 감사, Debug AOT, 실제 LLVM Release, Cranelift→LLVM, LLVM→Cranelift)의 유한 검증 행렬을 자동화했다.

- **대표 타입·연산 행렬 & 혼합 워크스페이스:** [`collections_map_matrix_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs) (10/10 통과, `AVOCET_MAP_SLOT_CANARY=1` 및 `option_more_cases.avo` 포함), [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs), [`llvm_workspace_records_e2e.rs`](../../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs).
- **소유권 경계 카운터(`B1`~`B7`, `Rec`, `i64`, 3-패키지 워크스페이스) · 속성·차등·실패 주입:** [`collections_map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_ownership_e2e.rs) (`--features map-counters`, 6/6 통과), [`rt_map_storage_tests.rs`](../../../runtime/avocet-rt/tests/rt_map_storage_tests.rs) (33개 레이아웃 256케이스 `proptest` + 실제 `GlobalAlloc` OOM 실패 주입), [`values.rs`](../../../runtime/avocet-rt/src/values.rs) (preflight/clone 실패, 0B~32B 슬롯 오염·canary), [`map_value_plan_tests.rs`](../../../crates/avocet-mir/tests/map_value_plan_tests.rs) (256케이스 깊이 3 합성 타입 `proptest`).
- **메모리 안전성 및 통합 게이트 (Linux `0.1.5-w9`, Windows `0.1.5-w10`):** [`0.1.5-w9-map-memory-safety.md`](../../reports/memory-audits/0.1.5-w9-map-memory-safety.md), [`v0.1.5-release-gate.md`](../../reports/release-validation/v0.1.5-release-gate.md), [`tools/verify-map-asan.py`](../../../tools/verify-map-asan.py) — Linux Nightly ASAN+LSan(`detect_leaks=1`, 188/188), LLVM `sanitize_address` ASAN+LSan(9/9), Cranelift canary ASAN+LSan(12/12), 혼합 단일·워크스페이스 ASAN+LSan(5/5) 오류·누수 0건; Windows 최종 엄격 할당 감사·canary·`collections_map_ownership_e2e` 6/6·전체 워크스페이스 911/911·Windows 배포 아카이브 스모크 통과.
- **성능·메모리 (Windows `0.1.5-w8`/`w10`, Linux `0.1.5-w9`):** [`0.1.5-w8-map-perf5-windows.md`](../../reports/benchmarks/0.1.5-w8-map-perf5-windows.md), [`0.1.5-w9-map-perf5-linux.md`](../../reports/benchmarks/0.1.5-w9-map-perf5-linux.md), [`0.1.5-w10-language-feature-comparison-windows.json`](../../reports/benchmarks/0.1.5-w10-language-feature-comparison-windows.json).

## Implementation Status

`0.1.5-w1`~`w10`(설계 단계 `S0`~`S6` 및 Windows·Linux 통합 릴리스 게이트)의 구현과 로컬 검증이 완료되었다.

- **완료된 구현:** 공통 `ValueLayouts` 저장 표현 및 P1~P4 결함 수정(`w1`·`w2`), MIR `MapValuePlan` 단일화(`w2`), Cranelift·LLVM v1 ABI 통합·descriptor/callback 모듈 단위 캐시·레거시 심볼 제거(`w3`), `NativeMap` 단일 descriptor·`MapTable`(8~32B 엔트리)·할당 없는 문자열 조회(`w4`), 2-word `Optional`/`Result` 24B 태그 상자 및 `Id<T>??`(`w5`), 자동 대표 타입·연산 검증 행렬(`w6`), `map-counters` 소유권 계측·속성/차등 테스트·OOM/clone/preflight 실패 주입(`w7`), Windows·Linux PERF-5 검증(`w8`·`w9`), Linux 엄격 할당 감사·Nightly ASAN+LSan·LLVM `sanitize_address` 계측·Cranelift `AVOCET_MAP_SLOT_CANARY=1` 및 `fbip.rs` 전이적 borrow UAF / `deferred.rs` Linux `atexit` TLS 수정(`w9`), Windows `.rlib` `lib.rmeta` feature 마커 오탐 수정(`linker.rs`)·Windows 최종 통합 재검증·`v0.1.3` 대비 18입력 언어 기능 비교·Windows 배포 아카이브 스모크(`w10`).
- **배포 전 잔여:** [v0.1.5 릴리스 게이트](../../reports/release-validation/v0.1.5-release-gate.md)의 원격 CI 전체 작업, 비Windows 배포 아카이브 스모크 및 `v0.1.5` 태그 발행만 남아 있다.

## Known Limitations

- 동적 JIT 모듈 해제는 지원하지 않으며 descriptor/callback 수명은 프로그램 또는 JIT 세션 전체다.
- 미지원 맵 키(`{u8: i64}`)나 이를 포함한 함수 시그니처(`fn({u8: i64}) -> ()`) 등 언어 공통 값 표현/ABI 제한 대상은 `E4017`을 유지한다.
- 상자 없는 `Option`/`Result`(PERF-2)와 Cranelift의 `map[k].field` 빌린 투영은 후속 최적화 항목이다. LLVM 순회의 실행 및 성능 검증은 [hotfix 기록](../../hotfix/completed/2026-12-26-llvm-map-borrowed-iteration.md)을 따른다.

## Related Documents

[공통 Map 구현(대체됨)](common-map-implementation.md) · [RFC-0008](../../rfcs/0008-generic-map-value-storage.md) · [ADR-0018](../../adr/0018-generic-map-value-storage.md) · [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md) · [Value Layout](value-layout.md) · [Copy-on-Write](copy-on-write.md) · [지연 해제](deferred-drop.md) · [값 표현](../codegen/value-representation.md) · [ABI 하강](../codegen/abi-lowering.md) · [오브젝트 캐시](../codegen/object-cache.md) · [메모리 안전성 감사 (0.1.5-w9)](../../reports/memory-audits/0.1.5-w9-map-memory-safety.md) · [Linux PERF-5](../../reports/benchmarks/0.1.5-w9-map-perf5-linux.md) · [Windows PERF-5](../../reports/benchmarks/0.1.5-w8-map-perf5-windows.md) · [0.1.5 일정](../../roadmap/schedule-0.1.5.md)

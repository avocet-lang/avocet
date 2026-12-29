---
title: 공통 ReleasePlan 설계
id: DESIGN-MEM-011
type: design
status: active
implementation: complete
since: v0.1.6
last-reviewed: 2026-12-24
related: [RFC-0008, RFC-0025, ADR-0006, ADR-0018, ADR-0025, ARCH-TYPE-001, ARCH-TYPE-002, ARCH-MEM-002, ARCH-MEM-003, ARCH-COMP-002, DESIGN-MEM-002, DESIGN-MEM-006, DESIGN-MEM-007, DESIGN-MEM-008, DESIGN-MEM-009, DESIGN-CG-001]
---

# 공통 ReleasePlan 설계

## Overview

`ReleasePlan`은 네이티브 백엔드(`check`, Cranelift, MLIR/LLVM)와 런타임(`avocet-rt`)이 구체화된 타입(`Concrete Type`) 하나의 **저장 표현과 소유권 해제 방법**을 단일 진실 공급원(SSOT)에서 도출하는 MIR 계층 계획이다.

`v0.1.5`에서 [`avocet-mir/src/map_value.rs`](../../../crates/avocet-mir/src/map_value.rs)에 구현된 `MapValuePlan`의 유한 해제 그래프(`ReleaseId`, `ReleaseNode`, `ReleaseClass`, `RuntimeRelease`)를 전 네이티브 위치의 공통 [`release_plan.rs`](../../../crates/avocet-mir/src/release_plan.rs)로 승격하고, `MapValuePlan`은 그 위의 Map 전용 뷰로 유지한다.

```text
          Concrete Ty (ARCH-TYPE-001)
                     │
          ┌──────────▼──────────┐
          │ HIR ValueLayouts    │  size · align · offsets · repr · needs_rc
          └──────────┬──────────┘
          ┌──────────▼──────────┐
          │ MIR ReleasePlanner  │  모듈 단위 Ty 캐시 → ReleasePlan | UnsupportedRelease
          └──┬─────┬──────┬────┬┘
             │     │      │    │
       MapValue  check Cranelift  MLIR/LLVM
         뷰     (E4017)  (비-Map   (release_layout
                         분류·     단일 인코딩)
                         promotable)
```

## Goals and Non-goals

**목표**

- 구체 타입 하나의 해제 계획을 `avocet-mir`의 `ReleasePlanner` 한 곳에서 계산하고 모듈 단위로 캐시한다.
- `check`, Cranelift, LLVM이 동일한 `ReleasePlan`과 구조적 `E4017` 거부 사유를 소비한다.
- Map(`MapValuePlan`)·옵션·`Result`·튜플·레코드·enum·리스트·풀·클로저 캡처에 걸친 분산 분류 함수를 제거한다.
- 기존 고속 리스트 해제 ABI를 유지하면서 `avocet_list_drop_with_drop_at` 1개로 중첩 상자 리스트(`[[(i64, str)]]`, `[[i64?]]`)와 임의 중첩·컨테이너 원소 리스트를 지원한다.
- 태스크 캡처 승격(`capture_table`, `avocet_promote_value`)이 `ReleasePlan`의 소유권 그래프를 재사용하되 별도의 동시성 안전성 정책으로 승격 가능성을 판정하도록 분리한다.

**비목표**

- `ValueLayouts`(`DESIGN-MEM-006`)의 바이트 배치 계산을 중복하거나 대체하지 않는다.
- `ValueEqPlan`(`DESIGN-MIR-004`)의 동등 비교 의미와 MIR 비교 함수 생성을 병합하지 않는다.
- 스코프 한정 타입의 저장 금지 진단 자체는 이 계획의 책임이 아니다. 프런트엔드 검사([`scoped_storage.rs`](../../../crates/avocet-mir/src/scoped_storage.rs))가 맡고, 계획은 같은 분류로 독립적으로 다시 거부한다(R7).
- 상자 없는 `Optional`(PERF-2)은 후속 과제로 둔다.

## Requirements

- [ADR-0025](../../adr/0025-unified-value-storage-and-release.md)와 [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md)의 승인 결정(Q1~Q4)을 준수한다.
- `v0.1.5`에서 검증된 [범용 Map 값 저장](generic-map-value-storage.md)(`DESIGN-MEM-009`)의 불변식 `I1`~`I15`와 기존 `map_value_plan_tests`를 깨지 않는다.
- `ReleasePlan` 도출은 값이 놓이는 위치(필드/튜플/맵/풀/클로저)를 입력으로 받지 않는다.

## Design Principles

1. **4축 계층 비충돌:**
   - `ValueLayouts`: 메모리 바이트 배치·`needs_rc`·`is_niche_optional`
   - `ReleasePlan`: 위치 중립 소유권·해제 그래프 (`MapValuePlan`은 그 위의 Map 뷰)
   - `ValueEqPlan`: 구조적 동등 비교 의미와 `__eq$...` 생성 (직교)
   - 동시성 정책(`capture_table`): `ReleasePlan` 그래프 위에서 스레드 안전성·스코프 제약·원자적 RC 승격 가능성을 별도 판정
2. **명시적 실패:** 계획을 도출할 수 없는 타입은 반드시 구조적 거부 사유(`UnsupportedRelease`)를 반환하며, 백엔드가 이를 무시하거나 `Trivial`로 대체하지 않는다.
3. **고속 경로 보존:** 스칼라·문자열·고정/가변 상자·클로저·2중 스칼라/문자열 리스트는 기존 직접 런타임 함수를 유지하고, 그 외 리스트 원소만 `avocet_list_drop_with_drop_at`으로 위임한다.

## Invariants

- **R1 (`needs_rc` 동치 불변식):** `ReleasePlanner::plan(ty)`가 `Ok(plan)`을 반환한 모든 구체 타입과 그래프 내부의 모든 노드 `n`에 대해 `matches!(n.release, ReleaseClass::Trivial) == !avocet_hir::needs_rc(&n.ty)`가 성립한다.
- **R2 (위치 독립성):** 동일한 구체 타입 `ty`는 레코드 필드, 튜플, enum payload, 리스트, 맵, 풀, 클로저 어디에서 조회해도 동일한 `ReleasePlan`을 반환한다.
- **R3 (유한 그래프 및 재귀 종료):** 재귀 레코드·enum은 `ReleaseId` 인덱스로 참조하며, 탐색 깊이 상한(128) 또는 노드 상한(4096)을 넘기는 다형 재귀는 `UnsupportedRelease`로 종료한다.
- **R4 (거부 비은폐):** `Err(UnsupportedRelease)`는 `check`와 코드 생성에서 동일한 `E4017` 진단으로 보고되며, 어떠한 백엔드도 이를 "해제 없음"으로 치환하지 않는다.
- **R5 (해제 가능성과 동시성 안전성의 분리):** `ReleasePlan` 도출 성공은 해당 타입의 스레드 간 전송이나 `task.spawn` 캡처 승격 가능을 보장하지 않는다. `capture_table`은 `ReleasePlan` 그래프를 순회하면서 별도의 동시성 안전성 술어를 통과한 타입만 허용한다.
- **R6 (지연 해제 비재귀성):** `avocet_list_drop_with_drop_at`이 호출하는 `drop_at` 내부에서 발생하는 상자 해제는 `avocet_enqueue_deferred_child` / `avocet_drain_deferred`의 재진입 가드를 거쳐 O(1) 스택 깊이를 유지한다.
- **R7 (스코프 한정 타입의 이중 거부):** 스코프 한정 타입의 분류는 `scoped_capability_kind` 하나다. 프런트엔드는 이 분류로 `find_stored_scoped`가 찾은 저장 위치를 `E6010`/`E2044`로 거부하고, `ReleasePlanner`는 프런트엔드 결과와 무관하게 같은 타입의 계획을 거부한다. 백엔드는 저장 허용 여부를 따로 분류하지 않는다.
- **R8 (함수 시그니처 검증):** 함수 값이 사용하는 구체 매개변수와 반환 타입도 저장·해제 계획을 가져야 한다. 레코드 필드, enum payload, 제네릭 대입 및 중첩 컬렉션은 같은 유한 그래프에서 확인한다. 이 타입들은 검증 의존성이다. 함수 값 자체의 해제는 기존 클로저 런타임과 캡처 descriptor가 맡는다.

## Data Structures

`crates/avocet-mir/src/release_plan.rs`:

- `ReleaseId = usize`: 그래프 내 노드 인덱스
- `RuntimeRelease`: `String | Map | Closure | Pool | PythonObject | PythonError | Tensor | Database | Network`
- `ReleaseClass`:
  - `Trivial`: `needs_rc == false`인 값(스칼라, `Duration`/`Instant`, `Id<T>`, niche `Id<T>?`/`ffi.Ptr<T>?`, 빈 튜플 등)
  - `Runtime(RuntimeRelease)`: 런타임 소유권 해제 함수가 정해진 핸들
  - `List(ReleaseId)`: 리스트 원소 노드 참조
  - `Product { fields: Vec<(usize, ReleaseId)> }`: 튜플·레코드 상자(바이트 오프셋 + 자식 노드)
  - `Variant { variants: Vec<VariantBox> }`: 상자가 있는 `Optional`·`Result`·`enum`. `VariantBox { size, fields: Vec<(usize, ReleaseId)> }`는 태그가 고르는 상자의 크기와, 상자 시작부터 잰 payload 오프셋을 갖는다.
- `ReleaseNode { ty: Ty, layout: MemoryLayout, repr: ValueRepresentation, release: ReleaseClass }`
- `ReleasePlan { root: ReleaseId, nodes: Vec<ReleaseNode> }`
  - `payload_offset(variant, index)`와 `uniform_box_size(variants)`(모든 variant의 크기가 같을 때만 값이 있음)를 백엔드가 사용한다.
- `UnsupportedRelease { ty: Ty, reason: String }`
- `ReleasePlanner<'a>`: `ValueLayouts<'a>`, `HashMap<&'a str, &'a HirEnum>`, `RefCell<HashMap<Ty, Result<ReleasePlan, UnsupportedRelease>>>` (모듈 단위 `Ty` 캐시)

`crates/avocet-mir/src/map_value.rs`:

- `MapValuePlan`은 `ReleasePlan`의 타입 별칭(또는 투명 뷰)으로 유지하며, `MapValuePlanner`는 내부적으로 `ReleasePlanner`에 위임하고 Map 키 제약(`i64`/`bool`/`str`)과 기존 `DESIGN-MEM-009` 인터페이스를 보존한다.

## Algorithms

### 계획 도출 및 캐시

1. `ReleasePlanner::plan(ty)`는 모듈 캐시에서 `ty`를 먼저 조회한다.
2. 미적중 시 `Builder`로 DFS를 수행한다:
   - 방문 중인 `ty` 재방문 시 기존 `ReleaseId`를 반환(재귀 타입 유한화).
   - `depth >= 128 || nodes.len() >= 4096`이면 즉시 `UnsupportedRelease`.
   - `ValueLayouts::memory_layout(ty)`와 `value_representation(ty)`를 조회.
   - `ty`의 구조에 따라 `Trivial` / `Runtime` / `List` / `Product` / `Variant`로 분류.
     - `Optional(inner)` (비-niche) · `Result { ok, err }`: 최대 2-word(16B) payload. 두 variant의 상자 크기가 같다(16B 또는 24B).
     - `enum` variant payload: 최대 2-word(16B). 오프셋은 태그 8B 뒤에 앞 payload의 크기를 워드 단위로 올려 누적한 값이고([배치 규칙](value-layout.md#algorithms)), 상자 크기는 variant마다 다르다.
     - `Ty::Tuple([])`: `needs_rc == false`이므로 `Trivial`.
     - 스코프 한정 타입(`ffi.View<T>`, `ffi.PinGuard<T>`, `TaskScope`, `TaskHandle<T>`, 판정은 `scoped_capability_kind`): 상자·컨테이너 내부에 포함될 경우 `UnsupportedRelease`로 거부한다. 프런트엔드의 `E6010`/`E2044`가 먼저 보고하며, 이 거부는 그 검사가 빠뜨린 경우를 막는 두 번째 방어선이다(R7).
3. 결과를 캐시에 저장하고 반환한다.

### 리스트 해제 전략 선택 (Q1)

`ReleaseClass::List(elem_id)`에 대해 백엔드는 다음 순서로 해제 함수를 선택한다:

1. `elem == Trivial` → `avocet_list_drop`
2. `elem == Runtime(String)` → `avocet_list_drop_str`
3. `elem == Runtime(Closure)` → `avocet_list_drop_closures`
4. `elem == Product { .. }` 또는 고정 크기 `Optional`/`Result` `Variant` → `avocet_list_drop_boxed(list, size, scan)`
5. 가변 크기 `enum` `Variant` → `avocet_list_drop_sized(list, sizer, scan)`
6. `elem == List(inner)`이며 `inner == Trivial` 또는 `Runtime(String)` → `avocet_list_drop_lists(list, is_str)`
7. **그 외 모든 유효한 `ReleasePlan` 원소(`[[(i64, str)]]`, `[[i64?]]`, `[[[T]]]`, `[Map]`, `[Pool]`, `[PyObject]` 등)** → `avocet_list_drop_with_drop_at(list, elem_drop_at)` (`drop_at`은 해당 원소 `ReleasePlan`의 슬롯 해제 함수)

### 태스크 캡처 승격 (Q3)

[`capture_table(plan)`](../../../crates/avocet-mir/src/capture_table.rs)은 태스크가 값을 공유할 수 있는지 판정하고, 가능하면 런타임이 읽을 승격 표를 만든다. 판정은 두 네이티브 백엔드가 함께 쓰는 Cranelift 소유권 검사에서 하고, 두 백엔드는 같은 표를 상수로 넣는다.

| 노드 | 판정 | 표 |
| --- | --- | --- |
| `Trivial` | 허용. 캡처 자체라면 8바이트 이하만 | 없음 |
| `Runtime(String \| Network \| Database \| Tensor)` | 허용 | 객체 하나 |
| `Runtime(Map \| Closure \| Pool \| PythonObject \| PythonError)` | 거부. 내부 참조를 한 스레드에서만 센다 | 없음 |
| `List`, `Product`, `Variant` | 모든 자식이 허용될 때 허용 | 자식 포인터의 위치와 자식 노드 |

- 표는 노드 번호로 자식을 가리키므로 재귀 타입도 유한하다. 형식은 [`promote.rs`](../../../runtime/avocet-rt/src/promote.rs)에 있다.
- `avocet_promote_value(value, table)`은 작업 목록으로 값을 순회한다. 이미 원자적인 객체에서도 멈추지 않는다. 객체는 스코프가 끝나도 원자적인 채로 남고, 제자리 갱신이 스레드 전용 자식을 넣을 수 있기 때문이다.
- 참조가 둘 이상인 객체는 한 번만 방문한다. 스폰마다 캡처한 객체 수에 비례하는 시간이 든다. 문자열과 숫자 리스트는 객체 하나다.

## Interfaces and Contracts

### 런타임 신규 심볼 (`avocet-rt`)

```rust
pub type ElemDropAtFn = unsafe extern "C" fn(slot: *mut u8);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_with_drop_at(
    list: *mut u8,
    drop_at: ElemDropAtFn,
);
```

- `list`가 null이거나 RC가 0에 도달하지 않으면 아무 원소도 해제하지 않고 즉시 반환한다.
- 고정(pinned)된 리스트는 `park_pinned_object`로 보류한다.
- 마지막 참조가 해제되면 `0..l.len`의 각 슬롯 주소 `l.data.cast::<u8>().add(i * l.stride)`에 `drop_at`을 호출하고 버퍼와 리스트 헤더를 해제한 뒤 `avocet_drain_deferred(usize::MAX)`를 호출한다.

## Error Handling and Edge Cases

- **빈 튜플 `()`:** `needs_rc == false`이므로 `Trivial`로 분류해 `R1`을 유지한다.
- **미해결 `Ty::Error`:** `UnsupportedRelease`를 반환해 `E4017` 또는 선행 타입 오류와 일관되게 처리한다.
- **재귀 타입:** `Builder`의 `ids` 맵에 노드 ID를 선등록해 순환 참조 시 기존 `ReleaseId`를 반환하며 무한 재귀하지 않는다.
- **중첩 리스트의 빈 리스트·null 원소:** `avocet_list_drop_with_drop_at`은 `l.len == 0`일 때 루프를 수행하지 않으며, 각 `drop_at`은 null 슬롯을 안전하게 무시한다.

## Backend-specific Considerations

- **Cranelift (`0.1.6-w3`):** `jit_ownership.rs`의 `payload_kind`·`leaf_payload`·`native_tuple`·`list_field`, `jit_values.rs`의 `value_kind`·`drop_symbol`, `jit.rs`의 `pool_layouts` 분류가 공통 `ReleasePlan`을 소비한다. 풀은 `0.1.6-w4`부터 같은 계획으로 만든 `ValueDescriptorV1`을 Map과 공유하며 `pool_layouts`는 없어졌다.
- **MLIR/LLVM (`0.1.6-w3`):** `lower.rs`의 독립 `release_kind`를 제거하고, `ReleasePlan`에서 직접 release layout 문자열을 인코딩한다(`list_drop_with_drop_at`에 대응하는 `D(K)` 또는 `drop_at` 생성 경로를 `llvm_lower.rs`에 연결).
- **상자 접근:** MIR의 `variant_field(op, variant, index)`가 variant 번호를 전달하므로, 두 네이티브 백엔드는 `payload_offset`으로 payload를 읽고 쓴다. `(index + 1) × 8` 같은 자체 계산을 두지 않는다.
- **클로저 캡처:** 캡처마다 이 계획으로 만든 `ValueDescriptorV1`을 [클로저 환경](../codegen/function-values.md#data-structures)에 넣는다.
- **WASM:** 네이티브 함수 포인터를 쓰지 않는다. [`wasm_runtime.rs`](../../../crates/avocet-codegen-mlir/src/wasm_runtime.rs)가 계획을 정적 디스크립터로 인코딩하고 런타임 함수 하나가 해석한다([WASM 공통 메모리 관리](../codegen/wasm.md#wasm-공통-메모리-관리)). 상자의 payload 오프셋은 같은 배치 규칙을 쓴다.

## Performance Considerations

- `ReleasePlanner`는 컴파일 단위당 `Ty`별 캐시를 유지해 동일 타입의 반복 계획 도출 비용을 제거한다.
- 기존 고속 리스트 해제 함수 6종을 그대로 유지해 스칼라·문자열·일반 상자 리스트에는 간접 호출 비용이 추가되지 않는다.
- `Pool<T>`는 `0.1.6-w4`의 15회 교대 측정에서 기준(`> 3%`)을 넘어, 8바이트 원소의 빠른 경로를 `_v1` 함수 안에 두었다([측정](../../reports/benchmarks/0.1.6-w4-pool-descriptor-windows.md)).

## Testing and Verification

- `avocet-mir` 단위 테스트: `R1` (`needs_rc == false ⇔ Trivial`) 전체 대표 타입 검사, 캐시 히트 일관성, 재귀/깊이 제한, `MapValuePlan` 기존 테스트 보존
- `avocet-rt` 단위 테스트: `avocet_list_drop_with_drop_at` 정상 해제·공유 RC·빈 리스트·중첩 상자 리스트·지연 해제 재진입
- `avocet-cli` E2E 회귀(JIT·Debug·실제 LLVM Release, `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1`):
  - 튜플·enum payload의 `Duration`/`Instant`
  - enum payload·풀의 좁은 정수 옵션(`i32?`, `u8?`)·`Result`
  - 레코드 필드·enum payload의 제네릭 레코드 옵션·`Result`
  - 중첩 상자 리스트 `[[(i64, str)]]`, `[[i64?]]`, `[Map<str, i64>]`

## Implementation Status

`0.1.6-w3` 완료 (`RFC-0025` 1~2단계):
- MIR 공통 계획 및 캐시: [`crates/avocet-mir/src/release_plan.rs`](../../../crates/avocet-mir/src/release_plan.rs), Map 뷰 [`crates/avocet-mir/src/map_value.rs`](../../../crates/avocet-mir/src/map_value.rs)
- 런타임 범용 리스트 해제(Q1): `avocet_list_drop_with_drop_at` ([`runtime/avocet-rt/src/collections.rs`](../../../runtime/avocet-rt/src/collections.rs), [`core.rs`](../../../runtime/avocet-rt/src/core.rs))
- Cranelift 단일화: [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs), [`jit_values.rs`](../../../crates/avocet-codegen-cranelift/src/support/values.rs), [`jit_task.rs`](../../../crates/avocet-codegen-cranelift/src/support/task.rs), [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/places.rs)
- MLIR/LLVM 단일화: [`lower/descriptors.rs`](../../../crates/avocet-codegen-mlir/src/lower/descriptors.rs), [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)
- 검증 테스트: [`release_plan_tests.rs`](../../../crates/avocet-mir/tests/release_plan_tests.rs), [`map_value_plan_tests.rs`](../../../crates/avocet-mir/tests/map_value_plan_tests.rs), [`memory_release_plan_e2e.rs`](../../../crates/avocet-cli/tests/memory_release_plan_e2e.rs) (`AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1` 통과)

`0.1.6-w4`에서 `Pool`, `0.1.6-w5`에서 `Tuple`/`Enum`의 두 워드 payload와 클로저 캡처를 같은 계획으로 옮겼다(3~4단계). 검증: [`memory_pool_id_layout_e2e.rs`](../../../crates/avocet-cli/tests/memory_pool_id_layout_e2e.rs), [`memory_multiword_boxes_closures_e2e.rs`](../../../crates/avocet-cli/tests/memory_multiword_boxes_closures_e2e.rs).

`0.1.6-w6`에서 스코프 한정 타입의 프런트엔드 진단을 추가했다(5단계). 분류 `scoped_capability_kind`·`find_stored_scoped`는 [`release_plan.rs`](../../../crates/avocet-mir/src/release_plan.rs)에, 본문 검사는 [`scoped_storage.rs`](../../../crates/avocet-mir/src/scoped_storage.rs)에, 선언 검사는 기존 `ffi_safety.rs`·`async_lower.rs`에 있다. 검증: [`scoped_storage_tests.rs`](../../../crates/avocet-mir/tests/scoped_storage_tests.rs), `release_plan_tests`의 `front_end_storage_rule_and_release_plan_reject_the_same_types`, `memory_release_plan_e2e`의 `check_and_build_reject_stored_scoped_capabilities_in_the_front_end`.

## Known Limitations

- 없음. 스코프 한정 타입의 프런트엔드 진단(`E6010`/`E2044`)과 명세 동기화는 `0.1.6-w6`에서 완료했다.

## Related Documents

- [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md) · [ADR-0025](../../adr/0025-unified-value-storage-and-release.md)
- [ReleasePlan 아키텍처](../../architecture/release-plan.md) · [MapValuePlan 아키텍처](../../architecture/map-value-plan.md) · [ValueLayouts 아키텍처](../../architecture/value-layouts.md) · [ValueEqPlan 아키텍처](../../architecture/value-eq-plan.md)
- [범용 Map 값 저장](generic-map-value-storage.md) · [Value Layout](value-layout.md) · [지연 해제](deferred-drop.md) · [Perceus](perceus.md) · [Pool과 Handle](pool-and-handle.md)

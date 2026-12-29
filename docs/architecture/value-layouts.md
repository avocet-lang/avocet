---
title: ValueLayouts 아키텍처
id: ARCH-TYPE-002
type: architecture
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-24
related: [ARCH-SYS-001, ARCH-TYPE-001, ARCH-MEM-001, ARCH-MEM-002, ARCH-MEM-003, ARCH-COMP-002, DESIGN-MEM-006, DESIGN-CG-001, DESIGN-CG-002, ADR-0006]
---

# ValueLayouts 아키텍처

## Overview

`ValueLayouts`는 구체 타입이 **메모리에서 차지하는 바이트 배치**(크기, 정렬, 레코드·튜플 필드 오프셋, 리스트 원소 간격, 태그 상자 크기, 값 표현 분류, RC 필요 여부)를 계산하는 컴파일러 전체의 단일 기준 계층이다. 프런트엔드(`avocet-hir`)에 위치하며, MIR의 소유권·저장·해제·비교 계획과 모든 백엔드(Cranelift, LLVM, WASM) 및 JSON 코덱이 동일한 배치 결과를 소비한다.

세부 크기 표와 오프셋 계산 알고리즘은 [공통 Value Layout 설계](../design/memory/value-layout.md)(`DESIGN-MEM-006`)를 단일 원본으로 따른다.

```text
구체 타입 Ty + StructDefs (avocet-hir)
                │
                ▼
      ValueLayouts (avocet-hir)
   ├─ memory_layout(ty)       → MemoryLayout { size, align, stride }
   ├─ record_layout(ty)       → 레코드·튜플 본문 크기·정렬·필드 오프셋
   ├─ tagged_box_size(ty)     → Optional·Result 상자 크기 (16B / 24B)
   ├─ value_representation()  → Scalar / Heap / TwoWord / ZeroSized ...
   └─ needs_rc / is_niche_optional
                │
       ┌────────┼────────┬─────────────┐
       ▼        ▼        ▼             ▼
  MapValuePlan ReleasePlan  Cranelift / LLVM / WASM   JSON 스키마
```

## Components

| 구성 요소 | 책임 | 소스 위치 |
| --- | --- | --- |
| `ValueLayouts` | 구체 타입의 메모리 크기·정렬·간격, 레코드·튜플 필드 오프셋, `tagged_box_size`, `enum_box_layout`, `ValueRepresentation` 계산 | [`value_layout.rs`](../../crates/avocet-hir/src/value_layout.rs) |
| RC·Niche 판정 | `needs_rc(ty)`(참조 카운팅 필요 여부) 및 `is_niche_optional(ty)`(`Id<T>?`, `ffi.Ptr<T>?` 무상자 표현) 단일 정의 | [`value_layout.rs`](../../crates/avocet-hir/src/value_layout.rs) |
| MIR 계획 소비자 | `MapValuePlan` 및 향후 `ReleasePlan`의 각 노드에 `MemoryLayout`·`ValueRepresentation` 공급 | [`map_value.rs`](../../crates/avocet-mir/src/map_value.rs) |
| 백엔드 소비자 | Cranelift·MLIR/LLVM·WASM의 필드 접근, 튜플·레코드 슬롯, 리스트 stride, Map 스테이징 슬롯 load/store 폭 결정 | [`value_ops.rs`](../../crates/avocet-codegen-cranelift/src/value_ops.rs), [`lower/layout.rs`](../../crates/avocet-codegen-mlir/src/lower/layout.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [`wasm_emit.rs`](../../crates/avocet-codegen-mlir/src/wasm_emit.rs) |

## Dependencies

- **허용 방향:** `Concrete Type`([`ARCH-TYPE-001`](concrete-type.md)) → `ValueLayouts`(`avocet-hir`) → `avocet-mir` 계획 계층(`MapValuePlan`, `ReleasePlan`, `ValueEqPlan`) → 코드 생성 백엔드 및 런타임 ABI 기술자.
- **금지된 의존:**
  - `ValueLayouts`는 MIR CFG, Perceus, Cranelift IR, LLVM IR, WASM 인코더, 런타임 콜백 주소를 참조하지 않는다.
  - 백엔드는 튜플·레코드·태그 상자·좁은 스칼라의 크기나 오프셋을 자체 상수로 재계산하지 않는다(예: `0.1.6-w1`에서 Cranelift의 튜플 워드 확장 예외를 제거해 `record_layout`으로 통일했다). 배치가 없을 때 `순번×8`이나 필드 이름으로 추정하던 Cranelift·WASM의 경로는 `0.1.6-w5`에서 제거했다.
  - C FFI의 `c_layout` 구조체 배치(`avocet-abi`)와 WIT 컴포넌트 선형 메모리 배치는 외부 경계 규약이므로 내부 `ValueLayouts`와 분리한다.

## Data Flow

1. `avocet-hir`가 모듈·워크스페이스의 구조체 정의(`StructDef`)와 단형화된 구체 `Ty`를 `ValueLayouts`에 제공한다.
2. `ValueLayouts`는 제네릭 레코드 필드에 타입 인자를 대입한 뒤 선언 순서로 `size`, `align`, `field_offsets`, `stride`, `tagged_box_size`를 산출한다.
3. MIR은 이 결과를 `MapValuePlan`/`ReleasePlan` 노드의 불변 메타데이터로 포함하고, `needs_rc`와 `is_niche_optional`로 Perceus·FBIP·CoW 대상을 판정한다.
4. Cranelift·LLVM·WASM은 메모리 경계에서는 `ValueLayouts`의 정확한 폭(`bool` 1B, `u8`/`i8` 1B, `i32`/`f32` 4B, `Id<T>` 16B 등)으로 load/store하고, SSA 레지스터 경계에서만 백엔드 레지스터 표현으로 변환한다.

## Constraints

- **타깃·백엔드 중립성:** 같은 구체 타입과 구조체 정의는 Cranelift JIT, Cranelift AOT, LLVM Release, WASM 내부 메모리에서 동일한 크기·정렬·오프셋을 가져야 한다(혼합 Release 실행의 전제 조건).
- **메모리 표현과 레지스터 표현 분리:** 메모리에서는 선언된 폭만 읽고 써 인접 필드나 padding을 덮어쓰지 않는다.
- **책임 경계:** `ValueLayouts`는 **바이트 배치와 RC 유무**만 답한다. "어떻게 복제·해제하는가"는 `MapValuePlan`/`ReleasePlan`의 책임이고, "어떻게 동등 비교하는가"는 `ValueEqPlan`의 책임이다.
- **캐시 호환성:** `ValueLayouts` 규칙(예: 24B 태그 상자, 좁은 정수 튜플 배치)이 바뀌면 영속 오브젝트 캐시 식별자를 함께 올려 이전 오브젝트 재사용을 차단한다.

## Related Documents

- 설계·결정: [공통 Value Layout](../design/memory/value-layout.md) (`DESIGN-MEM-006`) · [ADR-0006](../adr/0006-common-value-layout.md) · [값 표현](../design/codegen/value-representation.md) · [ABI 하강](../design/codegen/abi-lowering.md)
- 관련 아키텍처: [Concrete Type 아키텍처](concrete-type.md) · [MapValuePlan 아키텍처](map-value-plan.md) · [ReleasePlan 아키텍처](release-plan.md) · [ValueEqPlan 아키텍처](value-eq-plan.md) · [메모리 관리 구조](memory-management.md)

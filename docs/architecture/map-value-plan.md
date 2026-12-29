---
title: MapValuePlan 아키텍처
id: ARCH-MEM-002
type: architecture
status: active
implementation: complete
since: v0.1.5
last-reviewed: 2026-12-24
related: [ARCH-SYS-001, ARCH-MEM-001, ARCH-RT-001, ARCH-TYPE-001, ARCH-TYPE-002, ARCH-MEM-003, DESIGN-MEM-006, DESIGN-MEM-009, ADR-0018, RFC-0008, RFC-0025]
---

# MapValuePlan 아키텍처

## Overview

`MapValuePlan`은 `v0.1.5`(LANG-7)에서 도입한 **네이티브 Map 값의 저장·소유권·지원 판정 단일 계획 계층**이다. `ValueLayouts`가 계산한 메모리 배치 위에 구체 타입의 소유권·해제 그래프(`ReleaseId`·`ReleaseNode`·`ReleaseClass`)를 구성해 `check`, Cranelift, LLVM, Runtime(`avocet_map_*_v1`)이 같은 저장 계약(`ValueDescriptorV1`)과 동일한 `E4017` 거부 사유를 공유하게 한다.

`0.1.6-w3`에서 `ReleasePlan`([`ARCH-MEM-003`](release-plan.md))을 도입할 때 `MapValuePlan`의 그래프를 버리거나 복제하지 않으며, 공통 `ReleasePlan` 위의 Map 전용 뷰/진입점으로 유지한다. 세부 불변식(`I1`~`I15`), 저장 정책(`ZeroSized`·`Inline8`·`Inline16`·`Indirect`), C ABI와 검증 결과는 [범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md)(`DESIGN-MEM-009`)를 단일 원본으로 따른다.

```text
구체 Map 값 타입 V + ValueLayouts + EnumDefs
                  │
                  ▼  avocet-mir (map_value.rs)
           MapValuePlan
    ├─ root: ReleaseId
    ├─ nodes: Vec<ReleaseNode { ty, layout, repr, release }>
    └─ 또는 UnsupportedMapValue { ty, reason }
         │
         ├──▶ check / run / build   동일 위치·구조적 사유의 E4017 판정
         ├──▶ Cranelift             MapDescriptorCache (모듈당 descriptor·callback 1벌)
         ├──▶ LLVM Release          @avocet.map.descriptor / clone / drop 상수·함수 생성
         └──▶ avocet-rt             ValueDescriptorV1 + NativeMap { descriptor, table }
```

## Components

| 구성 요소 | 책임 | 소스 위치 |
| --- | --- | --- |
| `MapValuePlanner` / `MapValuePlan` | 구체 타입의 유한 해제 그래프 생성, 재귀 순환 닫기, 깊이(128)·노드(4096) 상한 및 네이티브 해제 지원 검증 | [`map_value.rs`](../../crates/avocet-mir/src/map_value.rs) |
| Cranelift 소비·캐시 | `MapDescriptorCache`로 `(구체 타입, ABI v1)`별 `ValueDescriptorV1`·typed callback 재사용 및 공통 Map 연산 하강 | [`support/ownership.rs`](../../crates/avocet-codegen-cranelift/src/support/ownership.rs), [`map_ops.rs`](../../crates/avocet-codegen-cranelift/src/map_ops.rs) |
| LLVM 소비 | `MapValuePlan`의 크기·정렬·해제 계획으로 모듈 상수 descriptor·callback 생성 및 `avocet_map_*_v1` 하강 | [`lower/descriptors.rs`](../../crates/avocet-codegen-mlir/src/lower/descriptors.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs) |
| 런타임 저장소 | Map당 descriptor 1개, 크기·정렬 기반 `MapTable`(`ZeroSized`/`Inline8`/`Inline16`/`Indirect`), 빌린 문자열 키 조회 및 RAII `OwnedSlot` | [`values.rs`](../../runtime/avocet-rt/src/values.rs) |
| JSON 연계 | JSON 디코드 시 스키마의 `ValueLayouts`와 동일한 `ValueDescriptorV1`로 Map 생성 | [`json.rs`](../../runtime/avocet-rt/src/json.rs) |

## Dependencies

- **허용 방향:** `Concrete Type`([`ARCH-TYPE-001`](concrete-type.md)) + `ValueLayouts`([`ARCH-TYPE-002`](value-layouts.md)) → `MapValuePlan`(`avocet-mir`) → `check`·Cranelift·LLVM → `avocet-rt`(`ValueDescriptorV1`, `avocet_map_*_v1`).
- **금지된 의존:**
  - `MapValuePlan`은 백엔드 IR, 심볼 이름, 함수 포인터 주소를 포함하지 않는다.
  - 런타임 `NativeMap`은 Avocet의 `Ty`를 알지 못하며 오직 `ValueDescriptorV1`(크기, 정렬, `clone_into`, `drop_at`)로만 값을 다룬다.
  - Map 전용 예외로 언어 공통 값 표현의 제한(다중 워드 enum payload 등)을 우회하지 않는다.
  - `ValueEqPlan`([`ARCH-COMP-002`](value-eq-plan.md))의 Map 동등 비교는 런타임의 빌린 순회/조회 primitive(`avocet_map_iter_*_v1`, `avocet_map_lookup_borrowed_v1`)만 소비하며 `MapValuePlan`과 책임을 섞지 않는다.

## Data Flow

1. **계획 수립(MIR):** `MapValuePlanner::plan`이 구체 값 타입 `V`에 대해 `ValueLayouts`와 `HirEnum`을 순회해 유한 `ReleaseNode` 그래프를 만들거나, 미지원 사유(`UnsupportedMapValue`)를 반환한다.
2. **지원 판정(`check`·`run`·`build`):** 계획 수립에 실패하면 코드 생성 전 동일한 source span과 구조적 사유로 `E4017`을 보고한다.
3. **Descriptor 실체화(Cranelift·LLVM):** trivial 타입은 `clone_into = null`, `drop_at = null`을 사용하고, 관리 타입은 그래프를 따라 모듈당 1벌의 typed clone/drop callback과 `ValueDescriptorV1`을 생성한다.
4. **혼합 실행 경계:** Map은 생성한 백엔드의 callback을 내장한 채 함수·모듈·패키지 경계를 넘으며, 소비 백엔드는 `ValueLayouts`의 `(size, align)`에 맞춰 스택 스테이징 슬롯으로 값을 주고받는다.

## Constraints

- **백엔드 동등성:** 동일 구체 타입에 대해 Cranelift, LLVM, JSON이 생성하는 `(size, align, clone 유무, drop 유무)`는 항상 같아야 한다.
- **소유권 경계 보존:** 빌린 조회(`contains`, `lookup_borrowed`, 순회, 동등 비교)는 복제·RC·임시 키 할당 0회, `remove`는 raw move(추가 복제 0회), COW 실패·OOM 시 소비 입력과 부분 상태를 누수 없이 정리한다.
- **WASM 분리:** `wasm32-wasip2`는 네이티브 함수 포인터 기반 `ValueDescriptorV1`을 쓰지 않는다. 같은 `ValueLayouts` 크기와 `ReleasePlan`에서 만든 정적 디스크립터로 값을 저장하고 해제한다([WASM Map](../design/codegen/wasm.md#wasm-map)).
- **`ReleasePlan`과의 단일 소스:** `0.1.6-w3` 이후에도 `MapValuePlan`은 별도 복사본이 아니라 공통 `ReleasePlan`의 Map 전용 뷰로 동작해 두 계층의 불일치를 원천 차단한다.

## Related Documents

- 설계·RFC·ADR: [범용 Map 값 저장](../design/memory/generic-map-value-storage.md) (`DESIGN-MEM-009`) · [RFC-0008](../rfcs/0008-generic-map-value-storage.md) · [ADR-0018](../adr/0018-generic-map-value-storage.md) · [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)
- 관련 아키텍처: [Concrete Type 아키텍처](concrete-type.md) · [ValueLayouts 아키텍처](value-layouts.md) · [ReleasePlan 아키텍처](release-plan.md) · [메모리 관리 구조](memory-management.md) · [런타임 구조](runtime.md)

---
title: ReleasePlan 아키텍처
id: ARCH-MEM-003
type: architecture
status: active
implementation: partial
since: v0.1.6
last-reviewed: 2026-12-24
related: [ARCH-SYS-001, ARCH-MEM-001, ARCH-RT-001, ARCH-TYPE-001, ARCH-TYPE-002, ARCH-MEM-002, ARCH-COMP-002, ADR-0025, DESIGN-MEM-002, DESIGN-MEM-006, DESIGN-MEM-007, DESIGN-MEM-009, DESIGN-MEM-011, DESIGN-CG-001, RFC-0025]
---

# ReleasePlan 아키텍처

## Overview

`ReleasePlan`은 [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)에 따라 네이티브 컴파일러 전체에서 **"구체 타입 하나를 어떻게 저장하고 해제하는가"** 를 한 번만 도출하기 위한 **위치 중립 공통 저장·해제 계획 계층**이다.

`v0.1.5`에서 Map 값 저장에 먼저 도입·검증한 [`MapValuePlan`](map-value-plan.md)([`avocet-mir/src/map_value.rs`](../../crates/avocet-mir/src/map_value.rs))의 유한 해제 그래프(`ReleaseId`·`ReleaseNode`·`ReleaseClass`)를 별도로 중복 구현하지 않고 전 네이티브 위치(지역·매개변수·반환·레코드 필드·튜플·enum payload·옵션·`Result`·리스트·맵·풀·클로저 캡처)의 공통 계획으로 승격하는 것이 핵심이다.

```text
구체 타입 Ty + ValueLayouts (ARCH-TYPE-002) + EnumDefs
                        │
                        ▼  avocet-mir: ReleasePlanner (모듈 단위 Ty 캐시)
                   ReleasePlan
        (기존 map_value.rs 그래프 승격 — 위치 비의존)
       ┌────────────────┼────────────────────┐
       ▼                ▼                    ▼
  MapValuePlan      Cranelift           MLIR / LLVM
  (Map 전용 뷰)   잔여 비-Map 분류 대체   release_kind 대체
       │                │                    │
       └────────┬───────┴────────────────────┘
                ▼
     avocet-rt: ValueDescriptorV1 (Map · Pool · Closure)
                기존 리스트 해제 ABI 유지 + List(List(Box)) 해소
```

## Components

| 구성 요소 | 책임 | 현재/목표 위치 |
| --- | --- | --- |
| `ReleasePlanner` / `ReleasePlan` | 구체 타입별 `(layout, repr, release)` 유한 그래프 도출·캐시 및 구조적 거부 사유 반환 (`MapValuePlan`과 단일 소스) | `avocet-mir` ([`map_value.rs`](../../crates/avocet-mir/src/map_value.rs) 승격) |
| `MapValuePlan` 뷰 | `ReleasePlan`에 Map 키 제약과 Map 지원 판정만 얹는 얇은 뷰(`DESIGN-MEM-009` 불변식 보존) | [`map_value.rs`](../../crates/avocet-mir/src/map_value.rs) |
| Cranelift 비-Map 소비자 | 기존 분산 분류(`payload_kind`, `leaf_payload`, `native_tuple`, `list_field`, `value_kind`, `drop_symbol`, `pool_layouts`)를 `ReleasePlan` 소비로 통합 | [`support/ownership.rs`](../../crates/avocet-codegen-cranelift/src/support/ownership.rs), [`support/values.rs`](../../crates/avocet-codegen-cranelift/src/support/values.rs), [`cfg/places.rs`](../../crates/avocet-codegen-cranelift/src/cfg/places.rs) |
| LLVM 소비자 | 독립 문자열 분류기(`release_kind`, `release_layout`)를 `ReleasePlan` 직접 소비로 전환 | [`lower/descriptors.rs`](../../crates/avocet-codegen-mlir/src/lower/descriptors.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs) |
| 런타임 저장소 (`ValueDescriptorV1`) | Map(`0.1.5` 완료)에 이어 `Pool`(`0.1.6-w4` 완료)과 `Closure` 캡처(`0.1.6-w5` 완료)를 동일 descriptor ABI로 통합, 리스트는 기존 ABI 유지 | [`values.rs`](../../runtime/avocet-rt/src/values.rs), [`arena.rs`](../../runtime/avocet-rt/src/arena.rs) |
| 프런트엔드 스코프 경계 검사 | `ffi.View<T>?`, `ffi.PinGuard<T>?`, `TaskHandle<T>?` 등 스코프 한정 타입의 상자·컨테이너·제네릭 값 저장을 언어 규칙으로 거부(`E6010`/`E2044`, 단형화 뒤 재검사 포함)하고, `ReleasePlan`이 같은 분류(`scoped_capability_kind`)로 독립적으로 다시 거부(`0.1.6-w6` 완료) | `avocet-mir` MIR 프런트엔드 패스([`scoped_storage.rs`](../../crates/avocet-mir/src/scoped_storage.rs), [`ffi_safety.rs`](../../crates/avocet-mir/src/ffi_safety.rs), [`async_lower.rs`](../../crates/avocet-mir/src/async_lower.rs)) |

## Dependencies

- **허용 방향:** `Concrete Type`([`ARCH-TYPE-001`](concrete-type.md)) + `ValueLayouts`([`ARCH-TYPE-002`](value-layouts.md)) → `ReleasePlan`(`avocet-mir`) → `MapValuePlan` 뷰 · `check` 지원 판정 · Cranelift · LLVM → `avocet-rt`.
- **직교 경계:**
  - `ValueLayouts`는 바이트 배치만 계산하고 해제 알고리즘을 갖지 않는다.
  - `ValueEqPlan`([`ARCH-COMP-002`](value-eq-plan.md))은 동등 비교 의미와 MIR 비교 함수 생성을 담당하며, `ReleasePlan`과 독립된 그래프를 유지한다(예: 함수 값은 `ReleasePlan`에서 `Runtime(Closure)`로 저장·해제 가능하지만 `ValueEqPlan`에서는 비교 불가 `E4001`이다).
- **금지된 의존:**
  - `ReleasePlan` 도출은 값이 놓이는 위치(필드/튜플/맵/풀/클로저)를 입력으로 받지 않는다. 위치가 추가로 검사하는 것은 슬롯 폭(`ValueLayouts` 크기·정렬)과 컨테이너 고유 제약(Map 키 등)뿐이다.
  - 백엔드가 `ReleasePlan`의 거부 사유를 무시하거나 "해제 없음(`Trivial`)"으로 대체하는 폴백을 금지한다.

## Data Flow

1. **구체 타입 계획 도출(MIR):** 모듈 단위 캐시에서 `ReleasePlanner::plan(ty)`를 호출해 `Trivial`, `Runtime(f)`, `Box(Product/Variant)`, `List(child)` 그래프 또는 구조적 거부 사유를 얻는다.
2. **단일 지원 판정(`check`·`run`·`build`):** 계획 도출 실패 또는 위치별 슬롯 제약 위반은 코드 생성 전에 일관된 `E4017`로 진단한다(스코프 한정 타입은 프런트엔드 진단 선행).
3. **백엔드 코드 생성(Cranelift·LLVM):** Perceus `dup`/`drop`, 힙 상자 child scanner, 지연 해제(`deferred-drop`) 등록, `ValueDescriptorV1` 생성(`Map`·`Pool`·`Closure`)이 모두 같은 `ReleasePlan` 노드를 소비한다.
4. **런타임 해제:** 마지막 참조 해제 시 descriptor의 `drop_at` 또는 생성된 scanner가 자식을 지연 해제 목록에 넣어 비재귀적으로 정리한다.

## Constraints

- **`needs_rc` 동치 불변식:** 도출에 성공한 모든 구체 타입에서 `ReleasePlan`이 `Trivial`인 것은 `avocet_hir::needs_rc(ty) == false`인 것과 정확히 동치여야 한다.
- **위치 독립성:** 같은 구체 타입은 레코드 필드, 튜플, enum payload, 리스트, 맵, 풀, 클로저 어디에 놓이든 같은 해제 계획을 사용한다.
- **단계적 이관(`0.1.6-w3`~`w6`):** `0.1.5`에서 완료된 Map v1 ABI와 24B `Optional`/`Result` 상자는 유지한 채, `w3`(완료: `RFC-0025`·`ADR-0025` 승인, 공통 [`release_plan.rs`](../../crates/avocet-mir/src/release_plan.rs) 승격, Cranelift·LLVM 비-Map 분류 단일화, `avocet_list_drop_with_drop_at`) → `w4`(완료: `Pool` descriptor) → `w5`(완료: `Tuple`/`Enum` 다중 워드·`Closure` descriptor) → `w6`(완료: 스코프 한정 타입 프런트엔드 진단) 순으로 단계별 검증하며 이관한다.
- **동시성 정책 분리(`ADR-0025` Q3):** `jit_task::promotable`과 `promote_capture`는 공통 `ReleasePlan` 그래프를 재사용하되, 해제 가능성과 태스크 캡처 가능성을 분리해 별도 동시성 정책으로 검사한다.

## Related Documents

- RFC·일정: [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md) · [0.1.6 주간 일정](../roadmap/schedule-0.1.6.md#016-w3--rfc-0025-승인-및-공통-releaseplan-단일화-12단계)
- 관련 설계: [Perceus](../design/memory/perceus.md) · [지연 해제](../design/memory/deferred-drop.md) · [범용 Map 값 저장](../design/memory/generic-map-value-storage.md) · [풀과 핸들](../design/memory/pool-and-handle.md) · [공통 Value Layout](../design/memory/value-layout.md)
- 관련 아키텍처: [Concrete Type 아키텍처](concrete-type.md) · [ValueLayouts 아키텍처](value-layouts.md) · [MapValuePlan 아키텍처](map-value-plan.md) · [ValueEqPlan 아키텍처](value-eq-plan.md) · [메모리 관리 구조](memory-management.md)

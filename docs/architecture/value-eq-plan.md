---
title: ValueEqPlan 아키텍처
id: ARCH-COMP-002
type: architecture
status: active
implementation: partial
since: v0.1.4
last-reviewed: 2026-12-25
related: [ARCH-SYS-001, ARCH-COMP-001, ARCH-TYPE-001, ARCH-TYPE-002, ARCH-MEM-003, DESIGN-MIR-004, DESIGN-FE-003, DESIGN-MEM-007, DESIGN-CG-004, ADR-0021, ADR-0024, RFC-0019, RFC-0023]
---

# ValueEqPlan 아키텍처

## Overview

`ValueEqPlan`은 구체 타입의 구조적 동등 비교(`==`, `!=`) 의미론과 비교 가능성 판정을 하나로 기술하고, 이를 MIR 단계에서 **구체 타입별 일반 비교 함수(`__eq$<mangle(T)>$<hash>`)** 로 하강하는 아키텍처다. 백엔드마다 구조 비교 알고리즘을 중복 구현하는 대신, MIR이 `ValueEqPlan`을 한 번만 재귀 합성해 일반 MIR 함수로 생성하고 Cranelift·LLVM·WASM은 기존 필드·인덱스·패턴·호출 코드 생성을 그대로 재사용한다.

세부 plan 노드 형태와 비교 의미는 [ValueEqPlan 설계](../design/mir/value-equality-plan.md)(`DESIGN-MIR-004`), 비교 함수 생성과 재귀 Record 반복 하강은 [구조적 동등 비교 lowering 설계](../design/frontend/structural-equality-lowering.md)(`DESIGN-FE-003`)를 단일 원본으로 따른다.

```text
HIR (avocet-hir)
  ├─ 양쪽 피연산자 타입 통합 · none 비교 대칭 · Result 반쪽 추론
  ├─ 제네릭 본문: ValueEqRequirement 보존 (단형화 시 검증)
  └─ 구체 타입: ValueEqPlan 생성 · 비교 불가 시 E4001 (구성 경로 포함)
        │
        ▼  MIR 단형화 + value_eq_glue (avocet-mir)
  구체 타입별 비교 함수 fn __eq$T$<hash>(a: T, b: T) -> bool
        │
        ▼  CFG builder
  primitive/none 비교 → Binary(Eq|Ne) / avocet.none_eq
  구조 비교           → Call(__eq$T$<hash>, [a, b]) (+ Not)
        │
        ▼  백엔드 (비교 전용 알고리즘 없음; Map 순회·scalar leaf만 primitive)
  Cranelift JIT/AOT · LLVM Release · WASM (wasm32-wasip2)
```

## Components

| 구성 요소 | 책임 | 소스 위치 |
| --- | --- | --- |
| `ValueEqPlan` · `ValueEqRequirement` | 비교 가능성 판정(`ScalarEq`, `IdentityEq`, `RecordEq`, `TupleEq`, `VariantEq`, `SequenceEq`, `MapEq`), 재귀 순환 닫기, 비교 불가 구성 요소 경로 `E4001` 생성 | [`value_eq.rs`](../../crates/avocet-hir/src/value_eq.rs), [`lower.rs`](../../crates/avocet-hir/src/lower.rs) |
| MIR 비교 함수 생성기 (`value_eq_glue`) | 단형화 이후 본문·계약식의 concrete `ValueEqPlan`을 수집해 구체 타입당 1개의 borrowed MIR 비교 함수 생성(직접 재귀 Record는 반복문/work stack으로 하강) | [`value_eq_glue.rs`](../../crates/avocet-mir/src/value_eq_glue.rs), [`lib.rs`](../../crates/avocet-mir/src/lib.rs) |
| CFG·계약 비교 호출 | `has_primitive_equality`가 아닌 비교를 `__eq$...` 호출로 치환, `x == none`/`none == x`는 태그만 읽는 경로로 유지 | [`cfg_builder.rs`](../../crates/avocet-mir/src/cfg_builder.rs), [`jit_contracts.rs`](../../crates/avocet-codegen-cranelift/src/jit_contracts.rs) |
| 백엔드 최소 primitive | scalar IEEE 비교, `avocet_str_eq`, 2-word `Id<T>` 비교, `avocet.none_eq`, Map 빌린 순회/조회(`avocet.map_eq`)만 타깃별 방출 | [`jit.rs`](../../crates/avocet-codegen-cranelift/src/jit.rs), [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [`wasm_emit.rs`](../../crates/avocet-codegen-mlir/src/wasm_emit.rs) |

## Dependencies

- **허용 방향:** `Concrete Type`([`ARCH-TYPE-001`](concrete-type.md)) → HIR `ValueEqPlan` / `ValueEqRequirement` → MIR 단형화·`value_eq_glue` → 일반 CFG lowering → 백엔드(`Cranelift`, `LLVM`, `WASM`).
- **직교 경계:**
  - `ValueLayouts`([`ARCH-TYPE-002`](value-layouts.md))와 `ReleasePlan`([`ARCH-MEM-003`](release-plan.md))은 **저장·메모리 해제**를 다루고, `ValueEqPlan`은 **관찰 가능한 값 동등성**만 다룬다. 비교 함수는 레이아웃 오프셋이나 stride를 직접 계산하지 않고 기존 MIR 필드·인덱스·패턴 접근에 위임한다.
  - `Id<T>` 비교(`IdentityEq`)는 [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)의 2-word 논리 핸들 identity 계약을 전제한다(`0.1.6-w2` 구현 완료).
- **금지된 의존:**
  - CFG 이후 단계에 span-keyed plan table이나 plan JSON 직렬화를 두지 않는다(ADR-0024로 제거).
  - 백엔드에 복합 타입별 별도 구조 비교 emitter를 추가하지 않는다.
  - 반사성이 증명되지 않은 타입(IEEE `NaN` 포함 가능)에 대해 주소 단축이나 `memcmp`를 수행하지 않는다.

## Data Flow

1. **프런트엔드 판정(HIR):** `==`·`!=` 식에서 양쪽 피연산자 타입을 통합하고(`none == x` 대칭, `Result` 양쪽 추론), 구체 타입이면 즉시 `ValueEqPlan`을 검증하고 제네릭이면 `ValueEqRequirement`를 기록한다.
2. **단형화 및 비교 함수 생성(MIR):** 제네릭 인스턴스화 후 모든 `ValueEqRequirement`를 concrete `ValueEqPlan`으로 확정하고, `run_value_eq_glue_pass`가 필요한 concrete 타입의 `__eq$T$<hash>` 함수를 결정적 이름으로 생성한다.
3. **소유권·최적화(Perceus):** 비교 함수의 두 매개변수와 순회 커서는 모두 borrowed이므로 일반 비교에서 `dup`/`drop`, 복제, COW 분리가 삽입되지 않는다(다중 재귀 Record 비교는 borrowed 참조를 담는 work stack 객체 하나만 할당한다. [DESIGN-FE-003](../design/frontend/structural-equality-lowering.md#known-limitations) 참조).
4. **백엔드 하강 및 캐시:** 각 백엔드는 비교 함수를 일반 함수로 컴파일하며(LLVM은 `define internal` + `inlinehint`/`alwaysinline`), 결정적 이름과 본문 지문으로 영속 오브젝트 캐시에서 함수 단위로 재사용된다.

## Constraints

- **평가 순서 및 단락:** 피연산자는 호출자에서 좌→우로 각 한 번 평가하며, 비교 함수는 선언·인덱스 순서로 활성 payload만 읽고 첫 불일치에서 즉시 `false`를 반환한다.
- **비활성 메모리 비관찰:** padding 바이트, 비활성 variant payload, 힙 주소는 비교 결과에 영향을 주지 않는다.
- **재귀 깊이 독립성:** 직접 재귀 Record(`T?` 필드) 비교 함수는 자기 재귀 호출 없이 반복문으로 순회해 native 스택 깊이에 비례하지 않는다.
- **진단 구분:** 언어 의미상 비교 불가 타입(함수 값, 상호 재귀 등)은 `E4001`, 타깃 primitive 미지원(WASM Map 비교)은 비교 위치의 `E4017`로 구분한다.

## Related Documents

- 설계·RFC·ADR: [ValueEqPlan 설계](../design/mir/value-equality-plan.md) (`DESIGN-MIR-004`) · [구조적 동등 비교 lowering 설계](../design/frontend/structural-equality-lowering.md) (`DESIGN-FE-003`) · [RFC-0019](../rfcs/0019-structural-value-comparison.md) · [ADR-0021](../adr/0021-structural-value-equality.md) · [ADR-0024](../adr/0024-structural-equality-functions.md)
- 관련 아키텍처: [시스템 전체 구조](system-overview.md) · [컴파일러 구조](compiler.md) · [Concrete Type 아키텍처](concrete-type.md) · [ValueLayouts 아키텍처](value-layouts.md) · [ReleasePlan 아키텍처](release-plan.md)

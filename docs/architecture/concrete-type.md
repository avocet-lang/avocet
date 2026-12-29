---
title: Concrete Type 아키텍처
id: ARCH-TYPE-001
type: architecture
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-24
related: [ARCH-SYS-001, ARCH-COMP-001, ARCH-TYPE-002, ARCH-MEM-002, ARCH-MEM-003, ARCH-COMP-002, DESIGN-FE-001, DESIGN-MIR-001, DESIGN-CG-002]
---

# Concrete Type 아키텍처

## Overview

Avocet의 모든 하위 공통 계획(`ValueLayouts`, `MapValuePlan`, `ReleasePlan`, `ValueEqPlan`)은 제네릭 타입 매개변수가 남지 않은 **Concrete Type(구체 타입)** 을 공통 입력 계약으로 삼는다. 프런트엔드(HIR)는 다형 정의와 제네릭 본문을 검사·보존하고, MIR 단형화 단계에서 실제 타입 인자가 대입된 구체 타입 집합을 닫은 뒤에만 레이아웃·소유권·해제·동등 비교·코드 생성이 실행된다.

```text
다형 소스 (struct Box<T>, enum Maybe<T>, fn f<T>, impl<T>)
        │
        ▼  HIR (avocet-hir)
  양방향 타입 추론 · 트레이트 제약 검증 · 제네릭 본문/요구 보존
        │
        ▼  MIR 단형화 (avocet-mir: monomorph · cross_module)
  구체 타입 Ty 확정 (미구체화 타입 매개변수 0개)
        │
        ├──▶ ValueLayouts (ARCH-TYPE-002)   메모리 크기·정렬·오프셋·표현
        ├──▶ MapValuePlan (ARCH-MEM-002)    Map 저장·소유권·descriptor
        ├──▶ ReleasePlan  (ARCH-MEM-003)    전 네이티브 위치 공통 저장·해제
        └──▶ ValueEqPlan  (ARCH-COMP-002)   구조적 동등 비교 의미·비교 함수
```

## Components

| 구성 요소 | 책임 | 소스 위치 |
| --- | --- | --- |
| 타입 표현 (`Ty`) | 원시 타입, 컬렉션, `Optional`/`Result`, 튜플, `Named { name, args }`, 함수 값, `Error` 표현과 치환(`substitute`) | [`ty.rs`](../../crates/avocet-hir/src/ty.rs) |
| 타입 추론·검사 | 인자·기대 타입 양방향 추론, 제네릭 타입 인자 확정, 트레이트 제약 검증, `Ty::Error` 전파 차단 | [`infer.rs`](../../crates/avocet-hir/src/infer.rs), [`lower.rs`](../../crates/avocet-hir/src/lower.rs) |
| 모듈 내 단형화 | 호출 지점의 구체 타입 인자를 수집해 함수·메서드·요구(`ValueEqRequirement` 등) 인스턴스를 생성하고 CFG 재생성 | [`monomorph.rs`](../../crates/avocet-mir/src/monomorph.rs) |
| 모듈 간 인스턴스 조율 | 호출 모듈의 인스턴스 요청을 정의 모듈로 전달해 동일 정의·동일 타입 인자를 단일 인스턴스로 생성 | [`cross_module.rs`](../../crates/avocet-mir/src/cross_module.rs), [`main.rs`](../../crates/avocet-cli/src/main.rs) |
| 백엔드 경계 구체화 | MIR CFG의 제네릭 레코드·컬렉션·함수 값 내부 타입을 백엔드 메타데이터와 동기화 | [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/support/ownership.rs), [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs) |

## Dependencies

- **허용 방향:** `avocet-hir` (`Ty`, 추론·제약) → `avocet-mir` (단형화, 구체 타입 확정) → 공통 계획(`ValueLayouts`, `MapValuePlan`, `ReleasePlan`, `ValueEqPlan`) → 백엔드(`avocet-codegen-cranelift`, `avocet-codegen-mlir`).
- **금지된 의존:**
  - `avocet-hir`는 백엔드 ABI나 런타임 콜백을 알지 못한다.
  - 백엔드와 런타임은 미치환 제네릭 타입 매개변수(`T`)를 해석하지 않는다.
  - 런타임(`avocet-rt`)은 컴파일러의 Rust `Ty` 객체를 직접 노출하거나 런타임 리플렉션으로 타입을 복원하지 않는다.

## Data Flow

1. **선언과 템플릿 검사(HIR):** 제네릭 `struct`/`enum`/`fn`/`impl`은 템플릿으로 타입 검사되며, 구체 타입이 필요한 요구(예: `ValueEqRequirement`, Map/컨테이너 제약)는 span과 함께 보존한다.
2. **타입 인자 확정:** 명시적 타입 인자, 호출 인자, 기대 타입(바인딩·반환·필드·분기·기본값)으로 타입 매개변수를 바인딩한다. 끝까지 바인딩되지 않거나 충돌하면 `E4001`로 중단한다.
3. **단형화(MIR):** 진입점·공개 심볼·테스트·교차 모듈 요청에서 도달 가능한 모든 제네릭 호출을 구체 타입 인자로 치환해 구체 함수·구체 필드 타입·구체 계획을 만든다.
4. **계획 소비 및 증분 캐시:** 확정된 구체 타입 문자열과 구조가 `ValueLayouts`, `MapValuePlan`, `ReleasePlan`, `ValueEqPlan`과 증분 캐시 키의 입력이 된다.

## Constraints

- **단형화 이후 비구체 타입 금지:** MIR 단형화 이후 코드 생성 단계에 도달하는 모든 값·필드·컨테이너 원소 타입은 구체 타입이어야 하며, 미구체화 타입이나 `Ty::Error`가 백엔드로 누수되면 안 된다.
- **결정적 타입 식별:** 같은 정의와 같은 구체 타입 인자는 모듈·빌드·백엔드와 무관하게 같은 구조와 식별자를 갖는다.
- **재귀 유한성:** 자기 참조 레코드·열거형은 구체 타입 식별자 기준으로 순환을 닫으며, 다형 재귀로 무한히 새 구체 타입을 만드는 확장은 정적 상한에서 거부한다.
- **단일 계획 입력:** 하위 4개 계획 계층은 각자 독립된 타입 치환 규칙을 재구현하지 않고 단형화된 `Ty`를 그대로 소비한다.

## Related Documents

- 설계: [제네릭과 타입 추론](../design/frontend/generics-and-type-inference.md) · [최적화 파이프라인](../design/mir/optimization-pipeline.md) · [ABI 하강](../design/codegen/abi-lowering.md)
- 관련 아키텍처: [시스템 전체 구조](system-overview.md) · [컴파일러 구조](compiler.md) · [ValueLayouts 아키텍처](value-layouts.md) · [MapValuePlan 아키텍처](map-value-plan.md) · [ReleasePlan 아키텍처](release-plan.md) · [ValueEqPlan 아키텍처](value-eq-plan.md)

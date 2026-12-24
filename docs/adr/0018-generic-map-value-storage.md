---
title: Map 값은 공통 descriptor와 typed 소유권 계약으로 저장한다
id: ADR-0018
type: adr
status: active
implementation: complete
since: v0.1.5
last-reviewed: 2026-12-24
related: [RFC-0008, DESIGN-MEM-009, DESIGN-MEM-006, DESIGN-CG-001, DESIGN-CG-002]
---

# ADR-0018 — Map 값은 공통 descriptor와 typed 소유권 계약으로 저장한다

## Context

현재 네이티브 Map은 `ValueKind`와 한 워드 슬롯에 기대어 값을 복제·해제한다. 이 방식은 복합 값과 다중 워드 값을 저장하지 못하고, Map ABI도 한 워드 carrier로 제한한다. 타입별 `ValueKind`를 늘리면 중첩 조합마다 분기가 늘며 저장 폭과 소유권 계약은 해결되지 않는다.

Avocet은 공통 Value Layout과 MVS/Perceus 소유권을 백엔드 간 일관되게 적용한다. 저장소별로 타입 의미를 다시 분류하지 않고, 구체화된 타입 레이아웃과 typed 값 연산을 공통 계약으로 공유할 필요가 있다.

## Decision

[RFC-0008](../rfcs/0008-generic-map-value-storage.md)을 승인한다. HIR Value Layout과 MIR 소유권 연산에서 구체화한 공통 ValueDescriptor를 도입하고, Map은 첫 소비자로 사용한다. descriptor는 타입별 레이아웃 및 `clone_into`, `move_into`, `drop_at` 연산을 기술하며, 슬롯별 초기화 상태는 MIR 제어 흐름과 저장소가 관리한다. Map 엔트리는 이 계약으로 저장하고, 키 중복·런타임 실패·호출 수명에서 소유권을 단일하게 정리한다.

v1 descriptor는 ABI 버전, 예약 플래그, 저장 표현 크기·정렬, 선택적 typed clone/drop callback을 제공한다. 이동은 callback 없는 raw move로 정의하고 초기화 상태 전이를 따른다. Map 저장 정책은 ZeroSized, Inline8, Inline16, Indirect로 크기와 정렬에서 선택하며 슬롯 크기를 ABI에 고정하지 않는다. 소비형 호출은 진입 후 callee가 소유권을 맡고 복구 가능한 내부 실패에서도 입력 및 부분 상태를 정리한다. descriptor와 연관 코드는 프로그램 또는 JIT 세션 수명 동안 유지한다. WASM은 같은 계약을 정적 dispatch로 구현한다.

## Alternatives

- `ValueKind`에 Optional·레코드 조합별 variant를 추가하면 중첩 조합마다 분기가 늘고 다중 워드·정렬·정확한 해제를 일반화하지 못한다.
- 모든 값을 Map별 힙 박스로 감싸면 구현은 단순하지만 스칼라에도 추가 할당과 간접 접근 비용을 부과한다.
- 타입별 HashMap 전체를 각 백엔드에서 단형화하면 별도 런타임 저장 ABI는 줄지만 백엔드 중복과 코드 크기가 늘어난다.
- Map에 한정한 descriptor를 만들면 초기 범위는 좁아지나 List·Pool·Closure 등 저장소와 계약을 중복하게 된다.

## Consequences

Map의 저장 폭, 복제, 이동, 재배치, 해제가 공통 값 계약을 따른다. Cranelift와 LLVM은 동일한 논리 ABI를 사용하고 WASM은 같은 추상 계약을 타깃 방식으로 구현한다. 스칼라별 추가 힙 박싱은 요구하지 않는다.

플랫폼별 호출 규약, descriptor 등록·캐시 구현, callback 재진입과 deferred drop 연결은 구현 검증에서 확인한다. 성능 측정에서 Inline16/Indirect 비용이 허용 기준을 넘으면 저장 정책 변경을 새 ADR로 결정한다. 공개 지원 범위와 명세 상태는 구현 및 백엔드 검증을 마친 뒤 갱신한다.

## Related Documents

[RFC-0008 — 범용 Map 값 저장과 복합 자료형의 소유권 관리](../rfcs/0008-generic-map-value-storage.md) · [범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md) · [0.1.5 일정](../roadmap/schedule-0.1.5.md) · [v0.1.5 릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md) · [메모리 안전성 감사 (0.1.5-w9)](../reports/memory-audits/0.1.5-w9-map-memory-safety.md) · [Linux PERF-5](../reports/benchmarks/0.1.5-w9-map-perf5-linux.md) · [Windows PERF-5](../reports/benchmarks/0.1.5-w8-map-perf5-windows.md)

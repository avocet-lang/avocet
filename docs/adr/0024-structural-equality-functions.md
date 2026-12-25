---
title: 구조적 동등 비교는 concrete 타입별 MIR 비교 함수로 구현한다
id: ADR-0024
type: adr
status: active
implementation: complete
since: v0.1.7
last-reviewed: 2026-12-25
related: [ADR-0021, RFC-0019, DESIGN-FE-003, DESIGN-MIR-004, ADR-0023]
---

# ADR-0024: 구조적 동등 비교는 concrete 타입별 MIR 비교 함수로 구현한다

## Context

[ADR-0021](0021-structural-value-equality.md)은 모든 backend가 concrete `ValueEqPlan`을 따르도록 정했다. 첫 구현은 Cranelift, LLVM, WASM 코드 생성기가 plan을 각자 해석했다. 그래서 다음 문제가 생겼다.

- 중첩 조합마다 5~8개 파일을 고쳐야 했다.
- plan은 span을 key로 한 표와 JSON 속성으로 전달됐다.
- plan이 없는 위치의 타입 기반 경로가 Record payload를 주소로 비교해 Cranelift와 LLVM의 결과가 달랐다.
- RFC상 비교 가능한 타입을 `E4001`로 거부했다.

진단과 대안 비교는 [DESIGN-FE-003](../design/frontend/structural-equality-lowering.md)에 있다.

## Decision

- 비교 알고리즘은 MIR이 한 번 만든다. 단형화 뒤 concrete 타입마다 비교 함수 `__eq$<타입>$<hash>`를 일반 MIR 함수로 생성하고, 구조 비교 위치는 그 함수의 호출이 된다.
- backend는 일반 함수 코드 생성만 한다. backend 전용 처리는 primitive 비교, Map 순회·borrowed lookup, `x == none`의 tag 판정에 한정한다.
- 언어가 지원하는 재귀 Record는 반복문과 명시적 work stack으로 비교해 native stack이 값 깊이에 비례하지 않게 한다.
- 특수화는 범용 경로를 먼저 완성한 뒤 측정 근거가 있을 때만 한다.

## Alternatives

- **backend별 plan 소비(기존):** 조합마다 세 backend와 지원 판정을 함께 고쳐야 해 수렴하지 않는다.
- **runtime plan interpreter:** 동적 dispatch와 metadata 비용이 들고, LLVM이 비교를 최적화할 수 없다.
- **비교 위치마다 inline 전개:** 재귀 타입을 표현할 수 없고 코드 크기가 비교 위치 수에 비례한다.

## Consequences

- 새 중첩 조합에 코드를 추가하지 않는다. `[S?]`, `S??`, List field Record와 직접 재귀 Record가 비교 가능해졌다.
- 비교 함수는 영속 객체 캐시([ADR-0023](0023-persistent-object-cache.md))에서 일반 함수처럼 재사용된다. 이름이 타입만으로 정해지므로 결정적이다.
- Cranelift는 호출을 inline하지 않는다. 그래서 primitive part만 가진 작은 Record/Tuple은 호출자 안에 펼치고, List index를 inline load로 바꿨다. 측정은 DESIGN-FE-003에 있다.
- 여러 재귀 field를 가진 Record의 work stack은 비교마다 객체 하나를 할당한다. 원소가 borrowed 참조이므로 RC 변경은 없다. WASM의 Map 비교는 `0.1.7-w11`에서 추가했다. 남은 한계는 DESIGN-FE-003의 Known Limitations에 있고, Linux x86-64 전체 백엔드 통합·ASAN·성능 검증 결과는 [0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md)에 있다.

## Related Documents

[ADR-0021](0021-structural-value-equality.md) · [RFC-0019](../rfcs/0019-structural-value-comparison.md) · [DESIGN-FE-003](../design/frontend/structural-equality-lowering.md) · [ValueEqPlan 설계](../design/mir/value-equality-plan.md)

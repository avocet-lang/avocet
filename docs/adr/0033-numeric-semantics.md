---
title: 수치 연산의 결과와 트랩을 모든 백엔드에서 같게 정한다
id: ADR-0033
type: adr
status: active
implementation: partial
since: v0.1.4
last-reviewed: 2026-12-30
related: [RFC-0022, RFC-0007, RFC-0019, ADR-0007, ADR-0021, DESIGN-MIR-001, DESIGN-CG-005]
---

# ADR-0033: 수치 연산의 결과와 트랩을 모든 백엔드에서 같게 정한다

## Context

[RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)는 2026-12-21에 승인되었지만 결정 이유를 ADR로 남기지 않았다. 이 기록은 그 결정을 정리하며 새 의미론을 정하지 않는다.

정수 산술의 범위 검사는 [ADR-0007](0007-checked-integer-arithmetic.md)로 통일했으나 비트 연산과 시프트는 없었다. 부동소수점 `min`·`max`의 NaN 결과는 피연산자 순서에 따라 달라졌고, 복합 대입의 평가 순서와 수치 메서드의 경계 동작을 한 곳에서 정한 문서도 없었다. 기계어의 시프트 횟수 마스킹이나 `fmin` 같은 원시 연산을 그대로 쓰면 결과가 타깃에 종속된다.

## Decision

수치 연산의 값, 트랩, 평가 순서를 언어가 정하고 모든 백엔드가 따른다. 세부 규칙은 [명세 5장](../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트)에 있다.

- **시프트:** 횟수가 음수이거나 타입 폭 이상이면 마스킹하지 않고 `E3024`로 트랩한다. 왼쪽 시프트에서 밀려난 비트는 버리며 오버플로로 보지 않는다.
- **부동소수점:** IEEE 754를 따르고 fast-math와 암시적 fused 연산을 쓰지 않는다. `min`·`max`는 NaN을 전파하고, 부호 있는 0의 결과도 피연산자 순서와 무관하다.
- **`clamp`:** 경계가 NaN이거나 `lo > hi`이면 `E3025`로 트랩한다.
- **복합 대입:** 대상 위치 확정, 기존 값 읽기, 우변 평가, 연산, 저장을 차례로 한 번씩 한다. 대상은 메모리 주소가 아닌 [논리적 위치](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md#대상-위치의-안정성)다. 우변이 대상을 바꾸는 것을 허용하고, 저장할 때 위치를 다시 검사한다.
- **최적화:** 안전하다고 증명한 검사만 제거한다. 런타임 식의 상수 접기는 트랩을 컴파일 오류로 바꾸지 않는다.

## Alternatives

| 대안 | 선택하지 않은 이유 |
| --- | --- |
| 시프트 횟수를 마스킹한다 | 잘못된 횟수를 감추고, 백엔드마다 마스킹이 다르면 결과도 달라진다. |
| NaN에서 오른쪽 피연산자를 고르는 기존 `min`·`max`를 유지한다 | `min(a, b)`와 `min(b, a)`의 결과가 달라질 수 있다. |
| IEEE `fmin`·`fmax`를 그대로 쓴다 | 정의에 따라 NaN과 부호 있는 0의 선택이 다르다. |
| fast-math를 허용한다 | NaN, 무한대, 부호 있는 0과 반올림 결과를 바꿀 수 있다. |
| 복합 대입의 우변이 대상을 바꾸면 거부한다 | 허용되는 `n = n + f(n)`과 같은 뜻인 `n += f(n)`만 거부하게 된다. |

## Consequences

- 프로그램은 백엔드와 관계없이 같은 값, 트랩 코드와 평가 순서에 의존할 수 있다.
- 증명하지 못한 시프트에는 횟수 검사가, 우변이 대상을 바꿀 수 있는 복합 대입에는 저장 전 위치 검사가 남는다. [W5 성능 보고서](../reports/benchmarks/0.1.4-w5-numeric-performance.md)의 두 workload는 회귀 목표 5% 안에 들었다.
- `abs(-0.0)`, `min`·`max`의 NaN과 정수 `to_fixed`는 이전 동작과 달라졌다.
- WASM도 네이티브와 같은 수의 문자열과 트랩 메시지를 낸다. 방법은 [WASM 설계](../design/codegen/wasm.md#wasm-트랩-진단)에 있다.
- 수치 트랩의 소스 위치 수정과 남은 검증은 [hotfix](../hotfix/2026-12-30-numeric-trap-source-location.md)에서 관리한다.
- fused 연산이나 완화된 부동소수점 규칙이 필요하면 별도의 명시적 연산이나 opt-in 계약으로 다시 검토한다.

복합 대입은 [평가 순서 회귀](../../crates/avocet-cli/tests/language_compound_assignment_order_e2e.rs)와 [맵 항목 회귀](../../crates/avocet-cli/tests/collections_map_entry_update_order_e2e.rs)가 JIT, Debug, LLVM Release, WASM에서 검사한다.

## Related Documents

[RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md) · [RFC-0007](../rfcs/0007-checked-integer-arithmetic.md) · [ADR-0007](0007-checked-integer-arithmetic.md) · [ADR-0021](0021-structural-value-equality.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md#피연산자의-값) · [WASM 설계](../design/codegen/wasm.md)

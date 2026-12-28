---
title: 트레이트 메서드의 계약을 구현 메서드가 물려받는다
id: ADR-0030
type: adr
status: active
implementation: not-started
since: v0.1.10
last-reviewed: 2026-12-28
related: [ADR-0028, DESIGN-MIR-005]
---

# ADR-0030: 트레이트 메서드의 계약을 구현 메서드가 물려받는다

## Context

[문법](../spec/grammar-ebnf.md)은 트레이트 메서드에 `requires`와 `ensures`를 허용하지만, 컴파일러는 이를 진단 없이 무시한다. 구현체를 직접 부를 때도, 제네릭 함수에서 트레이트 메서드로 부를 때도 위반이 드러나지 않는다. [압축 명세](../spec/avocet-spec.ko.md)는 구현이 계약을 물려받는지 정하지 않는다.

## Decision

구현 메서드는 트레이트 메서드에 선언된 `requires`와 `ensures`를 모두 물려받는다. 구현체를 통한 호출과 제네릭 호출에서 같은 계약을 모든 백엔드가 검사한다.

이미 있는 규칙을 그대로 적용한다.

- 위반은 `E3012`와 `E3013`이다.
- 트레이트의 계약식에서 부를 수 있는 함수는 [ADR-0028](0028-contract-clause-calls.md)을 따른다.

매개변수 이름이 트레이트와 구현에서 다르면 위치로 대응시킨다.

다음은 구현하기 전에 정한다.

- 구현이 `requires`를 추가하는 것을 허용할지 여부. 허용하면 트레이트의 계약만 지킨 제네릭 호출이 실패할 수 있다. `ensures`의 추가는 이 문제가 없다
- 트레이트와 구현의 계약을 검사하는 순서
- 진단이 가리킬 위치. 물려받은 계약식은 다른 모듈에 있을 수 있다

## Alternatives

- **계약을 무시한다.** 현재 동작이다. 선언한 조건이 검사된다고 믿게 하므로 채택하지 않는다.
- **트레이트의 계약 선언을 거부한다.** 구현은 간단하지만 구현마다 같은 계약을 반복해야 하고 빠뜨려도 알 수 없다.

## Consequences

지금까지 위반을 무시하고 실행되던 프로그램이 트랩할 수 있으므로 `CHANGELOG`에 알린다. 트레이트의 계약을 바꾸면 구현 모듈을 다시 검사해야 하며, 다른 모듈의 구현이 쓸 수 있게 모듈 export에 계약을 담아야 한다. 구현과 검증은 [hotfix 계획](../hotfix/2026-12-28-trait-method-contract.md)에서 추적하며, 압축 명세의 규칙은 구현과 같은 커밋에서 추가한다.

## Related Documents

- [트레이트 메서드 계약 hotfix](../hotfix/2026-12-28-trait-method-contract.md)
- [계약식 하강 설계](../design/mir/contract-clauses.md)

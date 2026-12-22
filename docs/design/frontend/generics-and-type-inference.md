---
title: 제네릭과 타입 추론
id: DESIGN-FE-001
type: design
status: active
implementation: verified
since: v0.1.1
last-reviewed: 2026-12-16
related: [ARCH-COMP-001, DESIGN-MIR-001, DESIGN-CG-002]
---

# 제네릭과 타입 추론

## Overview

제네릭 함수와 메서드는 사용한 타입마다 별도 함수로 만든다(단형화). 타입 인자는 호출 인자와 기대 타입에서 추론한다. 같은 모듈과 다른 모듈, `check`와 빌드가 같은 결과를 내야 한다.

## Invariants

- 모듈이 다르더라도 같은 정의와 같은 타입 인자는 하나의 인스턴스다. 여러 모듈이 요청해도 링크 충돌이 없다.
- 인스턴스의 본문은 정의한 모듈이 만든다. 본문은 그 모듈의 비공개 이름을 쓸 수 있다.
- 추론한 호출과 타입 인자를 명시한 호출은 같은 인스턴스가 된다.
- 다른 모듈에서 요청한 인스턴스의 매개변수는 항상 빌림이다.
- 선언 기본값은 선언한 모듈의 이름 규칙으로 해석하고 사용할 때마다 평가한다.

## Algorithms

### 단형화

MIR에서 구체 타입이 정해진 호출을 모아 인스턴스를 만들고, 인스턴스 안의 제네릭 호출도 반복해 처리한다. 그 뒤 CFG를 다시 만들어 소유권 패스가 구체 타입을 보게 한다.

### 모듈 간 인스턴스

1. 호출하는 모듈은 `이름$<인코딩한 타입 인자>`로 호출을 바꾸고 인스턴스 요청을 남긴다.
2. 드라이버는 정의한 모듈을 요청과 함께 다시 하강한다.
3. 정의한 모듈이 인스턴스를 다른 구체 함수처럼 내보낸다.

2단계의 각 라운드는 자기 인스턴스 목록과, 호출하는 이름들의 매개변수 소유권(`imported_modes`의 해당 항목)이 지난 하강과 같은 모듈의 MIR을 그대로 쓴다. 소유권 추론은 `imported_modes`를 호출 대상 이름으로만 읽기 때문이다. 이때 모든 소유 항목을 모으는 `owned_imports`만 새로 계산한다. [드라이버](../../../crates/avocet-cli/src/main.rs)

호출하는 쪽은 인스턴스가 만들어지기 전에 컴파일될 수 있다. 모르는 호출 대상은 모든 인자를 빌린다고 보므로, 인스턴스도 매개변수를 소유로 승격하지 않아야 두 쪽의 규약이 맞는다.

### 추론

1. 인자의 타입으로 타입 매개변수를 정한다. 리스트, 튜플, 옵션 안의 인자도 사용한다.
2. 정해지지 않은 매개변수는 기대 타입으로 정한다. 기대 타입은 `let` 주석, `return`, 매개변수, 구조체 필드, 리스트 원소, `if`와 `match` 분기, 기본값에서 오고 중첩 호출 안쪽으로 전달된다.
3. 둘이 충돌하거나 끝까지 정해지지 않으면 `E4001`이다. 정해지지 않은 매개변수의 이름과 타입 인자를 적는 패치를 함께 보고한다.

트레이트 제약은 트레이트와 구현을 모두 정의 모듈 이름으로 한정해 비교한다.

## Interfaces and Contracts

- 증분 캐시 키에는 인스턴스 요청이 들어간다.
- 기본값은 선언한 모듈에서 함수로 만들어 다른 모듈이 호출한다. 기본값 표의 키는 파일이 달라도 겹치지 않는다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| 모듈 간 인스턴스, `check`와 실행의 일치 | [week85_check_build_parity_e2e.rs](../../../crates/avocet-cli/tests/week85_check_build_parity_e2e.rs) |
| 선언 기본값 | [week86_declaration_defaults_e2e.rs](../../../crates/avocet-cli/tests/week86_declaration_defaults_e2e.rs) |
| 기대 타입 추론 | [week89_generic_inference_e2e.rs](../../../crates/avocet-cli/tests/week89_generic_inference_e2e.rs) |

## Implementation Status

구현과 위 테스트가 0.1.1에 포함되어 있다. 소스는 [`monomorph.rs`](../../../crates/avocet-mir/src/monomorph.rs), [`cross_module.rs`](../../../crates/avocet-mir/src/cross_module.rs), [`infer.rs`](../../../crates/avocet-hir/src/infer.rs)다.

## Known Limitations

고계 다형성, `where` 절, 트레이트 객체는 지원하지 않는다.

## Related Documents

[컴파일러 구조](../../architecture/compiler.md) · [최적화 파이프라인](../mir/optimization-pipeline.md) · [ABI 하강](../codegen/abi-lowering.md)

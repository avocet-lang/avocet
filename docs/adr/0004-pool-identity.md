---
title: 풀 ID에 런타임 풀 식별자 추가
id: ADR-0004
type: adr
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-30
related: [RFC-0023, DESIGN-MEM-007, DESIGN-MEM-006, ADR-0001]
---

# ADR-0004: 풀 ID에 런타임 풀 식별자를 넣어 128비트로 한다

## Context

`Id<T>`는 원래 슬롯 인덱스와 세대만 담은 64비트 값이었다. 원소 타입이 다른 풀의 ID는 타입 검사가 막지만, 같은 타입의 두 풀에서 첫 항목의 인덱스와 세대가 같아 한 풀의 ID로 다른 풀의 값을 읽을 수 있었다. 오류 없이 다른 값이 나오므로 안전성 목표에 어긋난다. [재현 예제](../../examples/issue/pool.avo)

풀은 값이므로 복사할 수 있다. 복사 전에 발급한 ID는 복사본에서도 쓸 수 있어야 한다.

## Decision

풀을 만들 때 프로세스에서 유일한 64비트 식별자를 발급하고 ID에 넣는다. ID는 `(세대 << 32) | 인덱스` 워드와 풀 식별자 워드로 이루어진 128비트 값이다. 풀 연산은 식별자가 다르면 실패한다. 풀의 복사본은 식별자를 공유한다.

[RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)는 이 핵심 결정을 유지한다. `u32` generation이 소진된 slot은 0 sentinel의 retired 상태로 영구 폐기하며, Pool identity와 generation은 단일 Pool 상태 경로에서 과거 ID와 충돌하도록 재사용하지 않는다. 이 변경은 두 word ABI, Pool COW shared identity 및 post-copy collision의 기존 제한을 바꾸지 않는다.

## Alternatives

| 대안 | 장점 | 채택하지 않은 이유 |
| --- | --- | --- |
| 컴파일러 내부의 숨은 풀 브랜드 | 컴파일할 때 오류를 찾고 실행 비용이 없다. | 반복문, 함수 반환, 컬렉션으로 풀이 만들어지고 이동할 때마다 새 타입을 추적해야 한다. 복사 후의 충돌도 구별하지 못한다. |
| 풀 복사 금지, 이동과 빌림 | 복사본의 ID 문제가 없다. | 값 의미론의 예외가 되고 이동·빌림 규칙을 사용자에게 설명해야 한다. 같은 타입의 독립 풀을 구별하려면 식별자가 여전히 필요하다. |
| 복사할 때 새 식별자를 주고 내부 ID 재매핑 | 복사본이 완전히 분리된다. | 임의의 타입 안에 든 ID를 찾아 고쳐야 하고, 풀 밖에 있는 ID는 고칠 수 없다. |
| 96비트 ID | 메모리를 덜 쓴다. | 세 필드로 나뉘어 타깃별 ABI가 복잡해진다. |

## Consequences

- 다른 풀의 ID를 쓰면 `none` 또는 `false`가 된다.
- ID의 저장 공간이 두 배가 된다.
- 복사본을 각각 고친 뒤 같은 인덱스와 세대로 발급한 ID는 구별하지 못한다. 복사본끼리 ID를 섞지 않는 것은 프로그래머의 책임이다.
- 컴파일러의 값 하나가 한 워드라는 가정이 깨져 [공통 Value Layout](0006-common-value-layout.md)이 필요해졌다.
- generation 소진 slot은 저장 용량을 영구적으로 쓴다. slot index가 모두 소진되면 `E3026` trap으로 실패한다. 이 계약은 0.1.6에서 모든 백엔드에 구현했다([검증 테스트](../../crates/avocet-cli/tests/stdlib_core_arena_e2e.rs)).

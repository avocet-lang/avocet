---
title: 공통 Value Layout 채택
id: ADR-0006
type: adr
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [DESIGN-MEM-006, DESIGN-CG-001, DESIGN-CG-002, ADR-0003, ADR-0004]
---

# ADR-0006: 모든 백엔드가 공통 Value Layout을 사용한다

## Context

백엔드들은 값과 필드를 모두 8바이트로 가정했다. 스칼라에는 맞지만 [128비트 풀 ID](0004-pool-identity.md)를 레코드, 리스트, 함수 경계에서 전달할 수 없다. 런타임의 JSON 코드처럼 배치를 따로 가정한 곳은 컴파일러가 바뀌면 조용히 어긋났다.

## Decision

타입의 크기, 정렬, 필드 오프셋, 원소 간격을 `avocet-hir`의 계산기 하나가 정한다. 다음 세 계약을 나눈다.

1. [메모리 배치](../design/memory/value-layout.md): 타깃과 무관한 바이트 배치
2. [값 표현](../design/codegen/value-representation.md): 실행 중 값이 한 워드인지, 두 워드인지, 포인터인지
3. [ABI 하강](../design/codegen/abi-lowering.md): 표현을 타깃의 인자와 반환으로 옮기는 방법

## Alternatives

| 대안 | 채택하지 않은 이유 |
| --- | --- |
| 백엔드마다 배치 계산 | 같은 값을 백엔드끼리 주고받을 때 어긋난다. |
| 모든 슬롯을 16바이트로 확대 | ID를 쓰지 않는 프로그램도 메모리와 캐시 비용을 낸다. |
| ID를 힙에 두고 포인터로 전달 | ID를 만들 때마다 할당과 참조 카운팅이 생긴다. |

## Consequences

- 새 타입은 계산기와 세 계약을 먼저 정한 뒤 백엔드에 추가한다.
- 작은 정수와 `f32`를 원래 크기로 저장해 C 배열과 같은 배치가 된다.
- 필드와 원소에 접근하는 모든 코드가 크기에 맞는 폭으로 읽고 써야 한다. 0.1.1에서 이웃 필드를 덮어쓰는 결함이 이 규칙을 어긴 곳에서 나왔다.

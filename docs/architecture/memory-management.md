---
title: 메모리 관리 구조
id: ARCH-MEM-001
type: architecture
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [DESIGN-MEM-001, DESIGN-MEM-002, DESIGN-MEM-003, DESIGN-MEM-004, DESIGN-MEM-005, DESIGN-MEM-006, DESIGN-MEM-007, DESIGN-MEM-008, ADR-0001, ADR-0002, ADR-0004, RFC-0001]
---

# 메모리 관리 구조

사용자는 모든 데이터를 독립된 값으로 다룬다. 컴파일러는 값을 공유해 복사를 줄이고, 관찰할 수 있는 동작이 값 의미론과 같도록 유지한다.

## 계층

| 계층 | 보장하거나 하는 일 | 위치 |
| --- | --- | --- |
| 가변 값 의미론(MVS) | 한 바인딩의 변경이 다른 바인딩에 보이지 않는다. 같은 변수를 두 `mut` 인자에 넘길 수 없다. | 명세, MIR 검사 |
| [Perceus](../design/memory/perceus.md) | 값의 마지막 사용 직후에 해제한다. | MIR 패스 |
| [FBIP](../design/memory/fbip.md) | 죽는 객체의 메모리를 같은 타입의 새 객체에 다시 쓴다. | MIR 패스 |
| [Copy-on-Write](../design/memory/copy-on-write.md) | 공유된 객체를 고치기 직전에 복사한다. | MIR 패스, 런타임 |
| [스택 승격](../design/memory/stack-promotion.md) | 탈출하지 않는 작은 값은 힙에 만들지 않는다. | MIR 패스 |
| [지연 해제](../design/memory/deferred-drop.md) | 깊은 구조를 재귀 없이 해제한다. | 런타임 |
| [풀과 핸들](../design/memory/pool-and-handle.md) | 순환 구조를 포인터 없이 표현한다. | 표준 라이브러리, 런타임 |

## 순환이 생기지 않는 이유

참조는 함수 매개변수로만 존재하고 필드에 저장하거나 반환할 수 없다. 객체가 자신을 담게 하는 갱신은 먼저 객체를 복사하므로(`a.next = Some(a)`) 새 객체가 이전 객체를 가리킨다. 따라서 힙 객체 그래프에 순환이 없고 순환 수집기가 필요 없다. 그래프나 이중 연결 리스트는 `Pool<T>`에 노드를 넣고 `Id<T>`로 연결한다.

## 스레드 경계

객체는 비원자적 참조 카운트로 시작한다. `task.scope`의 `spawn`이나 `task.timeout`에 캡처되는 값은 경계를 넘기 직전에 도달 가능한 객체까지 원자적 카운트로 바꾼다.

## C와 Python 경계

외부 코드에 포인터를 넘기는 동안 객체를 고정(pin)한다. 고정된 객체는 재사용하거나 제자리에서 고치지 않고, 마지막 소유자가 사라져도 고정이 풀릴 때까지 해제를 미룬다. [FFI 설계](../design/runtime/ffi.md)

## 검증

기준은 [메모리 안전성](../quality/memory-safety.md), 결과는 [메모리 감사 보고서](../reports/README.md#메모리-감사)에 있다.

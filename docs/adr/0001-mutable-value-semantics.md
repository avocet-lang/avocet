---
title: 가변 값 의미론 채택
id: ADR-0001
type: adr
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [RFC-0001, ARCH-MEM-001, DESIGN-MEM-004]
---

# ADR-0001: 가변 값 의미론을 사용한다

## Context

GC 없이 메모리 안전성을 확보하려면 별칭과 변경을 통제해야 한다. Rust는 참조를 저장하고 반환할 수 있게 하는 대신 라이프타임 표기와 빌림 규칙을 요구하며, 이것이 학습과 AI 코드 생성의 큰 장벽이 된다.

## Decision

모든 데이터를 독립된 값으로 다룬다. 참조는 함수 매개변수(`mut` 또는 읽기 전용)로만 존재하는 2급 값이다. 필드에 저장하거나 반환할 수 없다. 컴파일러는 같은 변수가 한 호출에서 두 번 이상 `mut`로 전달되지 않는지 검사한다(`E2041`).

## Alternatives

| 대안 | 채택하지 않은 이유 |
| --- | --- |
| 라이프타임이 있는 빌림 | 복잡한 구조체와 반환에 표기가 필요하다. |
| 자유로운 참조와 ARC | 순환 참조로 누수가 생기고 `weak`를 수동으로 관리해야 한다. |
| 추적 GC | 정지 시간과 예측하기 어려운 해제 시점이 목표와 맞지 않는다. |

## Consequences

- 라이프타임 표기가 없고, 포인터 순환이 생기지 않는다.
- 공유된 값을 고칠 때 복사가 필요하다. 이 비용은 [Copy-on-Write](../design/memory/copy-on-write.md)와 재사용 분석으로 줄인다.
- 그래프와 이중 연결 구조는 [풀과 핸들](../design/memory/pool-and-handle.md)로 표현해야 한다.

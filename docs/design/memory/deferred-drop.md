---
title: 지연 해제
id: DESIGN-MEM-008
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [DESIGN-MEM-001, DESIGN-MEM-002, ARCH-RT-001]
---

# 지연 해제

## Overview

노드가 100만 개인 연결 리스트를 재귀로 해제하면 호출 스택이 넘친다. 런타임은 죽은 객체를 작업 목록에 넣고 반복문으로 해제한다.

## Algorithms

1. 카운트가 다한 객체를 스레드별 작업 목록에 넣는다.
2. 목록에서 하나를 꺼내 타입별 스캐너로 소유한 자식을 찾는다.
3. 자식의 카운트를 줄이고, 다한 자식을 목록에 넣는다.
4. 객체를 해제하고 목록이 빌 때까지 반복한다.

노드 수를 제한해 나누어 해제하는 진입점도 있다.

## Invariants

- 해제에 쓰는 호출 스택의 깊이는 구조의 깊이와 관계없이 일정하다.
- 스캐너는 [Value Layout](value-layout.md)의 포인터 필드만 따라간다. `Id<T>`의 두 워드를 포인터로 해석하지 않는다.
- 작업 목록은 스레드마다 있고 다른 스레드가 접근하지 않는다.
- 고정된 객체는 고정이 풀릴 때까지 해제하지 않는다.

## Testing and Verification

CI의 ASAN 작업이 `remediation_r2_deferred` 프로그램의 깊은 구조 해제를 검사한다. 초기 측정은 [Perceus 감사 보고서](../../reports/memory-audits/v0.1.0-alpha.3-perceus-memory-audit.md)에 있다.

## Implementation Status

[`deferred.rs`](../../../runtime/avocet-rt/src/deferred.rs)에 구현되어 있다.

## Related Documents

[객체 배치](object-layout.md) · [Perceus](perceus.md) · [FFI의 고정](../runtime/ffi.md)

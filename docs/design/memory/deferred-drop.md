---
title: 지연 해제
id: DESIGN-MEM-008
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-25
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

작업 목록은 나중에 넣은 것을 먼저 꺼낸다. 그래서 해제가 진행 중이 아닐 때 카운트가 다한 객체는 목록에 넣지 않고 바로 2~4단계를 거친 뒤, 그 스캐너가 목록에 넣은 자식을 반복문으로 해제한다. 넣자마자 꺼내던 것과 해제 순서·스택 깊이·통계(`enqueued_total`, `reclaimed_total`, `max_queue_len`)가 같고, 자식이 없는 객체(예: `Option<str>` 상자)는 스레드별 목록을 건드리지 않는다. 해제 도중에 들어온 객체는 목록에 넣는다.

## Invariants

- 해제에 쓰는 호출 스택의 깊이는 구조의 깊이와 관계없이 일정하다.
- 스캐너는 [Value Layout](value-layout.md)의 포인터 필드만 따라간다. `Id<T>`의 두 워드를 포인터로 해석하지 않는다.
- 작업 목록은 스레드마다 있고 다른 스레드가 접근하지 않는다.
- 목록을 비우는 함수를 해제 도중에 다시 부르면 바로 반환하고 바깥쪽 호출이 남은 객체를 처리한다. 다른 값의 자식인 풀은 해제 함수 끝에서 이 함수를 부르므로, 풀이 풀을 담아도 재귀하지 않는다.
- 고정된 객체는 고정이 풀릴 때까지 해제하지 않는다. 다만 지금 `avocet_drop_deferred`와 목록 해제는 고정 여부를 검사하지 않는다([기술 부채](../../roadmap/technical-debt.md)). `avocet_drop_with_dtor`와 상자 리스트 해제(`avocet_list_drop_boxed` 등)는 고정을 검사한다.

## Testing and Verification

CI의 ASAN 작업이 `remediation_r2_deferred` 프로그램의 깊은 구조 해제를 검사한다. [`arena.rs`](../../../runtime/avocet-rt/src/arena.rs)의 `reentrancy_tests`는 10만 단계로 중첩한 풀을 256 KiB 스택에서 해제하고, 풀 1,000개를 담은 풀의 값이 각각 한 번 해제되는지 확인한다. 초기 측정은 [Perceus 감사 보고서](../../reports/memory-audits/v0.1.0-alpha.3-perceus-memory-audit.md)에 있다.

## Implementation Status

[`deferred.rs`](../../../runtime/avocet-rt/src/deferred.rs)에 구현되어 있다.

## Related Documents

[객체 배치](object-layout.md) · [Perceus](perceus.md) · [FFI의 고정](../runtime/ffi.md)

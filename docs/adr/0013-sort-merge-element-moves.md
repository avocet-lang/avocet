---
title: sort_by 병합은 힙 원소를 참조 카운트 없이 옮긴다
id: ADR-0013
type: adr
status: active
implementation: partial
since: v0.1.3
last-reviewed: 2026-12-30
related: [RFC-0013, RFC-0011, ADR-0009, ADR-0011, ADR-0012, DESIGN-MIR-001, DESIGN-MIR-002, DESIGN-MEM-002]
---

# ADR-0013 — `sort_by` 병합은 힙 원소를 참조 카운트 없이 옮긴다

## Context

[RFC-0011](../rfcs/0011-borrowed-sort-comparator-elements.md) 이후에도 `sort_by` 병합 쓰기는 원소마다 `avocet_dup`, `avocet_list_replace`, `avocet_drop_deferred`를 호출한다. 이 호출 때문에 LLVM은 쓰기마다 작업 목록의 헤더를 다시 적재한다. `record_sort`는 Rust 대비 50,000개 2.00배, 500,000개 2.87배로 0.1.3의 2배 목표에 미달했다([재측정](../reports/benchmarks/0.1.3-w6-sort-performance.md)).

## Decision

[RFC-0013](../rfcs/0013-sort-merge-element-moves.md)에 따라 `sort_by` 하강이 힙 원소의 병합 쓰기를 내부 MIR 명령 `list_move`로 만든다. 이 명령은 원소 워드를 복사하며 참조 카운트를 바꾸지 않는다. 두 인덱스는 범위 검사하되, 범위 안임을 MIR의 CFG에서 증명하면 검사를 제거한다(2026-12-30 추가). 증명하지 못하면 검사를 유지한다. 참조 카운트의 건전성은 패스마다 목적지의 모든 칸을 원본 칸 하나씩으로 정확히 한 번 채운다는 하강 구조로 보장한다. 비교자에 정지점(`await`, `task.sleep_ms`)이 있으면 취소 경로가 작업 목록을 해제하므로 현재 하강을 유지한다. 구체 설계는 [`sort_by` 병합의 원소 이동](../design/mir/sort-merge-element-moves.md)에 있다.

## Alternatives

일반 MIR 패스로 반복문의 순열 성질을 증명하는 방법은 분석 비용이 크다. 런타임 이동 함수는 호출이 남아 헤더 재적재를 없애지 못한다. 원소 대입에 표시를 붙이면 표시를 모르는 패스가 조용히 틀린다. 비교자 안 `await`를 거부하면 기존 프로그램을 거부하는 언어 변경이 된다.

## Consequences

IR 후처리 시제품에서 `record_sort` 순 실행 시간은 50,000개 47%, 500,000개 43% 줄어 Rust 대비 1.02배와 1.66배였다. 실제 구현에서 다시 측정한다.

대가로 MIR 파이프라인의 소유 개수 보존 불변 조건이 `list_move`에 한해 명령 단위가 아니라 패스 경계에서 성립한다. 범위 증명은 정렬 함수의 컴파일 시간을 늘린다([측정](../reports/benchmarks/rfc-0013-sort-move-bounds-checks.md)). 이 결정은 다음 성질에 의존하며, 하나라도 바꾸는 변경은 이 결정을 다시 검토한다.

- 트랩 경로는 해제를 실행하지 않는다.
- 인라인 비교자는 `return`, `?`로 병합을 벗어날 수 없고 작업 목록에 접근할 수 없다.
- 정지점이 있는 비교자는 `list_move`를 쓰지 않는다.

## Related Documents

[RFC-0013](../rfcs/0013-sort-merge-element-moves.md) · [`sort_by` 병합의 원소 이동](../design/mir/sort-merge-element-moves.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) · [Perceus](../design/memory/perceus.md)

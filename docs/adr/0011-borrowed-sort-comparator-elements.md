---
title: 인라인 sort_by 비교자의 mut 없는 매개변수는 원소를 빌린다
id: ADR-0011
type: adr
status: active
implementation: verified
since: v0.1.3
last-reviewed: 2026-12-19
related: [RFC-0011, DESIGN-MIR-001, DESIGN-MEM-002]
---

# ADR-0011 — 인라인 `sort_by` 비교자의 `mut` 없는 매개변수는 원소를 빌린다

## Context

일반 함수의 기본 매개변수는 읽기 전용 빌림이다. `sort_by`의 비교 클로저는 인라인되면서 매개변수가 지역 변수 대입으로 바뀌었고, 그 결과 힙 원소를 비교할 때마다 원소 두 개의 참조를 증가하고 감소했다. `record_sort`에서 이 비용은 정렬 구간의 큰 부분을 차지했다.

## Decision

[RFC-0011](../rfcs/0011-borrowed-sort-comparator-elements.md)에 따라 인라인한 비교 클로저의 `mut` 없는 매개변수를 읽기 전용 빌림으로 하강한다. HIR은 해당 지역 변수에 `borrowed`를 표시하고, CFG 생성은 범위 검사한 원소 위치를 그 변수에 바로 묶는다. Perceus는 이 변수를 `Borrowed` 매개변수처럼 다루며, 소유 값이 필요한 사용에서만 `dup`한다. RFC의 미해결 질문은 다음과 같이 정했다.

- 표현은 HIR `LocalInfo::borrowed`와 MIR `MirCfgLocal::borrowed` 표시다. 새 MIR 연산은 두지 않고 기존 매개변수 빌림 규칙을 재사용한다.
- `mut` 매개변수는 기존처럼 원소의 복사본을 소유한다. 유효한 기존 코드를 거부하지 않는다.
- 함수 이름 비교자는 일반 호출 규칙을 따른다.

## Alternatives

명시적 `const &` 문법, 참조 타입, `sort_by_ref` API는 이미 읽기 전용인 기본 매개변수와 중복된 계약을 만든다. 특정 필드 비교식만 패턴 매칭하는 방법은 적용 범위가 좁다. 런타임 정렬에 콜백을 넘기면 비교 함수 인라인 이점을 잃는다.

## Consequences

비교마다 원소 두 개의 `avocet_dup`·`avocet_drop_deferred`가 사라졌다. `record_sort` 정렬 구간은 50,000개에서 34.9%, 500,000개에서 30.5% 줄었다([측정 보고서](../reports/benchmarks/rfc-0011-borrowed-sort-comparator-elements.md)). 대가로 빌린 원소를 담은 작업 목록은 비교 본문 동안 살아 있고 바뀌지 않아야 한다. 비교자가 작업 목록에 접근하거나 비교 중 작업 목록을 바꾸는 하강을 추가하면 이 결정을 다시 검토한다. 병합 쓰기의 원소별 참조 카운트 연산은 남아 있으며 [RFC-0013](../rfcs/0013-sort-merge-element-moves.md)에서 다룬다.

로컬 검증은 JIT, Debug, LLVM Release 실행과 MIR 소유권 검사다. ASAN·LSAN과 WASM 실행은 CI와 후속 측정에서 확인한다.

## Related Documents

[RFC-0011](../rfcs/0011-borrowed-sort-comparator-elements.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) · [Perceus](../design/memory/perceus.md)

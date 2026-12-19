---
title: LLVM 리스트 헤더와 원소 접근을 TBAA로 구분한다
id: ADR-0012
type: adr
status: active
implementation: verified
since: v0.1.3
last-reviewed: 2026-12-19
related: [RFC-0012, DESIGN-CG-004]
---

# ADR-0012 — LLVM 리스트 헤더와 원소 접근을 TBAA로 구분한다

## Context

LLVM Release의 리스트 원소 쓰기와 헤더 필드 읽기에는 타입 정보가 없다. LLVM은 원소 쓰기가 리스트 길이와 데이터 포인터를 바꿀 수 있다고 가정해 반복문마다 헤더를 다시 적재했고, 범위 검사도 정리하지 못했다. [`sort_bench`](../reports/benchmarks/0.1.3-w6-sort-performance.md#재측정-2026-12-19-b2e6015)는 C 처리 속도의 71.5%였다.

## Decision

[RFC-0012](../rfcs/0012-llvm-list-alias-metadata.md)에 따라 LLVM IR을 만드는 지점에서 리스트 헤더 접근에 `list.header`, 원소 버퍼 접근에 `list.elem` TBAA 태그를 붙인다. 그 밖의 접근은 태그 없이 둔다.

## Alternatives

MIR에서 헤더 적재를 끌어올리는 방법은 크기 변경 분석이 따로 필요하다. 길이 `!range`와 남은 검사 제거는 시제품에서 이득이 없었다. 접근별 `noalias` 범위는 두 분류를 표현하기에 관리 비용이 크다.

## Consequences

LLVM이 원소 쓰기 너머로 헤더 적재를 재사용하고 끌어올린다. 구현 후 `sort_bench`는 C 처리 속도의 94.7%가 됐다([측정 보고서](../reports/benchmarks/rfc-0012-llvm-list-alias-metadata.md)). 대가로 생성 IR은 같은 바이트를 두 태그로 접근하지 않는다는 조건을 지켜야 한다. 헤더와 원소 버퍼의 배치를 겹치게 바꾸거나 같은 메모리를 다른 용도로 재해석하는 하강을 추가하면 이 결정을 다시 검토한다.

## Related Documents

[RFC-0012](../rfcs/0012-llvm-list-alias-metadata.md) · [LLVM 백엔드](../design/codegen/llvm.md) · [공통 값 배치](../design/memory/value-layout.md)

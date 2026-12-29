---
title: 리스트 인덱스 쓰기의 범위 검사
id: ADR-0014
type: adr
status: active
implementation: verified
since: v0.1.3
last-reviewed: 2026-12-30
related: [RFC-0014, ADR-0009, DESIGN-MIR-001]
---

# ADR-0014 — 리스트 인덱스 쓰기의 범위 검사

## Context

[RFC-0009](../rfcs/0009-list-index-out-of-bounds.md)는 리스트 읽기의 범위와 실패를 통일했지만 쓰기는 제외했다. 범위 밖 쓰기는 일부 백엔드에서 조용히 무시되어 읽기와 동작이 달랐다.

## Decision

리스트 인덱스 읽기와 쓰기는 모두 `0 <= i < len`을 요구한다. 정적으로 확정된 위반은 `E3023` 컴파일 오류로, 동적 위반은 같은 위치·인덱스·길이를 제공하는 `E3023` 트랩으로 처리한다. 기존 대입 순서인 수신자·인덱스, RHS, 범위 검사, 저장을 유지한다.

## Alternatives

범위 밖 쓰기를 무시하면 오류가 숨겨지고 백엔드 일치가 깨진다. 별도 fallible API는 복구 가능한 동작에 유용할 수 있지만 인덱스 대입의 실패 계약을 대체하지 않는다.

## Consequences

범위 밖 쓰기에 의존하던 코드는 이제 컴파일 오류 또는 트랩을 낸다. 공통 IR의 검사 제거는 같은 리스트와 인덱스 값에 대한 성공 증명이 모든 유입 경로에 있을 때만 허용한다. 참조 카운트 대상 원소의 대입은 검사 성공 뒤에만 교체·해제한다.

검증: [네이티브 테스트](../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)가 정적 오류, JIT, Debug, LLVM Release의 쓰기 트랩과 RHS 평가 순서를, [WASM 테스트](../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)가 WASM 코어의 쓰기 트랩을 확인한다.

## Related Documents

[RFC-0014](../rfcs/0014-list-index-write-bounds.md) · [RFC-0009](../rfcs/0009-list-index-out-of-bounds.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) · [언어 명세](../spec/avocet-spec.ko.md)

---
title: 리스트 읽기의 범위 검사와 공통 트랩
id: ADR-0009
type: adr
status: active
implementation: verified
since: v0.1.3
last-reviewed: 2026-12-30
related: [RFC-0009, DESIGN-MIR-001]
---

# ADR-0009 — 리스트 읽기의 범위 검사와 공통 트랩

## Context

[PERF-3 검증](../reports/benchmarks/0.1.3-w4-inline-nested-list-reads.md)에서 같은 범위 위반이 Debug에서는 0, Release에서는 트랩으로 관찰됐다.

## Decision

[명세](../spec/avocet-spec.ko.md)에 따라 대괄호 읽기의 실패는 E3023으로 통일하고 복구 가능한 조회는 기존 get을 사용한다. MIR의 리스트 인덱스 읽기는 실패할 수 있는 연산이다. 위치는 원본 대괄호의 행과 열로 전달하고 파일 식별자는 이번 ABI에 넣지 않는다.

## Alternatives

기본값 반환은 유효한 0을 구별하지 못한다. 모든 읽기를 옵션으로 바꾸면 기존 정상 프로그램의 타입이 달라진다.

## Consequences

JIT는 호스트를 종료하지 않고 트랩을 전파한다. WASM 코어는 명명된 트랩 프레임과 내보낸 전역으로 진단을 전달한다. AOT 산출물은 새 헬퍼가 있는 런타임이 필요하다.

검증: [네이티브 테스트](../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)가 정적 오류와 JIT, Debug, LLVM Release의 트랩을, [WASM 테스트](../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)가 WASM 코어의 진단 전역을, [검사 제거 테스트](../../crates/avocet-cli/tests/llvm_release_build_e2e.rs)가 인덱스를 덮어쓴 뒤 남는 검사를 확인한다. 측정 결과는 [검증 보고서](../reports/release-validation/rfc-0009-list-index-out-of-bounds.md)에 있다.

## Related Documents

[RFC-0009](../rfcs/0009-list-index-out-of-bounds.md) · [MIR](../design/mir/optimization-pipeline.md) · [진단](../reference/diagnostics.md)

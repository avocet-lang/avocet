# 마일스톤: 0.2.x

0.2 계열은 작은 `Option`과 `Result`의 값 표현 및 호출 규약을 개선한다. patch별 구현과 일정을 확정할 때 RFC와 관련 설계를 먼저 검토한다.

## Patch별 작업

### 0.2.0 — `Option`·`Result` 표현 및 ABI

- [ ] 작은 `Option`과 `Result`를 힙 할당 없이 표현한다.
- [ ] 스칼라를 담은 `result_propagation`의 할당을 0회로 만들고 Rust 대비 3배 이내인지 측정한다.
- [ ] RFC, 값 표현 및 ABI 설계를 갱신하고 모든 백엔드 결과와 네이티브 백엔드 간 호출을 검증한다.
- 근거: [값 표현 설계](../design/codegen/value-representation.md), [ABI 하강 설계](../design/codegen/abi-lowering.md), [API 호환성](../design/stdlib/api-compatibility.md).

## 공통 완료 조건

- 영문·한국어 명세와 설계를 동기화하고 JIT·Debug·LLVM Release·WASM 결과를 검증한다.
- `python tools/check-docs.py` 및 [공통 릴리스 기준](../quality/release-criteria.md)을 통과한다.

## 상태

계획. patch 일정과 RFC는 착수 전에 확정한다.

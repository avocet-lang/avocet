---
title: 백엔드 일치 기준
id: QUALITY-PARITY-001
type: quality
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-16
related: [DESIGN-MEM-006, DESIGN-CG-001, DESIGN-CG-002, DESIGN-CG-004, DESIGN-CG-005]
---

# 백엔드 일치 기준

## 같아야 하는 것

JIT, Debug, Release, WASM은 지원하는 프로그램에 대해 다음이 같아야 한다.

- 표준 출력의 바이트와 종료 코드
- [승인된 정수 산술 규칙](../adr/0007-checked-integer-arithmetic.md)에 따른 모든 정수 폭의 오버플로, 0으로 나누기, 경계 초과, 계약 위반의 진단 코드
- 값 의미론과 해제 여부
- `Id<T>`의 비교와 조회 결과

WASM의 계약·좁은 정수 검사는 COR-1 검증 범위이며, 모든 백엔드의 64비트 정수 검사와 진단 일치는 COR-6 검증 범위다. [COR-6 경계값 검증 현황](../reports/release-validation/0.1.2-w4-checked-integer-arithmetic.md). 구현·검증이 남은 사항은 [기술 부채](../roadmap/technical-debt.md)와 [주차별 일정](../roadmap/weekly-schedule-0.1.2.md)에 기록한다.

## 달라도 되는 것

- 실행 시간, 할당 횟수, 해제 순서가 관찰되지 않는 내부 동작
- 지원 범위. 지원하지 않는 기능은 빌드할 때 진단해야 한다. [타깃 지원표](../reference/target-support.md)
- 부동소수점 결합 순서를 바꾸는 병렬 연산. 테스트에 허용 오차를 적는다.

## 검사

| 비교 | 방법 |
| --- | --- |
| `check`, `run`, `build` | 같은 `const` 산술 실패의 진단 코드와 소스 위치를 AI-JSON으로 비교 |
| JIT, Debug, Release | 종단 간 테스트가 같은 픽스처를 세 방식으로 실행 |
| LLVM과 Cranelift의 혼합 | 함수 단위로 섞은 빌드와 모듈 단위로 섞은 작업 공간 |
| 네이티브와 WASM | 공개 예제의 계산 결과와 그래프 픽스처를 Wasmtime과 비교 |
| CPU와 GPU | 소프트웨어 Vulkan의 결과를 CPU와 비교 |

Release 테스트는 LLVM을 실제로 사용했는지도 확인한다. Cranelift로 전환된 결과를 LLVM의 증거로 쓰지 않는다.

## 백엔드를 바꿀 때

1. 타입이나 연산의 [배치](../design/memory/value-layout.md), [표현](../design/codegen/value-representation.md), [ABI](../design/codegen/abi-lowering.md)가 정해져 있는지 확인한다. 없으면 먼저 정한다.
2. 같은 픽스처를 모든 백엔드에 추가한다.
3. 한 백엔드만 지원하면 다른 백엔드의 진단을 추가하고 [타깃 지원표](../reference/target-support.md)를 고친다.

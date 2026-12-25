---
title: 성능 목표
id: QUALITY-PERF-001
type: quality
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-25
related: [DESIGN-CG-003, DESIGN-CG-004, DESIGN-MEM-003]
---

# 성능 목표

| 영역 | 목표 | 최근 측정 |
| --- | --- | --- |
| Release CPU 실행 | C `-O3`의 90–100% | [네 프로그램 중 셋 달성](../reports/benchmarks/v0.1.1-language-feature-performance-review.md#c와-비교한-cpu-벤치마크), `sort_bench` 82% |
| 언어 기능 | [개선 계획](../roadmap/milestone-0.1.md)의 기능별 배율 | [문자열, `Result`, 중첩 리스트 미달](../reports/benchmarks/v0.1.1-language-feature-performance-review.md#rust와-비교한-언어-기능) |
| SIMD 실행 | 수동 C SIMD와 같은 처리량 | [91% 안팎](../reports/benchmarks/week58-cpu-and-simd-performance.md#simd) |
| 증분 빌드 | 1만 줄에서 함수 하나를 바꿀 때 100 ms 미만 | [달성](../reports/benchmarks/week24-incremental-build-10k-lines.md) |
| MCP 검사 응답 | 10 ms 미만 | [달성](../reports/release-validation/v0.1.0-beta.2-release-validation.md) |
| JIT 테스트 실행 | `bank_ok.avo` 50 ms 미만 | 테스트가 상한을 검사 |
| LLM 자가 치유 | 100개 과제에서 1–2회 안에 90% 이상 | [Week 68](../reports/benchmarks/week68-llm-self-healing-100-tasks.md). 현재 명세로 다시 측정해야 한다. |
| 아레나 순회 | 개별 할당한 노드보다 빠름 | [달성](../reports/benchmarks/week49-arena-cache-locality.md) |

0.1.0과 0.1.1의 Release 비교는 [0.1.1 게이트 보고서](../reports/release-validation/v0.1.1-release-gate.md#성능)에 있다.

직전 릴리스와 후보 릴리스의 언어 기능 벤치마크는 [`compare_releases.py`](../../tests/benchmarks/language_features/compare_releases.py)로 동일한 입력을 빌드해 비교한다. 두 실행 파일을 교대로 측정하고 각 입력의 출력과 SHA-256 체크섬을 확인한다. 원시 샘플과 시작 비용을 뺀 분포, LLVM 함수 수를 JSON 결과에 보존한다. 릴리스 게이트 보고서에는 기준선·후보 커밋, 호스트, LLVM 도구, 회귀 원인과 측정 변동을 함께 기록한다.

## 속도 테스트

증분 빌드, MCP·LSP 응답, JIT 실행의 상한과 CPU·SIMD·아레나 측정은 `python tools/run-local-tests.py --speed`로 한 번에 실행한다. CI에서는 실행하지 않는다. 실행과 기록 방법은 [테스트 전략](testing-strategy.md#로컬-테스트)에 있다.

## 측정 규칙

- 재현 명령, 커밋, 호스트, 실제로 사용한 백엔드를 보고서에 적는다. Release에서 Cranelift로 전환된 결과는 따로 표시한다.
- 비교하는 구현은 같은 알고리즘과 입력을 쓰고 결과의 체크섬이 같아야 한다.
- 실행 파일을 미리 실행한 뒤 번갈아 여러 번 실행하고 중앙값과 범위를 적는다.
- `AVOCET_RT_DIR`로 Release 런타임을 지정한다.
- 목표에 못 미치면 사유를 공개한다. 목표를 맞추려고 검사나 안전성을 줄이지 않는다.

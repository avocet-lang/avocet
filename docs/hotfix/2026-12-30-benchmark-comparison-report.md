# Hotfix: CPU·WASM·GPU 비교 벤치마크 보고서가 없음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-30`

## 문제

### 현재 동작

RFC-0006의 REL-2와 Week 94 과제는 C(`-O3`)·Rust·Python 대비 CPU·WASM·GPU 결과를 재현 스크립트, 목표 미달 사유와 함께 공개하는 것이었다. 지금은 결과가 나뉘어 있고 일부는 없다.

| 대상 | 현재 자료 | 빠진 것 |
| --- | --- | --- |
| CPU | [로컬 테스트 보고서](../reports/local-tests/latest.md)의 C·Rust 비교, 5회 중앙값 | 15회 이상 교대 실행한 현재 버전의 보고서, Python 비교 |
| WASM | [메모리와 맵 측정](../reports/benchmarks/0.1.7-w11-wasm-memory-and-map.md) | C·Rust 대비 CPU 작업 비교 |
| GPU | 실행 테스트와 [예제](../../examples/gpu/scale_add.avo) | 처리량 비교 |

[성능 목표](../quality/performance-targets.md)의 최근 측정도 0.1.1의 값이다. `sort_bench`를 82%로 적었지만 [0.1.3](../reports/benchmarks/0.1.3-w6-sort-performance.md)부터 90%를 넘었고, 달성으로 적은 `parser_scan`과 `tree_update`는 현재 미달이다.

이 작업은 철회한 [RFC-0006](../rfcs/0006-self-hosting-compiler.md#철회에-따른-작업-이관)에서 옮겼다.

### 기대 동작

- 한 버전에서 측정한 비교 보고서 하나에 결과, 재현 명령과 미달 사유가 있다.
- 성능 목표 문서의 최근 측정이 그 보고서와 일치한다.

### 재현

성능 목표 문서의 "최근 측정"을 로컬 테스트 보고서의 속도 측정과 비교한다.

## 영향과 원인

- 영향받는 사용자: Avocet의 성능을 판단하려는 사용자와 최적화 순서를 정하는 기여자.
- 원인 판단: 릴리스 게이트는 직전 버전과의 비교만 요구하므로 다른 언어와의 비교가 갱신되지 않았다.
- 명세상 제한인지 구현 결함인지: 검증 자료의 누락.

## 범위

### 포함

- CPU 네 프로그램의 C·Rust 비교와 Python 비교
- 같은 입력의 WASM 비교, GPU 한 종류 이상의 처리량 비교
- 재현 스크립트와 보고서, 성능 목표 문서 갱신

### 제외

- 미달 항목의 최적화. [`parser_scan`](2026-12-30-parser-scan-performance.md), [`tree_update`](2026-12-27-fbip-tree-update-performance.md), [`scale_add`](2026-12-27-simd-scale-add-throughput.md) 계획에서 한다.
- [Linux·ARM64 장비별 측정](2026-12-26-cpu-performance-linux-arm64.md)과 [LLM 자가 치유율](2026-12-26-llm-self-healing-remeasurement.md)

## 관련 계약과 설계

- 측정 규칙: [성능 목표](../quality/performance-targets.md#측정-규칙)
- 보고서 형식: [보고서 템플릿](../templates/report.md)
- 기존 도구: [`measure_baseline.py`](../../tests/benchmarks/language_features/measure_baseline.py), [벤치마크 안내](../../tests/benchmarks/README.md)

## 수정 계획

1. [ ] 비교할 작업, 런타임과 GPU 장치를 정하고 비교 구현의 알고리즘과 체크섬이 같은지 확인한다.
2. [ ] 부족한 Python·WASM·GPU 비교 구현과 측정 스크립트를 추가한다.
3. [ ] 15회 이상 교대 실행해 보고서를 작성한다.
4. [ ] 성능 목표 문서를 갱신하고 미달 항목을 해당 계획에 연결한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 측정 | 추가한 스크립트 | 체크섬 일치, 중앙값·범위·커밋·호스트·백엔드 기록 | 미실행 |
| 재현 | 보고서의 명령을 새 디렉터리에서 실행 | 같은 절차로 결과 생성 | 미실행 |
| 목표 문서 | 보고서와 대조 | 모든 값이 일치 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 호스트와 도구 버전이 다른 결과를 한 표에서 비교하지 않는다.
- 코드 생성을 바꾸지 않으므로 되돌릴 동작은 없다.

## 결과

등록만 했다. 기존 자료를 대조했으며 측정과 수정은 하지 않았다.

# Hotfix: `parser_scan`이 Windows에서 C의 90%에 못 미침

상태: `draft` | 담당: `미정` | 작성일: `2026-12-30`

## 문제

### 현재 동작

식 문자열을 읽어 계산하는 벤치마크가 [성능 목표](../quality/performance-targets.md)인 C `-O3`의 90–100%에 못 미친다. 다음은 Windows [로컬 테스트 보고서](../reports/local-tests/latest.md)와 그 Git 기록의 값이다. 프로세스 시작 시간을 뺀 5회 중앙값이다.

| 보고서의 기준 커밋 | Avocet(ms) | C(ms) | C 대비 |
| --- | ---: | ---: | ---: |
| `eb9b27f` | 23.08 | 19.56 | 84.8% |
| `f3e8b6e` | 49.21 | 20.95 | 42.6% |
| `faaf301` | 22.31 | 19.65 | 88.1% |
| `1e50947` | 22.42 | 19.08 | 85.1% |
| `0742df1` | 21.72 | 19.01 | 87.5% |
| `3600c45` | 23.22 | 19.74 | 85.0% |
| `5e5c602` | 24.88 | 19.08 | 76.7% |
| `6e596ee` | 22.37 | 19.41 | 86.8% |
| `03b187c` | 22.15 | 19.58 | 88.4% |

[0.1.1](../reports/benchmarks/v0.1.1-language-feature-performance-review.md#c와-비교한-cpu-벤치마크)에서는 103%, [0.1.3](../reports/release-validation/0.1.3-w7-release-candidate.md)에서는 87.0%였다.

2026-12-30에 Linux x86-64(AMD Threadripper PRO 5955WX, Clang 19)에서 0.1.7 개발 빌드(`b05c599`)를 15회 교대로 실행한 중앙값은 Avocet 19.86 ms(19.38–21.26), C 18.18 ms(17.61–19.61)였다. 시작 시간을 빼지 않은 비율은 91.5%다. 위 표와 조건이 달라 목표 달성으로 보지 않는다.

이 작업은 철회한 [RFC-0006](../rfcs/0006-self-hosting-compiler.md#철회에-따른-작업-이관)에서 옮겼다.

### 기대 동작

- 차이의 원인을 밝히고, 없앨 수 있는 비용을 없애 C 대비 90% 이상으로 올린다.
- 안전성 검사처럼 줄일 수 없는 비용이면 근거를 기록하고 사유를 공개한다.

### 재현

```sh
python tools/run-local-tests.py --speed
```

`parser_scan::timing_against_c_o3_and_rust_o3`의 결과를 본다. 프로그램은 [`parser_scan.avo`](../../tests/benchmarks/cpu/parser_scan.avo)와 [`parser_scan.c`](../../tests/benchmarks/cpu/parser_scan.c)다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 네이티브 Release에서 리스트를 한 원소씩 읽으며 분기하는 프로그램. 출력은 C와 같다.
- 원인 판단: 확인하지 않았다.
- 가설 1: 정수 오버플로 검사. 0.1.2에서 검사를 넣은 뒤 5.5–7.6% 느려졌다. 다만 산술 검사 분기만 우회한 비교는 2.6% 차이였고 시간 범위가 겹쳤다([측정](../reports/release-validation/0.1.2-w4-checked-integer-arithmetic.md#동일-cpu의-기준선과-실제-구현-비교)).
- 가설 2: 남은 리스트 범위 검사. 빌드 출력이 `cfg-bce=0/3`이다. Avocet의 CFG 최적화가 검사 3개를 하나도 지우지 못했다는 뜻이며, LLVM이 뒤에서 지웠는지는 확인하지 않았다.
- 가설 3: 측정 변동. 42.6%와 76.7%는 다른 실행과 크게 다르다.
- 명세상 제한인지 구현 결함인지: 성능 미달. 오버플로와 범위 검사는 명세의 요구다.

## 범위

### 포함

- `parse_stream`의 LLVM IR·기계어 분석과 남은 검사의 제거 가능성
- 15회 이상 교대 실행으로 다시 측정

### 제외

- 오버플로 검사와 범위 검사를 끄는 것
- 벤치마크 프로그램이나 C 비교 코드를 유리하게 바꾸는 것
- Debug(Cranelift)에서 0.1.0보다 약 5% 느려진 문제. [기술 부채](../roadmap/technical-debt.md)에 있다.

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [LLVM 백엔드](../design/codegen/llvm.md), [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md), [ADR-0007](../adr/0007-checked-integer-arithmetic.md)
- 기존 회귀 테스트·사례: [`benchmark_cpu_e2e`](../../crates/avocet-cli/tests/benchmark_cpu_e2e.rs)의 결과 검사

## 수정 계획

1. [ ] Windows와 Linux에서 같은 조건으로 15회 이상 교대 실행해 차이와 변동 폭을 확정한다.
2. [ ] LLVM IR과 기계어에서 반복 한 번의 명령을 C와 비교해 가설별 비용을 구한다.
3. [ ] 가장 큰 비용을 없애는 최소 수정을 구현한다. 내부 설계가 바뀌면 설계 문서를 먼저 고친다.
4. [ ] Cranelift와 WASM의 결과가 그대로인지 확인한다.
5. [ ] 성능 목표 문서의 최근 측정과 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 비용 분석 | LLVM IR과 기계어 비교 | 가설별로 판정 | 미실행 |
| 수정 효과 | 15회 이상 교대 실행 | C 대비 90% 이상, 또는 줄일 수 없는 비용의 근거 기록 | 미실행 |
| 다른 벤치마크 | `python tools/run-local-tests.py --speed` | 저하 없음 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 범위 검사 제거의 정확성, 오버플로 진단
- 실패 시 복구: 최적화만 되돌리고 분석 결과는 남긴다.

## 결과

등록만 했다. Linux에서 한 번 측정했으며 원인 조사와 수정은 하지 않았다.

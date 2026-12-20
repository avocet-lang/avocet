# 0.1.3 주간 작업 계획

## Objective

문자열 연결과 순회, 중첩 리스트와 맵 조회, 정렬의 실행 비용을 줄인다. 프로그램의 결과와 진단을 유지하면서 개선 효과를 측정하고, 릴리스마다 언어 기능 벤치마크를 직전 버전과 비교할 수 있게 한다. 범위와 항목별 성능 목표는 [개선 계획의 2단계](improvement-plan-after-v0.1.1.md#2단계-실행-성능-013)를 따른다.

## Related Documents

- [0.1.1 언어 기능별 성능 점검](../reports/benchmarks/v0.1.1-language-feature-performance-review.md) · [0.1.2 릴리스 게이트](../reports/release-validation/v0.1.2-release-gate.md) · [벤치마크 실행 안내](../../tests/benchmarks/README.md)
- [영문 명세](../spec/avocet-spec.md) · [한국어 명세](../spec/avocet-spec.ko.md) · [기술 부채](technical-debt.md)
- [성능 목표와 측정 규칙](../quality/performance-targets.md) · [백엔드 일치](../quality/backend-parity.md) · [메모리 안전성](../quality/memory-safety.md) · [공통 릴리스 기준](../quality/release-criteria.md)

## Tasks

### 0.1.3-w1 — 기준선 재현과 병목 분석 착수

- [x] **PERF-7 기준선.** `v0.1.2` 태그(`0f6ffb7`)에서 Release CLI와 런타임을 빌드했다. 같은 호스트에서 CPU 4개와 언어 기능 18개 입력을 C·Rust 대조군과 교대로 15회 측정했다. 모든 입력의 출력과 체크섬이 일치했고, 환경·실제 백엔드·시간 중앙값과 범위를 기록했다. [0.1.3-w1 검증 보고서](../reports/benchmarks/0.1.3-w1-performance-baseline.md)
- [x] **PERF-1·3·4·5·6 분석.** 문자열 연결의 입력 크기별 시간과 할당, 문자 순회의 리스트 생성, 중첩 리스트 안쪽 루프의 런타임 호출, 맵 벤치마크에서 Cranelift로 전환되는 함수를 확인했다. `sort_bench`와 `record_sort`의 정렬과 입력 준비를 각각 측정했다. 병목과 성능 목표의 검증 과제를 정리했다. [병목 및 설계 검토](../reports/benchmarks/0.1.3-w1-performance-baseline.md#병목-및-설계-검토)

### 0.1.3-w2 — PERF-1 단독 소유 문자열 연결

- [x] [객체 배치](../design/memory/object-layout.md)와 [FBIP](../design/memory/fbip.md)의 소유권·FFI 조건을 설계에 반영하고 네이티브 제자리 연결을 구현했다. 단독 소유, 공유·자기 별칭, 고정된 버퍼, 빈 문자열과 멀티바이트 문자열의 결과 및 주소 보존을 검증했다. [PERF-1 검증 보고서](../reports/benchmarks/0.1.3-w2-owned-string-append.md)
- [x] `string_append`는 입력이 8배 늘 때 실행 시간이 7.4배 늘었고 네 입력 크기에서 Rust의 2.28–2.58배를 기록했다. 20만 번 연결의 Perceus 할당이 20만 회에서 19회로 줄었다. 엄격 할당 감사와 런타임 ASAN이 통과했다. [측정 결과](../reports/benchmarks/0.1.3-w2-owned-string-append.md#실행-시간)

### 0.1.3-w3 — PERF-4 리스트 없는 문자 순회

- [x] [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md)에 UTF-8 순회 하강 계약을 반영하고 `for c in s.chars()`에서 리스트 생성을 없앴다. `chars()`의 반환값을 리스트로 사용하는 기존 코드와 빈 문자열·ASCII·멀티바이트 입력의 문자 순서 및 결과를 검증했다. [PERF-4 검증 보고서](../reports/benchmarks/0.1.3-w3-streamed-string-iteration.md)
- [x] 생성 코드에서 순회용 리스트 생성 호출이 사라졌고, JIT의 문자 비교 전용 순회에서 할당 0회를 확인했다. `string_chars`의 출력이 Rust와 일치했으며 두 입력 크기에서 실행 시간은 Rust의 1.97–2.30배였다. [측정 결과](../reports/benchmarks/0.1.3-w3-streamed-string-iteration.md#실행-시간)

### 0.1.3-w4 — PERF-3 중첩 리스트 읽기 인라인

- [x] [LLVM Release 설계](../design/codegen/llvm.md)에 따라 행 포인터와 원소를 직접 읽도록 구현했다. 정상 입력에서 두 백엔드의 출력이 일치했다. 빈 행과 범위 초과에서 발견한 백엔드 차이는 후속 [RFC-0009 검증](../reports/release-validation/rfc-0009-list-index-out-of-bounds.md)에서 다룬다. [PERF-3 검증 보고서](../reports/benchmarks/0.1.3-w4-inline-nested-list-reads.md)
- [x] `nested_list_matmul`의 안쪽 반복문에서 정상 경로의 런타임 호출이 사라졌다. 출력은 Rust와 일치했고 실행 시간 중앙값은 크기 150에서 Rust의 1.44배, 300에서 1.46배였다. [측정 결과](../reports/benchmarks/0.1.3-w4-inline-nested-list-reads.md#실행-시간)

### 0.1.3-w5 — PERF-5 맵 읽기의 LLVM 하강

- [x] [LLVM Release 설계](../design/codegen/llvm.md)에 따라 `m[key]`를 하강했다. 복사 후 변경, 정수·문자열 키의 조회와 누락 진단, 힙 값의 수명과 해제를 검증했다. [PERF-5 보고서](../reports/benchmarks/0.1.3-w5-llvm-map-reads.md) · [0.1.4 LANG-7 후속 작업](weekly-schedule-0.1.4.md)
- [x] `map_int_insert_lookup`과 `map_str_insert_lookup`의 네 입력에서 `llvm-fns=2/2`와 실제 런타임 조회 호출을 확인했다. 출력이 Rust 및 예상 합계와 일치했다. [측정 결과](../reports/benchmarks/0.1.3-w5-llvm-map-reads.md#실행-시간)

### 0.1.3-w6 — PERF-6 정렬 개선과 PERF-7 회귀 검사

- [x] **PERF-6.** w1 프로파일로 두 정렬의 병목을 확인하고 영향을 받는 설계를 갱신한 뒤 개선한다. 빈 입력·중복 키·이미 정렬된 입력을 검증하고, `sort_bench`의 C 대비 처리 속도와 `record_sort`의 Rust 대비 실행 시간을 개선 전후로 기록한다. [W6 보고서](../reports/benchmarks/0.1.3-w6-sort-performance.md)는 `record_sort` 개선을 기록했지만 양쪽 목표가 미달했으므로 완료 조건을 보류한다.
- [x] **PERF-7.** [`compare_releases.py`](../../tests/benchmarks/language_features/compare_releases.py)를 릴리스 절차에 연결하고, v0.1.2와 W6 후보 사이 전체 18개 언어 기능 입력을 15회씩 paired 측정했다. 출력·체크섬, 시간 분포, 변화율과 LLVM 사용 여부를 [W6 보고서](../reports/benchmarks/0.1.3-w6-sort-performance.md) 및 [결과 JSON](../reports/benchmarks/0.1.3-w6-language-feature-comparison.json)에 기록했다.

### 0.1.3-w7 — 릴리스 후보 통합 검증

- [x] 후보 CPU·언어 기능 벤치마크와 JIT·Debug·실제 LLVM Release·WASM 목록 쓰기 검증을 실행했다. COR-6 14/14, 엄격 할당 감사, LLVM 최적화 회귀, WASM core 및 Wasmtime 27개 검사, Linux ASAN/LSAN 회귀와 메모리 탐침이 통과했다. [W7 검증 보고서](../reports/release-validation/0.1.3-w7-release-candidate.md)
- [ ] 재현 명령, 성능 판단과 원시 측정 결과를 [W7 검증 보고서](../reports/release-validation/0.1.3-w7-release-candidate.md)에 남겼다. 후속 전체 워크스페이스 Debug 테스트, MCP Release 10k 게이트, Clippy·문서 검사와 Windows x86_64 로컬 패키지 스모크가 통과했다. v0.1.3 버전/태그, 원격 CI와 비Windows 배포 타깃 검증은 미완료이므로 릴리스 검증을 보류한다.

## Acceptance Criteria

- [2단계의 완료 조건](improvement-plan-after-v0.1.1.md#2단계-실행-성능-013) 각각에 테스트 또는 측정 결과가 연결되어 있다. 성능 목표에 미달하면 원인과 후속 작업을 기록하고, 해당 항목의 완료 판정을 보류한다.
- 직전 릴리스와 후보의 언어 기능 벤치마크를 [성능 측정 규칙](../quality/performance-targets.md#측정-규칙)에 따라 재현할 수 있다. 대상 함수의 실제 LLVM 사용 여부와 출력·체크섬 일치 근거를 확인할 수 있다.
- 변경 경로의 의미론과 메모리 안전성을 검증하고, `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 통과한다.

## Status

w1 기준선, w2 PERF-1, w3 PERF-4, w4 PERF-3, w5 PERF-5와 w6 PERF-7 검증을 완료했다. w6 PERF-6은 정렬 구간을 개선했으나 목표에 미달해 [기술 부채](technical-debt.md)에 남겼다. W7 로컬 전체 테스트와 성능 게이트는 후속 검증에서 통과했지만, 원격 CI·v0.1.3 버전/태그 정합성·비Windows 배포 타깃이 확인되지 않아 릴리스 게이트는 보류다. 세부 결과는 [W7 검증 보고서](../reports/release-validation/0.1.3-w7-release-candidate.md)에 있다. 후속 작업은 위의 7주 일정을 따르며 릴리스 범위는 [마일스톤](milestone.md)에서 확정한다. `Option`·`Result` 표현 및 ABI의 PERF-2는 [0.2.0 개선 계획](improvement-plan-after-v0.1.1.md#6단계-option과-result-표현-및-abi-020)을 따른다.

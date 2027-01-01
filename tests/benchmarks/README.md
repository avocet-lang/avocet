# 성능 및 AI 자가 치유 벤치마크 (`tests/benchmarks`)

Avocet의 핵심 성능 KPI와 바이브 코딩 효율을 정량적으로 추적하는 벤치마크 스위트입니다.

## 속도 테스트 실행

`python tools/run-local-tests.py --speed`는 시간을 재는 Rust 테스트를 모두 Release로 한 번에 하나씩 실행하고 결과를 출력합니다. 아래의 개별 스크립트와 `.avo` 프로그램은 포함하지 않습니다. [테스트 전략](../../docs/quality/testing-strategy.md#로컬-테스트)

## JSON 파싱 처리량 (Week 63)

`avocet run --release tests/benchmarks/cpu/json_decode.avo`는 73바이트 JSON 객체를 10만 번 역직렬화하고 결과의 체크섬을 검증한다. Windows x64에서 Cranelift로 실행했을 때 7,300,000바이트를 약 350ms에 처리했다(약 20 MiB/s). 출력의 바이트 수와 소요 시간으로 처리량을 다시 계산할 수 있다.

## 텐서 행렬곱 (Week 66)

[`tensor/matmul.avo`](tensor/matmul.avo)는 384×384 `f32` 텐서를 준비하고 첫 행렬곱의 값과 크기를 검증한다. 준비 실행 뒤 행렬곱을 다섯 번 수행한다. `AVOCET_BACKEND=cpu`와 `AVOCET_BACKEND=cuda`에서 같은 Release 실행 파일을 실행한다. CUDA 측정에는 호스트 텐서의 입력 업로드와 결과 읽기 시간이 포함된다.

Windows x64와 NVIDIA GeForce RTX 5080에서 CPU AVX는 19 ms, CUDA는 6 ms였다. CUDA 측정에서 HAL 추적은 다섯 번 모두 GPU에서 실행됐음을 확인했다. 호스트 코드는 Cranelift 대체 경로로 링크했고 런타임은 Rust Release 프로필로 빌드했다.

## 언어 기능별 Rust 비교

[`language_features/compare.py`](language_features/compare.py)는 문자열, 맵, `Result`, 중첩 리스트 등을 같은 알고리즘의 Rust 프로그램과 비교한다. [0.1.1 측정 결과](../../docs/reports/benchmarks/v0.1.1-language-feature-performance-review.md)

[`language_features/compare_releases.py`](language_features/compare_releases.py)는 직전 릴리스와 후보의 동일한 언어 기능 입력을 교대로 측정한다. 출력과 체크섬이 같아야 비교를 완료하며, 원시 시간 분포, 시작 비용 보정 결과와 LLVM 함수 수를 JSON으로 남긴다. [릴리스 절차](../../docs/guides/contributing/release-process.md#2-게이트를-기록한다)에서 사용한다.

[`language_features/iteration.avo`](language_features/iteration.avo)는 10만 원소의 직접 Range, eager Range/List/Map `enumerate()` workload다. 초기 실제 LLVM Release 측정과 출력 checksum은 [0.1.4-w6 반복 기준선](../../docs/reports/benchmarks/0.1.4-w6-iteration-baseline.md)에 기록했다. 이 절대 기준선은 paired 성능 회귀 게이트를 대체하지 않는다.

## 구조적 동등 비교 벤치마크 (0.1.7-w6, RFC-0019)

[`value_equality/measure_equality.py`](value_equality/measure_equality.py)는 List(동일·COW 공유·첫/중간/마지막 불일치·레코드/튜플/문자열 원소), 정적 중첩 Record(depth 1/4), Enum, 중첩 List, 단일·다중 재귀 Record(깊이 50k/200k, 이진 트리 depth 16/19), Map(크기·COW·불일치·문자열·레코드·중첩 Map) 24개 워크로드의 실행 시간과 최대 메모리(Peak RSS)를 두 빌드 간 15회 교대 측정하고 WASM(Wasmtime) 실행도 함께 측정한다. WASM의 Map 비교는 `0.1.7-w11`부터 실행된다. 측정 결과는 [0.1.7-w6 구조적 동등 비교 검증 보고서](../../docs/reports/release-validation/0.1.7-w6-structural-equality.md)에 있다.

## 표준 라이브러리 선언의 연결 (0.1.9-w8, RFC-0026)

[`stdlib_declarations/measure.py`](stdlib_declarations/measure.py)는 파일 읽기, JSON, URL, `Id` 속성, `std.par`의 프로그램 8개를 두 컴파일러로 빌드하고 번갈아 실행해 시간, 최대 메모리, 실행 파일 크기를 비교한다. 여덟 모듈로 된 패키지의 `check`, 첫 빌드, 수정 뒤 빌드 시간도 잰다. [측정 결과](../../docs/reports/benchmarks/0.1.9-stdlib-declarations-windows.md)

## WASM 메모리 관리와 Map (0.1.7-w11)

[`wasm_memory/`](wasm_memory)의 프로그램 7개는 WASM의 할당·해제, 리스트, 문자열과 Map의 삽입·조회·교체·순회·동등 비교 시간을 잰다. [측정 결과와 재현 방법](../../docs/reports/benchmarks/0.1.7-w11-wasm-memory-and-map.md)

## 실제 LLM 자가 치유 (Week 68)

[100개 과제 하네스와 재생 방법](self_healing/README.md) · [측정 보고서](../../docs/reports/benchmarks/week68-llm-self-healing-100-tasks.md)

## 핵심 검증 지표 (KPI)

| 영역 | 목표 지표 | 검증 시점 |
| :--- | :--- | :--- |
| **라이브러리 증분 빌드** | 1만 줄 기준 100 ms 미만 | 단일 함수 수정 시 Release **8.22 ms**, Debug **23.01 ms**. [측정 보고서](../../docs/reports/benchmarks/week24-incremental-build-10k-lines.md) |
| **MCP 가상 버퍼 검사 (`avocet_check`)** | `salsa` 캐시 기반 응답 시간 **10ms 미만** | Week 4 / Phase 3 (`avocet_query_symbol` **0.01ms**, `avocet_slice_context` **0.04ms**, 10k 수정 후 **0.63ms**; 30과제 평균 **0.09ms**) |
| **단위 테스트 JIT 실행 (`avocet test`)** | `bank_ok.avo` 네이티브 JIT **50ms 이내** | Week 3 (**0.84ms** Release) |
| **Release CPU 실행 속도** | C `-O3` 대비 90~100% | 네 프로그램 중 세 개가 목표 달성. [0.1.1 점검](../../docs/reports/benchmarks/v0.1.1-language-feature-performance-review.md#c와-비교한-cpu-벤치마크) |
| **SIMD 실행 속도** | 수치 연산 루프에서 수동 SIMD 코드와 동등 처리량 | 런타임 SIMD 실행과 MLIR 벡터 IR을 각각 검증했다. [Week 58 통합 성능 보고서](../../docs/reports/benchmarks/week58-cpu-and-simd-performance.md#simd) |
| **결정적 자동 패치·가드레일** | 2회 이내의 하네스 검증 | 고정 입력 **29/30 (96.7%)**, LLM 호출 0회. [측정 보고서](../../docs/reports/benchmarks/week36-ai-json-automatic-patches.md) |
| **아레나 캐시 지역성 (`std.arena`)** | 연속 슬롯 순회가 개별 힙 할당보다 빠름 | Week 49 ([측정 보고서](../../docs/reports/benchmarks/week49-arena-cache-locality.md): 삽입 순서 연결 **2.6배**, 전체 순회 **4.0배** vs `Box` 연결, 200만 노드; 무작위 연결은 동등) |

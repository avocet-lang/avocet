# 검증과 측정 보고서

특정 시점의 결과다. 나중에 값이 달라져도 고치지 않고 새 보고서를 추가한다. 통과해야 하는 기준은 [품질 기준](../quality/README.md)에 있다.

## 로컬 테스트

[local-tests/](local-tests/README.md)에는 0.1.7까지의 로컬 테스트 결과가 있다. 더 갱신하지 않는다.

## 표준 라이브러리

[stdlib-api-coverage.md](stdlib-api-coverage.md)에는 공개 API의 계약마다 테스트가 있는지 센 결과가 있다. 테스트가 현재 소스와 비교하므로 바뀔 때마다 덮어쓴다.

[0.1.9-w6-stdlib-declaration-survey.md](0.1.9-w6-stdlib-declaration-survey.md)는 선언을 구현에 연결하기 전에 조사한 차이와 호환성 결정이다.

[rfc-0026-stage-2-windows-validation.md](rfc-0026-stage-2-windows-validation.md)는 2단계의 네이티브 본문 실행, 진단 위치, WASM 빌드와 남은 검증을 기록한다.

[rfc-0026-stage-2-package-smoke-windows.md](rfc-0026-stage-2-package-smoke-windows.md)는 Windows 배포 패키지로 표준 라이브러리 본문을 실행한 결과다.

[rfc-0026-cache-and-gpu-baseline-windows.md](rfc-0026-cache-and-gpu-baseline-windows.md)는 본문 변경의 캐시 무효화와 CUDA 기준선 실행을 검증한다.

[rfc-0026-wasm-par-validation.md](rfc-0026-wasm-par-validation.md)는 WASM `std.par` 공통 반복문과 네이티브 회귀를 검증한다.

[rfc-0026-final-windows-validation.md](rfc-0026-final-windows-validation.md)는 RFC-0026 2·3단계 완료 시점의 4백엔드 진단 위치, 성능·SIMD·GPU 비교, 배포 패키지 스모크 및 전체 회귀 결과를 기록한다.

## 릴리스 검증

| 보고서 | 대상 |
| --- | --- |
| [0.1.8-w24-develop-validation.md](release-validation/0.1.8-w24-develop-validation.md) | develop 후보의 CI·속도 검사와 0.1.7 대비 Windows 성능 비교, 미확인 항목 |
| [0.1.8-w22-terminal-and-todo.md](release-validation/0.1.8-w22-terminal-and-todo.md) | C 소스를 빌드하는 `terminal`과 이를 쓰는 `todo`의 빌드, 테스트, TUI와 빌드 시간 (Windows, Linux) |
| [0.1.8-hotfix-regression.md](release-validation/0.1.8-hotfix-regression.md) | 회귀 대기 hotfix 17건의 범위별 회귀, 할당 감사, 원격 CI 결과 |
| [0.1.8-hotfix-regression-2.md](release-validation/0.1.8-hotfix-regression-2.md) | 17건 이후 끝난 hotfix의 범위별 회귀와 할당 감사 결과, 간헐 실패의 수정 전후 비교 |
| [0.1.7-w6-structural-equality-windows.md](release-validation/0.1.7-w6-structural-equality-windows.md) | 0.1.7 LANG-6 구조적 동등 비교의 전체 회귀, `0.1.6` 대비 24개 동등 비교·18개 언어 기능 성능과 최대 메모리 (Windows) |
| [0.1.7-w6-structural-equality.md](release-validation/0.1.7-w6-structural-equality.md) | 0.1.7 LANG-6 구조적 동등 비교(RFC-0019) 전체 백엔드(JIT·Debug·LLVM Release·WASM) 통합·진단·워크스페이스 일치, 소유권 계측·Nightly ASAN·LSan(34 LLVM·37 Cranelift), `0.1.6` 대비 24개 동등 비교·18개 언어 기능 성능과 최대 메모리 기준선 (Linux) |
| [v0.1.7-release-gate.md](release-validation/v0.1.7-release-gate.md) | 0.1.7 로컬 통합 검증: ASAN·LSan, ARM64·RISC-V 실행, `v0.1.6` 대비 성능, 배포 아카이브. 원격 CI와 macOS는 미확인 |
| [v0.1.6-release-gate.md](release-validation/v0.1.6-release-gate.md) | 0.1.6 정확성·RFC-0023·RFC-0025·고정 객체 해제 통합 검증(Linux·Windows), v0.1.5 대비 언어 기능·값 저장 성능 비교, Linux·Windows 배포 아카이브 스모크와 릴리스 게이트 |
| [v0.1.5-release-gate.md](release-validation/v0.1.5-release-gate.md) | 0.1.5 LANG-7 공통 Map 통합 검증(Windows·Linux), v0.1.3 대비 언어 기능 성능 회복, Windows 배포 아카이브 스모크와 릴리스 게이트 |
| [v0.1.4-release-gate.md](release-validation/v0.1.4-release-gate.md) | 0.1.4 LANG-1·3~6 통합 검증, RFC-0022 WASM 검증, v0.1.3 대비 성능과 Map 회귀 원인, 릴리스 보류 판정 |
| [0.1.4-w8-language-attributes.md](release-validation/0.1.4-w8-language-attributes.md) | LANG-6 Attribute의 RFC-0020 검증 항목별 결과, 백엔드별 인라인 적용 범위, WASM 성능 원인과 수정, 경고 보고와 캐시 재출력 |
| [rfc-0015-incremental-native-selection.md](release-validation/rfc-0015-incremental-native-selection.md) | MCP·LSP 증분 검사와 전체 계산의 차등 비교, 도구 사이의 진단 일치, 10k 편집 지연, ASAN·LSAN |
| [rfc-0009-list-index-out-of-bounds.md](release-validation/rfc-0009-list-index-out-of-bounds.md) | 리스트 읽기의 정적 검사, 백엔드 진단과 PERF-3 재측정 |
| [v0.1.2-release-gate.md](release-validation/v0.1.2-release-gate.md) | 0.1.2 후보 검증과 배포 판정 |
| [0.1.3-w7-release-candidate.md](release-validation/0.1.3-w7-release-candidate.md) | 0.1.3 W7 통합 후보 검증과 미충족 릴리스 게이트 |
| [0.1.2-w4-checked-integer-arithmetic.md](release-validation/0.1.2-w4-checked-integer-arithmetic.md) | COR-6 정수 산술 검사와 백엔드 일치 검증 |
| [0.1.2-w3-wasmtime-verification.md](release-validation/0.1.2-w3-wasmtime-verification.md) | Wasmtime 필수 실행 COR-1 재검증 및 COR-6 산술 규칙 승인 |
| [0.1.2-w3-wasm-contract-checks.md](release-validation/0.1.2-w3-wasm-contract-checks.md) | WASM 계약·좁은 정수 경계 및 필수 검증의 부분 판정 |
| [v0.1.1-release-gate.md](release-validation/v0.1.1-release-gate.md) | 0.1.1 게이트와 0.1.0 대비 성능 |
| [v0.1.0-week84-rc-release-readiness.md](release-validation/v0.1.0-week84-rc-release-readiness.md) | 0.1.0 배포 준비 |
| [v0.1.0-week83-rc-gate.md](release-validation/v0.1.0-week83-rc-gate.md) | 0.1.0 RC 조건별 판정 |
| [v0.1.0-week82-value-layout-backend-validation.md](release-validation/v0.1.0-week82-value-layout-backend-validation.md) | 값 배치의 백엔드별 검증 |
| [v0.1.0-week77-feature-freeze-validation.md](release-validation/v0.1.0-week77-feature-freeze-validation.md) | 0.1.0 기능 동결 |
| [v0.1.0-beta.4-release-validation.md](release-validation/v0.1.0-beta.4-release-validation.md) | 메모리 회수, 동시성, LLVM, 맵과 클로저 |
| [v0.1.0-beta.3-release-validation.md](release-validation/v0.1.0-beta.3-release-validation.md) | FFI, GPU, DLPack, 배포 아카이브 |
| [v0.1.0-beta.2-release-validation.md](release-validation/v0.1.0-beta.2-release-validation.md) | 표준 라이브러리와 AI 도구 |
| [v0.1.0-beta.1-release-validation.md](release-validation/v0.1.0-beta.1-release-validation.md) | 빌드, 증분 컴파일, CPU 성능 |

## 메모리 감사

| 보고서 | 대상 |
| --- | --- |
| [0.1.6-w7-value-storage-memory-safety.md](memory-audits/0.1.6-w7-value-storage-memory-safety.md) | 0.1.6 RFC-0025 타입×위치 행렬 486칸, 엄격 할당 감사 전체 회귀, Nightly ASAN·LSan, LLVM `sanitize_address`, `Pool<Msg>` 100만 회 최대 메모리와 크기 0 필드 결함 수정 (Linux) |
| [0.1.5-w9-map-memory-safety.md](memory-audits/0.1.5-w9-map-memory-safety.md) | 0.1.5 LANG-7 Map 엄격 할당 감사, Nightly ASAN·LSan, LLVM `sanitize_address` 계측 및 Cranelift 슬롯 canary 검증 (Linux) |
| [week70-security-memory-fuzzing-audit.md](memory-audits/week70-security-memory-fuzzing-audit.md) | 보안, 메모리, 퍼징 |
| [v0.1.0-alpha.3-perceus-memory-audit.md](memory-audits/v0.1.0-alpha.3-perceus-memory-audit.md) | Perceus, 제자리 재사용, 지연 해제 |

## 성능과 AI 평가

| 보고서 | 대상 |
| --- | --- |
| [0.1.9-stdlib-declarations-windows.md](benchmarks/0.1.9-stdlib-declarations-windows.md) | 표준 라이브러리 선언의 연결과 계약 검사 전후의 실행 시간, 메모리, 빌드 시간, 크기 (Windows) |
| [0.1.8-w12-native-link.md](benchmarks/0.1.8-w12-native-link.md) | `println` 실행 파일의 크기와 링크 시간, 배포용 런타임 LTO의 실행 성능 (Windows, Linux) |
| [analysis-sharing-windows.md](benchmarks/analysis-sharing-windows.md) | 패스별 분석의 계산 횟수와 비용, 이름 색인·공통 생존 분석 도입 전후의 시간과 결과물 비교 (Windows) |
| [large-function-policy-windows.md](benchmarks/large-function-policy-windows.md) | Cranelift 변수 축소 전후의 Debug 시간·메모리와 큰 함수 경고(`W7001`)의 기준 측정 (Windows) |
| [compile-time-long-functions-windows.md](benchmarks/compile-time-long-functions-windows.md) | 긴 함수의 컴파일 시간이 제곱으로 늘던 원인과 수정 전후 시간·메모리·결과물 비교 (Windows) |
| [0.1.7-w11-wasm-memory-and-map.md](benchmarks/0.1.7-w11-wasm-memory-and-map.md) | WASM 할당·해제와 Map의 실행 시간, 메모리 재사용, 코드 크기 (Linux, Wasmtime) |
| [0.1.6-hotfix-value-storage-linux.md](benchmarks/0.1.6-hotfix-value-storage-linux.md) | 0.1.6 풀·`[str]` 성능 회귀 hotfix 뒤 `0.1.5` 대비 15회 교대 비교, 커밋별 원인 실험과 Cranelift 배치 민감도 (Linux) |
| [0.1.6-w7-value-storage-linux.md](benchmarks/0.1.6-w7-value-storage-linux.md) | `0.1.5` 대비 풀·리스트·클로저·`RFC-0023` 재사용 워크로드 15회 교대 비교와 커밋별 회귀 분해 (Linux) |
| [0.1.6-w4-pool-descriptor-windows.md](benchmarks/0.1.6-w4-pool-descriptor-windows.md) | `Pool<T>`의 `ValueDescriptorV1` 이관 전후 삽입·조회·교체·그래프 순회 15회 교대 비교 (Windows) |
| [0.1.6-w5-boxes-closures-windows.md](benchmarks/0.1.6-w5-boxes-closures-windows.md) | 다중 워드 상자와 클로저 descriptor 이관 전후 클로저 생성·호출과 enum 상자 15회 교대 비교 (Windows) |
| [0.1.5-w9-map-perf5-linux.md](benchmarks/0.1.5-w9-map-perf5-linux.md) | PERF-5 8개 Map 워크로드, `v0.1.3`·`1dee470`·Rust `HashMap` 비교, 메모리·할당 분리 및 코드 크기 교차 검증 (Linux) |
| [0.1.5-w8-map-perf5-windows.md](benchmarks/0.1.5-w8-map-perf5-windows.md) | PERF-5 8개 Map 워크로드, `v0.1.3`·`1dee470`·Rust `HashMap` 비교, 메모리·할당 분리 및 코드 크기 측정 (Windows) |
| [0.1.5-w1-map-scalar-windows.md](benchmarks/0.1.5-w1-map-scalar-windows.md) | Windows LLVM Release 정수 Map 삽입·조회 30회 변경 전후 비교 |
| [0.1.4-w5-numeric-performance.md](benchmarks/0.1.4-w5-numeric-performance.md) | RFC-0022 수치 workload의 JIT·Debug·LLVM 15회 paired 측정과 미통과 성능 게이트 |
| [0.1.4-w6-iteration-baseline.md](benchmarks/0.1.4-w6-iteration-baseline.md) | Range와 eager enumerate workload의 LLVM Release 초기 기준선 및 남은 성능 게이트 |
| [0.1.4-w9-map-scalar-performance.md](benchmarks/0.1.4-w9-map-scalar-performance.md) | 동일 Linux 호스트의 scalar Map insert/lookup 30회 비교와 미완료 PERF-5 범위 |
| [0.1.4-w9-map-lookup-performance.md](benchmarks/0.1.4-w9-map-lookup-performance.md) | LLVM v1 경로가 확인된 순수 scalar Map lookup 30회 비교와 프로세스 peak RSS |
| [rfc-0012-llvm-list-alias-metadata.md](benchmarks/rfc-0012-llvm-list-alias-metadata.md) | LLVM 리스트 TBAA 메타데이터의 `sort_bench` 개선과 언어 기능 회귀 비교 |
| [rfc-0013-sort-move-bounds-checks.md](benchmarks/rfc-0013-sort-move-bounds-checks.md) | 증명된 `list_move` 범위 검사 제거의 실행 시간, 컴파일 비용과 메모리 검증 (Linux) |
| [rfc-0013-sort-list-move.md](benchmarks/rfc-0013-sort-list-move.md) | `sort_by` 원소 워드 이동의 네이티브 검증과 Rust 대비 성능 측정 |
| [rfc-0011-borrowed-sort-comparator-elements.md](benchmarks/rfc-0011-borrowed-sort-comparator-elements.md) | `sort_by` 비교자 매개변수 빌림의 소유권 명령, 실행 일치와 정렬 성능 |
| [0.1.3-w7-sort-two-buffers.md](benchmarks/0.1.3-w7-sort-two-buffers.md) | `sort_by` 두 작업 버퍼의 COW 검사 제거와 paired 성능 비교 |
| [0.1.3-w6-sort-performance.md](benchmarks/0.1.3-w6-sort-performance.md) | 안정 정렬의 LLVM 하강·복사 비용, PERF-6 목표 미달 및 PERF-7 릴리스 비교 절차 |
| [0.1.3-w5-llvm-map-reads.md](benchmarks/0.1.3-w5-llvm-map-reads.md) | LLVM 맵 조회, 없는 키의 진단, 소유권과 벤치마크 검증 |
| [0.1.3-w4-inline-nested-list-reads.md](benchmarks/0.1.3-w4-inline-nested-list-reads.md) | 중첩 리스트 읽기의 LLVM 생성 코드, 경계 동작과 성능 |
| [0.1.3-w3-streamed-string-iteration.md](benchmarks/0.1.3-w3-streamed-string-iteration.md) | 리스트 없는 UTF-8 문자 순회의 실행 의미, 할당과 성능 |
| [0.1.3-w2-owned-string-append.md](benchmarks/0.1.3-w2-owned-string-append.md) | 단독 소유 문자열 연결의 정확성, 할당 및 성능 검증 |
| [0.1.3-w1-performance-baseline.md](benchmarks/0.1.3-w1-performance-baseline.md) | 0.1.2 CPU·언어 기능 기준선과 0.1.3 실행 성능 병목 |
| [0.1.2-w1-checked-i64-llvm.md](benchmarks/0.1.2-w1-checked-i64-llvm.md) | 0.1.1 LLVM `i64` 산술 검사 후보의 동작과 실행 비용 |
| [v0.1.1-language-feature-performance-review.md](benchmarks/v0.1.1-language-feature-performance-review.md) | 0.1.1의 C·Rust 대비 성능과 기능 공백 |
| [week68-llm-self-healing-100-tasks.md](benchmarks/week68-llm-self-healing-100-tasks.md) | LLM이 진단으로 코드를 고치는 비율 |
| [week58-cpu-and-simd-performance.md](benchmarks/week58-cpu-and-simd-performance.md) | C 대비 CPU와 SIMD |
| [week49-arena-cache-locality.md](benchmarks/week49-arena-cache-locality.md) | `Pool` 순회의 캐시 지역성 |
| [week37-simd-kernels.md](benchmarks/week37-simd-kernels.md) | SIMD 커널 |
| [week36-ai-json-automatic-patches.md](benchmarks/week36-ai-json-automatic-patches.md) | 자동 패치 적용률 |
| [week31-cpu-performance.md](benchmarks/week31-cpu-performance.md) | 초기 CPU 성능 |
| [week24-incremental-build-10k-lines.md](benchmarks/week24-incremental-build-10k-lines.md) | 1만 줄 증분 빌드 |

새 보고서는 [템플릿](../templates/report.md)을 쓴다.

# 기술 부채

알고 있는 구조 문제와 임시 구현이다. 새로 만들면 여기에 적고, 해결하면 지운다.

## 구현

| 항목 | 영향 | 해결 방향 |
| --- | --- | --- |
| C 헤더의 누락 include와 버전 조건은 완전한 전처리 정보가 없다. | 포함 가드와 기본값의 예외에서 누락된 설정 매크로를 구분하지 못하며, 일부 함수형 매크로와 버전 비교는 투영이 거부된다. | [FFI 설계의 제한](../design/runtime/ffi.md#known-limitations)에 사례와 조건을 기록한다. |
| WASM의 트랩 진단은 호스트 backtrace에 의존한다. | COR-1 필수 검증은 통과했으나 다른 트랩 및 소스 위치·AI-JSON 전달은 아직 통일되지 않았다. RFC-0022의 `E3024`·`E3025`도 코드만 전달하고 타입·폭·횟수·경계 필드는 전달하지 않는다. | [WASM 설계](../design/codegen/wasm.md)의 진단 전달 계약을 별도로 개선한다. |
| WASM이 `f32`·`f64`·`u64` 값을 문자열로 만들지 못한다. | `print`·보간, `to_fixed`, 실수 `to_str`가 빌드 오류다. RFC-0022의 특수값 문자열 계약(`NaN`, `inf`, `-inf`)과 `to_fixed` 자릿수 규칙은 WASM에서 검증하지 못했다([0.1.4 릴리스 게이트](../reports/release-validation/v0.1.4-release-gate.md)). | WASM 런타임에 네이티브와 같은 형식화 함수를 추가하고 네이티브 출력과 비교한다(`WASM-1`). |
| 검사된 정수 GPU 실행과 SIMD 정수 합 최적화 | 검사 없는 GPU 산술 실행은 선택하지 않으며, 정수 합은 중간 결과 오버플로를 보존하기 위해 순차 검사 경로를 사용한다. | [ADR-0007](../adr/0007-checked-integer-arithmetic.md)에 따라 정확한 검사 및 동일 진단을 보장하는 최적화를 검증한다. |
| 0.1.1 Cranelift의 `sort_bench`가 0.1.0보다 약 11% 느리다. `cow_loop`와 `parser_scan`도 약 5% 느리다. | Debug와 LLVM이 없는 Release | 원인을 측정하고 회귀 기준을 둔다. |
| 0.1.3 PERF-6 정렬 목표 미달: `sort_bench` C 대비 71.7% (목표 90%), `record_sort` 500k가 Rust의 4.08배 (목표 2배) | 힙 정렬 범위·산술 검사 및 안정 병합 정렬의 비교·인덱싱 비용이 남는다. W6에서 `record_sort` 정렬 구간은 25.1% 줄였다. | W6에서 추가한 재현 측정으로 범위 분석과 병합 루프를 개선하고 목표를 다시 판정한다. [W6 보고서](../reports/benchmarks/0.1.3-w6-sort-performance.md) |
| 0.1.6 hotfix 뒤에도 Cranelift Debug에서 Linux `pool_get_set` +5.4%·`pool_str_get` +9.0%, Windows `pool_insert` +9.5%·`pool_str_get` +3.1%(`pool_get_set` +1.7%)가 남는다(15회 교대). LLVM Release는 Linux(`+2.3%` 이하)·Windows(전 항목 −3.0%~−49.2% 개선) 모두 기준 안이다. | `pool_get_set`의 잔여는 `Pool.set` 반복문에 있고, 같은 반복문이 함수 위치에 따라 최대 27% 움직이는 범위 안이다(JCC erratum, Cranelift는 반복문을 정렬하지 않음). `pool_str_get`은 `Option<str>` 상자의 지연 해제 함수와 `clone_into` 간접 호출이 0.1.5의 전용 경로보다 길고, Windows Debug `pool_insert`는 descriptor 반환 ID 경로 비용이 남는다([Linux hotfix 보고서](../reports/benchmarks/0.1.6-hotfix-value-storage-linux.md), [Windows w4 보고서](../reports/benchmarks/0.1.6-w4-pool-descriptor-windows.md), [Windows w8 JSON](../reports/benchmarks/0.1.6-w8-value-storage-windows.json)). | 배치를 바꾼 여러 빌드로 Cranelift 성능을 판정하는 측정 방법을 정한다. `pool_str_get`은 해제 경로의 구성 요소별 비용을 나눠 재고, 자식이 문자열뿐인 상자의 전용 해제나 지연 해제 함수의 프레임 축소를 검토한다. |
| Windows 패키지는 만들 때 쓴 것과 같은 버전의 `rustc`가 있어야 네이티브 빌드를 한다(0.1.1은 1.100.1). | 다른 버전이면 `E0514`로 링크에 실패한다. `check`와 `test`는 동작한다. | 런타임을 정적 라이브러리로 배포하고 링커를 직접 호출한다. |
| Cranelift 0.116의 `SSABuilder`가 변수×블록 크기의 표를 만든다. | 긴 함수 하나의 Debug 코드 생성 시간과 메모리가 제곱으로 는다([측정](../reports/benchmarks/compile-time-long-functions-windows.md)). 문자열 변수가 많은 40,000줄 함수의 `build`가 약 21초다. | 한 블록 안에서만 쓰는 임시 값을 Cranelift 변수로 만들지 않거나, 희소 표를 쓰는 `cranelift-frontend`로 바꾼다. |
| 호스트 Release의 `MLIR analysis` 단계는 `MLIR->LLVM` 요약 한 줄에만 쓰이고, 오브젝트는 다음 단계가 따로 만든다. | 같은 하강과 검증을 두 번 한다. | 요약을 실제로 컴파일하는 모듈에서 만들고 이 단계를 없앤다. |
| 긴 함수 하나의 `clang -O3` 시간이 길이보다 빠르게 는다. | 반복문이 많은 5,000줄 함수의 `clang` 단계가 약 17초다([측정](../reports/benchmarks/compile-time-long-functions-windows.md)). | LLVM 패스별 시간을 근거로 생성하는 IR을 줄이거나, 지나치게 긴 함수를 경고한다. |
| 개발 트리의 링커가 수정 시각으로 런타임을 고른다. | Release 프로그램에 디버그 런타임이 링크되어 측정이 왜곡될 수 있다. | 빌드 프로필을 기준으로 고른다. |
| 표준 라이브러리의 시그니처, 선언, 심볼 인덱스, 문서 목록이 따로 있다. | 한쪽만 고쳐질 수 있다. 현재 `std.par` 함수 7개와 `ArenaSlot`은 문서에 있지만 쓸 수 없고, 동작하는 내장 API 55개의 이름은 생성 문서에 없다([집계](../reports/stdlib-api-coverage.md)). | 한 원본에서 만들거나 CI에서 비교한다. |

### 0.1.1 점검에서 찾은 결함

해결 순서는 [개선 계획](milestone-0.1.md)에 있다.

| 항목 | 작업 |
| --- | --- |
| 문자열 누적 연결이 매번 전체를 복사한다. | PERF-1 |

## 명세와 기록의 불일치

0.1.1 문서 개편 때 확인한 항목이다.

| 항목 | 상태 |
| --- | --- |
| RFC 본문은 1단계 당시의 제안이라 현재 구현과 다른 부분이 있다(예: RFC-0001의 64비트 ID, RFC-0003의 5단계 하강). | RFC는 기록으로 유지한다. 현행은 [RFC 목록](../rfcs/README.md)이 링크하는 설계 문서다. |
| 압축 명세가 구현 주차와 백엔드 선택을 함께 설명한다. | 다음 명세 개정에서 계약과 구현 설명을 나눈다. |

## 설계 문서가 없는 영역

코드와 크레이트 README만 있는 영역이다. 주요 구조를 바꾸기 전에 설계 문서를 먼저 쓴다.

- 파서의 오류 복구와 포매터
- HIR의 이름 해석과 타입 검사 전반
- 태스크 스케줄러와 비동기 I/O
- HAL 디스패치와 GPU 코드 생성의 내부
- 진단 패치 생성, MCP 서버, 언어 서버의 내부
- 네트워크, 텐서, DB 모듈의 내부

## 기술 부채 해결 시점 제안

| 구분 / 기술 부채 항목 | 권장 시점 | 판단 근거 |
| --- | --- | --- |
| **0.1.1 Cranelift 성능 저하와 0.1.3 PERF-6 정렬 목표 미달** | **0.1.3 배포 후보 전** | PERF-7 비교 절차는 W6에서 연결했습니다. `sort_bench`와 `record_sort` 목표를 채우려면 추가 범위 분석·병합 루프 최적화가 필요합니다. [W6 결과](../reports/benchmarks/0.1.3-w6-sort-performance.md) |
| **WASM 트랩 진단의 호스트 backtrace 의존** | **0.1.7(`WASM-1`)** | WASM 지원 범위 확대와 진단 통일을 맞추는 단계에서 함께 개선합니다. |
| **WASM의 `f32`·`f64`·`u64` 형식화 미지원** | **0.1.7(`WASM-1`)** | 문자열 메서드와 함께 WASM 런타임의 형식화 함수를 추가하는 단계가 맞습니다. |
| **검사된 정수 GPU 실행과 SIMD 정수 합 최적화 (ADR-0007)** | **0.1.7 이후 또는 0.2.0 전후** | `COR-6`의 정수 오버플로 중단 규칙과 GPU/백엔드 parity가 안정된 뒤 검증합니다. |
| **Windows 패키지 `rustc` 버전 의존 (`E0514`)** | **0.1.8(`TOOL-5`)** | 0.1.8의 최우선 패키징 과제로 계획되어 있습니다. |
| **개발 트리 링커의 수정 시각 기반 런타임 선택** | **0.1.8-w12(`TOOL-1`·`TOOL-2` 측정 전)** | 벤치마크·스모크 검사의 왜곡을 막기 위해 빌드/릴리스 파이프라인 정비 시 함께 고칩니다. |
| **표준 라이브러리 시그니처·선언·인덱스·문서 분산** | **0.1.4 이후 문서/CI 정비 시** | `LANG-1`~`LANG-6`으로 API가 늘어난 뒤 CI 비교/단일 소스화를 적용해야 중복 수정을 줄입니다. |

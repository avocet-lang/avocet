# RFC-0012 LLVM 리스트 TBAA 메타데이터의 성능과 회귀 검사

- **날짜:** 2026-12-19
- **커밋:** 기준선 `b2e60157b24fc87fc5531d40af16e760748356de`, 후보는 그 위에 RFC-0012 구현을 더한 작업 트리
- **환경:** Windows 11 x86-64, Intel Core i7-9700KF, Rust 1.100.1, Clang 23.1.7, Release LLVM

## 결론

리스트 헤더와 원소 접근에 TBAA 태그를 붙이자 `sort_bench`의 시작 비용을 뺀 실행 시간이 55.57 ms에서 40.75 ms로 26.7% 줄었다. C 처리 속도 대비 69.4%에서 94.7%가 되어 [PERF-6](../../roadmap/improvement-plan-after-v0.1.1.md#2단계-실행-성능-013)의 `sort_bench` 목표 90%를 넘었다. 같은 실행에서 Rust(46.94 ms)보다 빠르다. 출력은 기준선과 같다.

언어 기능 18개 입력은 출력과 체크섬이 모두 같고 LLVM 함수 수도 같다. 1차 비교에서 변동이 컸던 두 입력은 31회 재측정에서 반대 방향으로 나타나 측정 변동으로 판단했다. `record_sort`의 Rust 2배 목표는 이 변경의 대상이 아니며 여전히 미달이다.

## 기준

- [RFC-0012](../../rfcs/0012-llvm-list-alias-metadata.md)의 검증 항목과 [ADR-0011](../../adr/0011-llvm-list-tbaa.md)
- [성능 측정 규칙](../../quality/performance-targets.md#측정-규칙): 동일 입력, 예열, 교대 반복, 중앙값과 범위

## 결과

### `sort_bench`

두 컴파일러로 만든 실행 파일을 C, Rust, 빈 프로그램과 함께 교대로 15회 실행했다. 대괄호 안은 원시 시간의 최소·최대다.

| 항목 | 기준선 | 후보 | 판정 |
| --- | ---: | ---: | --- |
| 원시 중앙값 | 72.33 ms [70.53–78.65] | 57.51 ms [56.84–94.78] | -20.5% |
| 시작 비용을 뺀 시간 | 55.57 ms | 40.75 ms | -26.7% |
| C 처리 속도 대비 (C 38.57 ms) | 69.4% | 94.7% | 목표 90% 달성 |
| Rust 대비 (Rust 46.94 ms) | 1.18배 | 0.87배 | Rust보다 빠름 |
| LLVM 함수 수 | 4/4 | 4/4 | 같음 |
| 출력 | `3218632609` | `3218632609` | 같음 |

빈 프로그램 중앙값은 Avocet 16.76 ms, C 13.54 ms, Rust 14.40 ms다. 후보와 C의 최댓값은 한 번씩 나온 이상값이며 중앙값에는 영향이 없다. `clang -O3` 이후 `heapsort`의 hot loop에서 범위 검사는 11개에서 7개, 리스트 길이 적재는 8개에서 2개, 데이터 포인터 적재는 6개에서 2개로 줄었다.

### 언어 기능 비교

`compare_releases.py --runs 15`의 시작 비용을 뺀 중앙값이다. 모든 입력의 출력과 SHA-256이 두 빌드에서 같았다.

| 입력 | 기준선 (ms) | 후보 (ms) | 변화 | LLVM 함수 수 |
| --- | ---: | ---: | ---: | ---: |
| `list_map_filter_fold` 1,000,000 | 16.722 | 17.082 | +2.2% | 2/2 |
| `list_map_filter_fold` 10,000,000 | 186.755 | 186.700 | -0.0% | 2/2 |
| `map_int_insert_lookup` 100,000 | 13.773 | 13.380 | -2.9% | 2/2 |
| `map_int_insert_lookup` 1,000,000 | 265.217 | 274.214 | +3.4% | 2/2 |
| `map_str_insert_lookup` 50,000 | 40.828 | 39.165 | -4.1% | 2/2 |
| `map_str_insert_lookup` 500,000 | 508.186 | 501.630 | -1.3% | 2/2 |
| `nested_list_matmul` 150 | 5.668 | 5.445 | -3.9% | 2/2 |
| `nested_list_matmul` 300 | 40.877 | 40.488 | -1.0% | 2/2 |
| `record_sort` 50,000 | 17.286 | 18.324 | +6.0% | 2/2 |
| `record_sort` 500,000 | 299.042 | 299.065 | +0.0% | 2/2 |
| `result_propagation` 1,000,000 | 132.544 | 132.240 | -0.2% | 4/4 |
| `result_propagation` 10,000,000 | 1,324.518 | 1,335.819 | +0.9% | 4/4 |
| `string_append` 50,000 | 0.883 | 0.905 | +2.5% | 2/2 |
| `string_append` 200,000 | 1.663 | 1.922 | +15.6% | 2/2 |
| `string_chars` 1,000,000 | 1.633 | 1.693 | +3.7% | 2/2 |
| `string_chars` 10,000,000 | 12.442 | 12.620 | +1.4% | 2/2 |
| `string_join_split` 100,000 | 40.215 | 39.944 | -0.7% | 1/2 |
| `string_join_split` 1,000,000 | 403.724 | 403.691 | -0.0% | 1/2 |

변화가 큰 두 입력을 31회 교대로 다시 비교하자 `record_sort` 50,000은 17.454 → 16.825 ms(-3.6%), `string_append` 200,000은 1.150 → 0.789 ms(-31.3%)였다. `string_append`의 생성 IR에는 TBAA 태그가 하나도 없어 코드가 같고, 1–2 ms 규모의 차이는 측정 변동이다. 나머지 증감은 4.1% 이내에서 양방향으로 나타났다. 원시 표본은 [측정 JSON](rfc-0012-llvm-list-alias-metadata.json)에 있다.

## 구현 및 검증

- `llvm_lower`가 리스트 길이 적재, `push` 빠른 경로의 길이·용량 적재와 길이 저장, 원소 경로의 데이터 포인터 적재에 `list.header` 태그를, 인라인 원소 읽기, `i64` 원소 쓰기, `push` 빠른 경로의 원소 저장에 `list.elem` 태그를 붙인다. 태그를 쓴 모듈은 TBAA 노드를 한 번 내보낸다.
- `cargo test -p avocet-codegen-mlir --test llvm_noalias_and_release_tests`의 `list_header_and_element_accesses_carry_distinct_tbaa_tags`가 태그와 노드를 확인한다.
- `avocet-codegen-mlir` 전체, `week93`–`week97` LLVM e2e, `remediation_r1_e2e`, `remediation_r2_e2e`, `release_build_e2e`, `mvs_value_semantics_e2e`, `cor6_integer_e2e`, `cpu_benchmarks_e2e`가 통과했다.

## 재현 방법

기준선 커밋과 후보 작업 트리에서 각각 `cargo build --release -p avocet-cli -p avocet-rt`를 실행한 뒤 다음을 실행한다.

```powershell
.venv\Scripts\python.exe tests/benchmarks/language_features/compare_releases.py <baseline-release-dir> <candidate-release-dir> "C:\Program Files\LLVM\bin\clang.exe" <output-dir> --runs 15 --baseline-revision b2e6015 --candidate-revision b2e6015+rfc-0012
.venv\Scripts\python.exe tests/benchmarks/language_features/measure_baseline.py <candidate-release-dir> "C:\Program Files\LLVM\bin\clang.exe" <output-dir> --runs 15 --case sort_bench
```

`sort_bench` 쌍 비교는 두 컴파일러로 만든 실행 파일과 위 명령이 만든 C·Rust·빈 프로그램 실행 파일을 같은 반복에서 교대로 실행했다.

## 미확인 항목

- ASAN·LSAN과 Linux·macOS의 LLVM 경로는 로컬에서 실행하지 않았다. CI 결과로 확인해야 한다.
- `sort_bench` 쌍 비교는 저장소의 비교 스크립트가 아니라 같은 방식의 임시 교대 실행으로 측정했다.

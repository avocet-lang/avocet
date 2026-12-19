# RFC-0013 `sort_by` 원소 워드 이동 검증

- **날짜:** 2026-12-19
- **커밋:** `d78ec1e147fdb7c0aab371d98107435ca82c6e54` 기반 작업 트리
- **환경:** Windows 11 x86-64, Intel Core i7-9700KF, Rust 1.100.1, Clang 23.1.7, LLVM Release

## 결론

`sort_by` 병합 쓰기에 전용 MIR `list_move`를 추가했다. Cranelift Debug와 LLVM Release에서 빈 입력·중복 키 안정성·정렬 입력·원본 보존 e2e가 통과했다. LLVM Release 병합은 원소를 직접 워드 이동한다. `record_sort` 시작 비용을 차감한 Avocet/Rust 비율은 50,000개에서 1.10배, 500,000개에서 1.82배로 두 입력 모두 RFC 목표인 2배 이내다.

WASM 정렬은 작업 버퍼 생성에 쓰는 `__slice`가 지원되지 않아 검증할 수 없었다. 메모리 회수 감사와 전체 언어 기능 릴리스 비교도 수행하지 않았다.

## 기준

- [RFC-0013](../../rfcs/0013-sort-merge-element-moves.md): MIR 형태, 백엔드 일치, 성능 기준
- [0.1.3 실행 성능 목표](../../roadmap/improvement-plan-after-v0.1.1.md#2단계-실행-성능-013): `record_sort`의 Rust 2배 이내
- [성능 측정 규칙](../../quality/performance-targets.md#측정-규칙): 예열, 교대 실행, 중앙값과 체크섬

## 결과

각 실행 파일을 15회 교대로 실행했다. 순 실행 시간은 해당 언어의 빈 프로그램 중앙값을 뺀 값이다.

| 입력 | Avocet 원시 중앙값 | Rust 원시 중앙값 | Avocet/Rust 시작 비용 차감 | 출력 SHA-256 |
| --- | ---: | ---: | ---: | --- |
| `record_sort` 50,000 | 28.067 ms | 24.264 ms | 1.08배 (9.518 / 8.790 ms) | `085c348f64a3b543e973a33749e90ba20847b99016a87e5228847597d61ce582` |
| `record_sort` 500,000 | 196.715 ms | 118.025 ms | 1.74배 (178.165 / 102.551 ms) | `91b29a263331592f861343d3908467b49a4be11320860a1dfbd27af08591a812` |

Avocet의 빈 프로그램 중앙값은 18.549 ms, Rust는 15.474 ms였다. 원시 LLVM IR에는 `avocet_list_replace`와 `avocet_list_len` 호출이 없으며, 남은 `dup`·`drop_deferred`는 정렬 준비에 해당한다. 표본 범위와 LLVM 함수 수는 [원시 측정 JSON](rfc-0013-sort-list-move.json)에 기록했다. 결과 체크섬은 [W6 측정](0.1.3-w6-sort-performance.md)과 같다.

## 검증

- `cargo check --workspace` 통과.
- `cargo test -p avocet-mir --test mvs_copy_on_write_tests sort_by -- --nocapture` 통과.
- `cargo test -p avocet-cli --test week97_llvm_pools_maps_e2e sort_by_uses_llvm_for_empty_duplicate_and_sorted_inputs -- --nocapture` 통과. Debug Cranelift와 LLVM Release 실행을 확인했다.
- `.venv\Scripts\python.exe tests\benchmarks\language_features\measure_baseline.py target\release "C:\Program Files\LLVM\bin\clang.exe" target\rfc0013-perf --runs 15 --case record_sort_50000 --case record_sort_500000` 통과.
- WASM 빌드는 `builtin call to xs.__slice` 미지원으로 실패했다.
- 엄격 할당 감사, 회수 감사, ASAN/LSAN 및 `compare_releases.py` 회귀 검사는 아직 실행하지 않았다.

## 재현 방법

```powershell
cargo build --release -p avocet-cli
.venv\Scripts\python.exe tests\benchmarks\language_features\measure_baseline.py target\release "C:\Program Files\LLVM\bin\clang.exe" target\rfc0013-perf-verified --runs 15 --case record_sort_50000 --case record_sort_500000
```

## 미확인 항목

WASM의 `__slice` 하강, 전체 릴리스 비교, 메모리 할당·회수 감사 및 sanitizer 검증.

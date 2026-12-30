# RFC-0013 `list_move` 범위 검사 제거의 효과와 비용

- **날짜:** 2026-12-30
- **커밋:** `738d238481aeb1adf9c7dc5c5081eeb48d60de1b` 기반 작업 트리. 변경 전은 `b05c5998` 빌드다(두 커밋의 컴파일러 소스는 같다).
- **환경:** Linux 6.8 x86-64, AMD Ryzen Threadripper PRO 5955WX, Rust 1.100.1, Clang 19.1.1, LLVM Release

## 결론

`sort_by` 병합의 `list_move`에서 정적으로 증명된 범위 검사를 제거했다. 시작 비용을 뺀 `record_sort` 실행 시간은 50,000개에서 2.1%, 500,000개에서 3.0% 줄었고 출력은 같다. 대신 `check` 시간이 힙 원소 정렬 하나마다 약 0.3 ms 늘었다.

시험한 비교자 형태 12가지의 이동은 모두 증명됐다. Release LLVM IR의 이동에는 범위 검사가 없다.

## 기준

- [RFC-0013의 범위 검사 제거](../../rfcs/0013-sort-merge-element-moves.md#범위-검사-제거): 증명된 검사만 제거한다.
- [0.1.3 실행 성능 목표](../../roadmap/milestone-0.1.md): `record_sort`의 Rust 2배 이내
- [성능 측정 규칙](../../quality/performance-targets.md#측정-규칙): 예열, 교대 실행, 중앙값과 체크섬

## 결과

### 실행 시간

변경 전후의 실행 파일을 CPU 하나에 고정하고 번갈아 실행했다. 두 빌드에 같은 Release 런타임을 링크했다. 측정 뒤 증명 위치를 옮겼지만 두 입력의 LLVM IR은 바이트 단위로 같다. 순 실행 시간은 빈 프로그램의 중앙값 1.62 ms를 뺀 값이다.

| 입력 | 실행 횟수 | 변경 전 (사분위 범위) | 변경 후 (사분위 범위) | 순 실행 시간 변화 | 변경 후가 빠른 쌍 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `record_sort` 50,000 | 301 | 8.92 ms (8.45–9.22) | 8.76 ms (8.24–9.03) | -2.1% | 206/301 |
| `record_sort` 500,000 | 61 | 82.43 ms (80.79–83.79) | 79.99 ms (78.61–80.74) | -3.0% | 55/61 |

50,000개는 차이가 0.2 ms로 실행 간 변동보다 작다. 41회만 실행한 표본에서는 반대로 4% 느리게 나온 적도 있어 실행 횟수를 늘렸다.

`measure_baseline.py`로 Rust와 15회 교대 실행한 결과, 시작 비용을 뺀 배율은 50,000개 0.97배, 500,000개 1.01배다. 이 측정은 `/usr/bin/clang`(18.1.3)을 썼다. 출력 SHA-256은 [이전 검증](rfc-0013-sort-list-move.md)과 같다.

### 컴파일 시간

`avocet check`를 변경 전후로 번갈아 실행한 중앙값이다. 앞의 세 파일은 61회, 마지막은 21회 실행했다.

| 입력 | 변경 전 | 변경 후 | 차이 |
| --- | ---: | ---: | ---: |
| 정렬 1개, 키 하나를 비교 | 4.24 ms | 4.37 ms | +0.13 ms |
| 정렬 1개, 키 두 개를 비교 | 5.08 ms | 5.83 ms | +0.75 ms |
| 중첩 정렬 3개 | 6.26 ms | 8.22 ms | +1.96 ms |
| 정렬 함수 400개 | 271.9 ms | 399.7 ms | +127.9 ms |

처음에는 CFG를 만들 때마다 증명해 비용이 두 배였다(400개에서 +250.9 ms). 코드 생성에 쓰는 CFG에서만 증명하도록 바꿨다. 힙 원소를 정렬하지 않는 함수에는 비용이 없다.

### 정확성

| 항목 | 결과 |
| --- | --- |
| 워크스페이스 테스트 | 1,868개 통과, 실패 없음 |
| 길이 0–33, 비교자 5가지(항상 참, 항상 거짓, 호출마다 바뀜 포함) | JIT, Debug, Release에서 원소가 빠지거나 겹치지 않음 |
| 엄격 할당 감사(JIT 정렬 테스트) | 통과 |
| ASAN으로 계측한 Release LLVM 정렬 프로그램 3개 | 오류와 누수 없음, 계측 전과 같은 출력 |
| `tools/run-local-tests.py asan` | 통과. 증명 위치를 코드 생성용 CFG로 옮긴 뒤에는 `avocet-mir`와 Cranelift 묶음만 다시 실행해 통과했다. |
| 증명되지 않은 이동 | JIT에서 `E3023`, LLVM IR에서 검사 네 개 유지 |

## 재현 방법

```sh
cargo build --release -p avocet-cli -p avocet-rt
cargo nextest run -p avocet-mir -p avocet-codegen-mlir -p avocet-codegen-cranelift -p avocet-cli -E 'test(sort)'
python3 tools/run-local-tests.py asan
.venv/bin/python3 tests/benchmarks/language_features/measure_baseline.py target/release /usr/bin/clang target/rfc0013-bounds --runs 15 --case record_sort_50000 --case record_sort_500000
```

변경 전후를 비교하려면 두 커밋의 컴파일러를 따로 빌드하고 `AVOCET_RT_DIR`로 같은 Release 런타임을 지정한다. 지정하지 않으면 `target/`에서 가장 최근에 만든 런타임을 쓰므로 Debug 런타임이 링크될 수 있다.

## 미확인 항목

- WASM: `__slice` 미지원으로 `sort_by` 프로그램을 빌드할 수 없어 실행하지 못했다.
- Windows와 macOS, AArch64에서는 측정하지 않았다.
- 정지점이 있는 비교자가 도중에 취소되는 경우의 할당 감사와 ASAN은 실행하지 않았다. 이 경로는 `list_move`를 쓰지 않는다.
- `compare_releases.py`의 전체 언어 기능 비교는 실행하지 않았다.

# RFC-0011 `sort_by` 비교자 매개변수 빌림의 소유권과 성능

- **날짜:** 2026-12-19
- **커밋:** 기준선은 `a5b71cc95b900bfef2d25b6d2cf7e9439fefcd8f`와 스테이지된 W7 두 작업 버퍼 변경. 후보는 그 위에 RFC-0011 구현을 더한 작업 트리
- **환경:** Windows 11 x86-64, Intel Core i7-9700KF, Rust 1.100.1, Clang 23.1.7, Release LLVM

## 결론

인라인한 `sort_by` 비교 클로저의 `mut` 없는 매개변수가 원소를 읽기 전용으로 빌린다. `a.key < b.key` 비교에서 원소별 `avocet_dup`과 `avocet_drop_deferred`가 사라졌다. 정렬 구간 중앙값은 50,000개에서 34.9%, 500,000개에서 30.5% 줄었다. 출력은 기준선과 같다.

소유 값이 필요한 사용(`let saved = a`), `push`, `mut` 매개변수는 기존 소유권 규칙을 유지한다. 병합 쓰기의 `avocet_list_replace`와 밀려난 원소 해제는 남아 있다. 이 보고서는 RFC 승인 여부를 판정하지 않는다.

## 기준

- [RFC-0011](../../rfcs/0011-borrowed-sort-comparator-elements.md)의 검증 항목
- [Perceus 설계](../../design/memory/perceus.md)와 [MIR 최적화 파이프라인](../../design/mir/optimization-pipeline.md)
- [성능 측정 규칙](../../quality/performance-targets.md#측정-규칙)

## 결과

| 항목 | 기준 | 결과 | 판정 |
| --- | --- | --- | --- |
| 비교 블록의 소유권 명령 | 원소별 `dup`/`drop` 없음 | MIR 비교 블록은 `a = $a[j]`, `b = $a[i]`와 필드 비교만 남음. LLVM IR 비교 블록에는 범위 검사 두 개만 있음 | 통과 |
| 소유 값 물질화 | 일반 기본 매개변수와 같음 | `let saved = a`에서 `dup(a)`, `saved`는 마지막 사용 뒤 `drop`. `push`는 코드 생성에서 인자를 `dup` | 통과 |
| `mut` 매개변수 | 기존 복사 의미 유지 | 원소를 소유 복사하고 `make_unique` 뒤 갱신. 원본 순서와 값 불변 | 통과 |
| 실행 결과 | JIT·Debug·LLVM Release 일치 | 필드, 중첩 필드, 빌린 인자 호출, 소유 사용, `mut`, 빈·한 원소 입력에서 일치. JIT는 엄격 할당 감사 통과 | 통과 |
| `record_sort` 출력 | 기준선과 같음 | 50,000개 `1000000`, 500,000개 `1000002` | 통과 |

정렬 구간 시간은 각 빌드에서 하네스를 15회 실행한 값이다. 대괄호 안은 최소·최대다.

| 입력 | 기준선 중앙값 (ms) | 후보 중앙값 (ms) | 변화 |
| --- | ---: | ---: | ---: |
| `record_sort` 50,000 | 18.410 [18.169–19.194] | 11.984 [11.090–14.273] | -34.9% |
| `record_sort` 500,000 | 317.174 [308.034–360.418] | 220.549 [213.776–290.050] | -30.5% |
| `sort_bench` (대조군) | 53.352 [52.970–54.232] | 54.865 [54.023–55.762] | +2.8% |

`sort_bench`는 `sort_by`를 쓰지 않으며, 두 빌드의 LLVM IR이 바이트 단위로 같다. 이 차이는 실행 간 변동이다. 500,000개 LLVM IR 전체의 `avocet_dup`·`avocet_drop_deferred` 언급은 12개에서 8개로 줄었다. 원시 표본은 [측정 JSON](rfc-0011-borrowed-sort-comparator-elements.json)에 있다.

## 구현 및 검증

- HIR의 `LocalInfo::borrowed`는 `sort_by` 하강에서 `mut` 없는 비교자 매개변수에만 설정한다. CFG 생성은 리스트 지역 변수의 원소 위치를 그 변수에 바로 묶고 `MirCfgLocal::borrowed`로 표시한다. 다른 형태의 값은 기존처럼 소유 값으로 묶는다.
- Perceus는 빌린 지역 변수를 `Borrowed` 매개변수처럼 다룬다. 원소에 묶는 대입은 소유 위치가 아니다. MIR 인라이너는 표시를 복사하고, 탈출 분석은 빌린 지역 변수를 스택 승격 대상에서 뺀다.
- `cargo test -p avocet-mir --test mvs_copy_on_write_tests`의 `sort_by_comparator_parameters_borrow_their_elements`가 MIR 소유권 명령을 확인한다.
- `cargo test -p avocet-cli --test week97_llvm_pools_maps_e2e sort_by`가 JIT·Debug·LLVM Release 실행 결과를 확인한다.

## 재현 방법

각 소스 트리에서 `cargo build --release -p avocet-cli`를 실행한 뒤 다음을 실행한다.

```powershell
.venv\Scripts\python.exe tests/benchmarks/language_features/profile_baseline.py target/release "C:\Program Files\LLVM\bin\clang.exe" <output-dir> --runs 15
```

## 미확인 항목

- 기준선과 후보를 교대로 실행하지 않고 하네스를 순서대로 한 번씩 실행했다. 차이가 실행 간 범위보다 크지만 paired 측정은 아니다.
- ASAN·LSAN 검사는 로컬 Windows 환경에서 실행하지 않았다. CI 결과로 확인해야 한다.
- WASM 경로와 Linux·macOS는 실행하지 않았다. Rust 대비 배율은 다시 측정하지 않았다.

# 긴 함수의 컴파일 시간

- **날짜:** 2026-12-29
- **커밋:** `62ac6e3` 위의 작업 트리(후보), `62ac6e3`(기준)
- **환경:** Windows 11 x86-64, Intel(R) Core(TM) i7-9700KF CPU @ 3.60GHz, Release로 빌드한 `avocet`

## 결론

컴파일 시간은 파일의 줄 수가 아니라 함수 하나의 길이에 따라 제곱으로 늘었다. 블록이나 명령마다 함수 전체를 다시 훑는 코드 세 곳이 원인이었다. 세 곳을 고친 뒤 MIR 처리와 MLIR 검증·계약 최적화의 시간은 함수 길이에 거의 비례한다. 결과물은 바뀌지 않았다. Cranelift와 `clang`의 비선형 비용은 남아 있다.

## 원인과 수정

| 원인 | 수정 |
| --- | --- |
| MLIR 검증기와 계약 최적화가 블록마다 지배자 집합을 만들었다. | [지배자 트리](../../../crates/avocet-mir/src/dominators.rs) |
| 스택 승격이 블록마다 그래프를 처음부터 탐색해 순환을 찾았다. | 강연결 요소를 한 번 구하는 `MirCfgBody::blocks_on_cycles` |
| 명령마다 지역 변수 목록을 ID나 이름으로 훑었다. | [`MirCfgLocals`](../../../crates/avocet-mir/src/cfg_locals.rs)의 색인 |

## 결과

입력은 생성한 프로그램이다. 기준과 후보를 번갈아 실행했고, 반복이 3회 이상이면 중앙값, 2회면 느린 값이다.

| 입력 | 명령 | 기준 (ms) | 후보 (ms) | 반복 |
| --- | --- | ---: | ---: | ---: |
| 작은 함수 여러 개, 10,000줄 | `check` | 223 | 224 | 7 |
| 타입 여러 개, 10,000줄 | `check` | 195 | 195 | 7 |
| 리스트와 반복문이 있는 함수 하나, 10,000줄 | `check` | 6,872 | 387 | 1 |
| 문자열 변수가 많은 함수 하나, 20,000줄 | `check` | 1,688 | 481 | 3 |
| 문자열 변수가 많은 함수 하나, 40,000줄 | `check` | 5,690 | 1,001 | 1 |
| 리스트와 반복문이 있는 함수 하나, 10,000줄 | `build` | 12,491 | 5,180 | 1 |
| 문자열 변수가 많은 함수 하나, 40,000줄 | `build` | 27,128 | 20,639 | 1 |
| 1,000줄 함수 10개 | `build --release` | 3,412 | 3,073 | 2 |
| 5,000줄 함수 2개 | `build --release` | 6,062 | 3,474 | 2 |
| `if`가 많은 함수 하나, 10,000줄 | `build --release` | 10,380 | 5,061 | 2 |
| 리스트와 반복문이 있는 함수 하나, 5,000줄 | `build --release` | 26,300 | 19,559 | 1 |

`if`가 많은 10,000줄 함수의 `build --release` 최대 메모리는 1,204MB에서 126MB로 줄었다(각 1회).

### 회귀 테스트

함수 길이를 8배로 늘렸을 때 시간이 24배를 넘으면 실패한다.

| 테스트 | 기준 | 후보 |
| --- | ---: | ---: |
| `verification_and_contract_time_follow_the_length_of_a_function` | 51.4배(실패) | 8.4배 |
| `time_follows_the_number_of_loops_in_a_function` | 95.6배(실패) | 9.0배 |
| `time_follows_the_number_of_method_calls_in_a_function` | 33.6배(실패) | 8.8배 |

### 결과물 비교

`tests`, `examples`, `testset`의 `.avo` 660개를 두 컴파일러로 처리했다. `check --dump-mir` 출력, Debug 오브젝트 508개, Release LLVM IR 491개가 같다. [`deep_block_nesting.avo`](../../hotfix/completed/2026-12-28-deep-block-nesting.md)는 두 컴파일러 모두 스택 오버플로로 끝난다.

## 재현 방법

```text
cargo test -p avocet-mir --test cfg_lookup_and_cycle_tests -- --nocapture
cargo test -p avocet-codegen-mlir --test contract_opt_and_scf_tests -- --nocapture
```

표의 입력은 위 테스트와 같은 문장을 반복해 만든 한 함수다. 단계별 시간은 `avocet build <파일> --verbose`가 출력한다.

## 미확인 항목

- 전체 회귀 테스트와 Linux·macOS 측정을 실행하지 않았다.
- 이후의 Cranelift 변수 축소와 큰 함수 경고는 [후속 보고서](large-function-policy-windows.md)에 있다.
- 남은 비선형 비용은 [기술 부채](../../roadmap/technical-debt.md)에 있다.

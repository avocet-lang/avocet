# Hotfix: Map 저장소 테스트의 병렬 간섭

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

[`rt_map_storage_tests.rs`](../../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)의 할당 횟수 검사가 `cargo test`의 병렬 실행에서 가끔 실패하고, 관련 없는 테스트도 `PoisonError`로 함께 실패했다. `0.1.6-w4`의 병렬 회귀에서는 할당 817회(기대 808회)로 처음 나타났다.

### 기대 동작

할당 검사는 측정하는 스레드의 할당만 세고, 한 테스트의 실패가 다른 테스트로 번지지 않는다.

### 재현

- 수정 전 테스트 실행 파일을 여러 프로세스로 동시에 반복 실행하면 36회 중 1회 실패했다. `string_key_get_contains_remove_and_duplicate_replace_make_zero_allocations`가 `remove must not allocate for string keys`(할당 1002회, 기대 1000회)로 실패했고, 테스트 3개가 `PoisonError`로 뒤따라 실패했다.
- 3초 동안 스레드 3개로 할당을 반복하는 테스트를 수정 전 파일에 임시로 더하면 5회 중 5회 실패했다.

## 영향과 원인

- 영향: 테스트의 신뢰성만 해당한다. 런타임의 동작에는 영향이 없다.
- 원인 1: 할당 횟수, 해제 횟수, 사용 바이트를 프로세스 전역 변수로 셌다. 테스트끼리는 잠금으로 막았지만, 잠금을 잡지 않는 스레드(테스트 실행기 등)의 할당도 함께 셌다.
- 원인 2: 모든 테스트가 `GLOBAL_ALLOC_LOCK.lock().unwrap()`을 호출하므로, 잠금을 잡은 테스트가 실패하면 나머지도 실패했다.
- `cargo nextest`는 테스트마다 프로세스를 새로 만들어 두 원인이 모두 드러나지 않는다.

## 범위

### 포함

- `rt_map_storage_tests.rs`의 할당 집계와 테스트 격리.

### 제외

- 런타임 소스. `alloc_stats`와 맵 소유권 카운터는 이미 스레드별 값이다.

## 관련 계약과 설계

- [테스트 전략](../../quality/testing-strategy.md), [맵 값 저장소 설계](../../design/memory/generic-map-value-storage.md). 언어 명세와 내부 설계는 바뀌지 않는다.

## 수정 계획

1. [x] 수정 전 코드로 두 원인을 재현한다.
2. [x] 할당 횟수, 해제 횟수, 사용 바이트를 스레드별로 센다.
3. [x] 복제·해제 콜백의 상태(`PROP_*`)도 스레드별로 바꾼다. 테스트가 공유하는 상태가 없어지므로 `GLOBAL_ALLOC_LOCK`을 삭제한다.
4. [x] 다른 스레드의 할당을 세지 않는지 확인하는 `measurements_ignore_allocations_of_other_threads`를 추가한다.
5. [x] 수정 전후를 같은 부하에서 비교한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 배경 할당 부하 | 할당을 반복하는 임시 테스트를 더한 실행 파일 | 수정 후 실패 0회 | 수정 전 5/5 실패, 수정 후 0/5 실패 |
| 병렬 반복 | 수정 전후 실행 파일을 3개 프로세스씩 동시 반복 | 수정 후 실패 0회 | 수정 전 1/36 실패, 수정 후 0/36 실패 |
| 단독 반복 | 수정 후 실행 파일 반복 | 실패 0회 | 0/10 실패 |
| 실패 전파 | 테스트 하나를 일부러 실패시킨 임시 파일 | 그 테스트만 실패 | 1개 실패, 5개 통과 |
| 런타임 회귀 | `cargo nextest run -p avocet-rt` | 실패 0건 | 134/134 통과, 9개 건너뜀 |
| 맵 카운터 | `cargo nextest run -p avocet-rt --features map-counters --test rt_map_storage_tests` | 실패 0건 | 6/6 통과, 2개 건너뜀 |
| 한 프로세스 실행 | `cargo test -p avocet-rt --test rt_map_storage_tests` | 실패 0건 | 6/6 통과, 2개 제외 |
| 속도 테스트 | `cargo nextest run --cargo-profile release --profile speed --run-ignored only -p avocet-rt --test rt_map_storage_tests` | 실패 0건 | 2/2 통과 |
| 포맷과 린트 | `cargo fmt --all --check`, `cargo clippy -p avocet-rt --all-targets --all-features -- -D warnings` | 오류·경고 0건 | 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

모든 실행은 Windows x86-64에서 했다. Linux와 macOS에서는 실행하지 않았다. 임시 테스트 파일은 저장소에 남기지 않았다.

## 위험과 복구

- 스레드별 집계는 측정 대상이 다른 스레드에서 할당하면 그 할당을 놓친다. 지금 측정하는 맵 연산은 모두 호출한 스레드에서 실행된다. 여러 스레드를 쓰는 연산을 측정하려면 집계 방식을 다시 정해야 한다.
- 잠금이 없으므로 `cargo test -- --ignored`로 실행하면 속도 테스트 2개가 동시에 돈다. `tools/run-local-tests.py --speed`는 nextest를 쓰므로 원래 이 잠금의 영향을 받지 않았다.

## 결과

할당 집계와 콜백 상태가 모두 스레드별 값이 되어 테스트가 공유하는 상태와 잠금이 없어졌다. 다른 스레드가 할당해도 측정값이 바뀌지 않고, `PoisonError`가 생길 잠금도 없다.

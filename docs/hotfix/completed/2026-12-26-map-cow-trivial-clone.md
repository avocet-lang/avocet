# Hotfix: Map COW trivial 값 복제

상태: `completed` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 재현과 원인

`ea7ff65`에 기존 스테이지 변경이 적용된 Windows worktree에서 런타임을 다시 Release 빌드하고 [PERF-5의 `map_cow_clone`](../../../tests/benchmarks/map_perf5/map_cow_clone.avo)을 실행했다. 10,000개 × 50회에서 초기 5회 중앙값은 21.373 ms [21.185–21.485], 같은 체크섬의 Rust `HashMap`은 2.632 ms [2.550–2.760]으로 8.12배였다. 엄격 LLVM Release는 6/6 함수를 LLVM에서 컴파일했다. 과거 [Windows](../../reports/benchmarks/0.1.5-w8-map-perf5-windows.md)와 [Linux](../../reports/benchmarks/0.1.5-w9-map-perf5-linux.md)의 배율은 비교용 기록이다.

네이티브 `avocet_map_copy_v1`은 값 callback이 없어도 각 엔트리를 새 `HashMap`에 삽입하며 키를 해시하고 빈 버킷을 탐색했다. 문자열 키는 복제 때마다 바이트 버퍼도 다시 할당했다. JIT와 Debug가 호출하는 명시적 복사와 LLVM Release의 공유 `avocet_map_cow_owned_v1`이 이 경로를 공유한다. 독점 COW는 이미 기존 주소를 반환했다.

WASM의 `$map_unique`는 수정 전부터 전체 테이블을 `memory.copy`해 해시, 삭제 표시, 위치를 보존했다. 당시 원본으로 덮을 해시 영역을 먼저 초기화했고, 스칼라 키와 trivial 값만 있는 테이블도 점유 칸을 훑었다.

## 구현과 선택

- 네이티브는 `clone_into`와 `drop_at`이 모두 null인 `ZeroSized`·`Inline8`·`Inline16`의 스칼라(`i64`·`bool`) 및 문자열 키 테이블을 같은 버킷 수로 복제한다. 이미 workspace에서 사용하는 `hashbrown 0.14.5`의 raw API를 고정하고, 원본 `RandomState`와 같은 버킷 위치에 제어 바이트와 점유 슬롯을 복제한다. 안정 Rust의 슬롯 복제는 점유 슬롯을 복사하고 미점유 값은 읽지 않는다. 조회는 기존 `RandomState::hash_one`을 사용한다.
- 문자열 키 엔트리는 불변 키 바이트를 소유한다. 같은 버킷에 키를 복제할 때는 저장된 키의 원자적 참조를 하나 늘린다. 점유 버킷의 위치, 시드와 삭제 표시가 복제 직전과 같으며 원본과 복제본의 수정은 독립적이다. 공개 Map 순회 순서는 기존 명세를 따른다.
- 테이블과 최종 Map 객체 할당은 `MAP_ALLOC`을 반환할 수 있다. 실패하면 출력 주소에 쓰지 않고 부분 상태를 정리한다. 공유 COW는 받은 참조를 소비하고 남은 원본 참조를 보존한다. 문자열 키 레이아웃의 덧셈·정렬과 테이블 할당 크기도 검사한다.
- 콜백이 있는 값과 `Indirect`는 엔트리별 복제를 유지한다. 이 경로에는 재해싱이 남아 있고 필요한 경우 키 바이트와 값 저장소를 독립적으로 할당한다. WASM은 기존 테이블 복제에서 덮어쓸 해시의 초기화와 참조 대상 없는 테이블의 순회를 제거했다. WASM 테이블 크기는 64비트로 확장한 뒤 슬롯 오버헤드를 더한다.

`std::HashMap::clone`에서는 할당 실패를 `MAP_ALLOC`으로 전달할 수 없다. 표준 라이브러리의 내부 버킷 배치를 추정해 메모리를 직접 복사하는 방안은 라이브러리의 비공개 불변식과 미초기화 슬롯에 접근해야 하므로 제외했다. 같은 크기의 테이블을 먼저 예약하는 방식은 버킷을 늘리거나 재해싱하지 않고 복제한다. 큰 희소 맵에서는 기존 용량도 복제하는 비용이 따른다. 첫 후보의 문자열 조회 지연을 확인한 뒤 표준 one-shot 해시 경로를 복원하고 키의 참조 계수를 바이트 뒤에 배치했다.

[범용 Map 값 저장](../../design/memory/generic-map-value-storage.md) · [WASM Map](../../design/codegen/wasm.md#wasm-map) · [백엔드 일치 기준](../../quality/backend-parity.md) · [성능 측정 규칙](../../quality/performance-targets.md)

### 변경 파일

| 범위 | 파일 |
| --- | --- |
| 네이티브 Map 및 할당 | [`values.rs`](../../../runtime/avocet-rt/src/values.rs), [`alloc.rs`](../../../runtime/avocet-rt/src/alloc.rs), [`Cargo.toml`](../../../runtime/avocet-rt/Cargo.toml), [`Cargo.lock`](../../../Cargo.lock) |
| WASM | [`wasm_runtime.wat`](../../../crates/avocet-codegen-mlir/src/wasm_runtime.wat) |
| 추가 검증 | `values.rs`의 `cow_trivial_tests`, [`rt_map_storage_tests.rs`](../../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)의 `cow_allocation_failures_leave_original_and_release_copied_state`, [`collections_map_cow_trivial_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_cow_trivial_e2e.rs) |
| 설계와 참조 | [범용 Map 값 저장](../../design/memory/generic-map-value-storage.md), [WASM 설계](../../design/codegen/wasm.md), [타깃 지원표](../../reference/target-support.md), [hotfix 목록](../README.md), [CHANGELOG](../../../CHANGELOG.md) |

## 수정 전후 교대 측정

Windows x86-64, Intel Core i7-9700KF, `rustc 1.100.1`, `clang 23.1.7`. 수정 전후 각각 `CARGO_BUILD_JOBS=6`으로 `cargo build --locked --offline --release -p avocet-cli --bin avocet -p avocet-rt`를 실행했다. 실행 파일은 각 빌드 직후 `AVOCET_RT_DIR=target/release`로 해당 런타임을 지정하고 `avocet build --release --emit-llvm-ir <workload>.ll -o <workload>.exe <workload>.avo`로 생성했다. `--allow-cranelift-fallback` 없이 빌드하고 `llvm-fns`와 IR의 `avocet_map_new_v1`을 확인했다. Rust 대조군은 `rustc -O tests/benchmarks/map_perf5/rust_control.rs -o <rust.exe>`로 빌드하고 `map_cow_clone 10000 50`을 전달했다.

[PERF-5 입력](../../../tests/benchmarks/map_perf5/measure_perf5.py)의 크기와 횟수를 썼다. `cow_scalar`와 `cow_string_key`는 `map_cow_clone`에서 관리형 값의 복제 부분을 빼고 각각 `i64: i64`와 `str: i64`를 10,000개 × 50회 복제한다. 문자열 키는 `"perf5_str_key_{i}"`로 만들었다. Windows 프로세스 CPU 친화도 `0x80`에서 워밍업 후 순서를 회전하며 21회씩 실행했다. 초기 기준선과 최종 교대 측정의 실행 파일과 원시 표본은 worktree의 `target/map-cow-hotfix/`에 있다. 측정 명령은 `python target/map-cow-hotfix/measure.py before`, `python target/map-cow-hotfix/measure.py after`, `MAP_COW_SINGLE_CORE=1`에서 `python target/map-cow-hotfix/measure.py compare`였다.

| 작업 | LLVM | 체크섬 | 전 중앙값 [최소–최대] ms | 후 중앙값 [최소–최대] ms | 짝별 변화율 중앙값 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `map_cow_clone` (trivial + 관리형) | 6/6 | 1001875 | 21.642 [21.287–29.032] | 12.491 [12.241–14.423] | −42.26% |
| `cow_scalar` | 6/6 | 501225 | 9.811 [9.525–14.035] | 0.837 [0.779–0.896] | −91.45% |
| `cow_string_key` | 6/6 | 501225 | 45.971 [45.282–53.597] | 9.630 [9.484–28.690] | −79.01% |
| `map_scalar_insert` | 5/5 | 399999 | 14.364 [13.879–16.581] | 13.847 [13.309–20.439] | −2.88% |
| `map_scalar_lookup` | 5/5 | 99999000000 | 64.587 [63.720–77.087] | 64.723 [63.520–127.808] | +0.38% |
| `map_string_lookup` | 6/6 | 4388900 | 41.693 [40.547–55.951] | 41.758 [40.537–54.129] | +0.50% |

짝별 변화율은 각 회의 `후/전 - 1`의 중앙값이다. 혼합 COW의 Rust 대조군은 2.703 ms [2.621–3.064]로, Avocet 배율은 8.01배에서 4.62배로 줄었다. 문자열 조회의 준비(맵 삽입과 조회 키 리스트 생성 포함)는 40.265 ms에서 39.359 ms로 바뀌었다. 조회 중앙값 차이는 관측 변동 범위 안에 있었다.

## 실행 검증과 남은 범위

새 테스트 실행에는 `CARGO_BUILD_JOBS=6`, `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`을 설정했다. `AVOCET_LLVM_CLANG`은 `C:/Program Files/LLVM/bin/clang.exe`, 네이티브 계측 링크의 `AVOCET_RT_DIR`은 `target/debug`의 절대 경로로 지정했다. Wasmtime은 51.0.2였다.

| 실행한 명령 | 결과 |
| --- | --- |
| `cargo build --locked --offline -p avocet-rt --features map-counters` | 성공. Debug AOT와 엄격 LLVM Release가 계측된 네이티브 런타임을 링크했다. |
| `cargo test --locked --offline -p avocet-rt --features map-counters --lib cow_trivial` | 새 테스트 2/2 통과. 빈 테이블·원소 1개·성장 경계·전부 삭제·대량 삭제 후 버킷 수와 순서, 시드, 무해싱 복제, 키 참조 계수, 크기 넘침을 확인했다. |
| `cargo test --locked --offline -p avocet-rt --features map-counters --test rt_map_storage_tests cow_allocation_failures` | 새 테스트 1/1 통과. 두 키 형태와 0·8·16·32바이트 슬롯의 테이블·키·슬롯·Map 객체 할당 실패를 해당 경로별로 주입했다. 출력과 원본 보존, COW 입력 참조 소비, 별도 해제와 글로벌 할당 바이트 균형을 확인했다. |
| `cargo test --locked --offline -p avocet-cli --features map-counters --test collections_map_cow_trivial_e2e -- --nocapture` | 새 테스트 4/4 통과, 실행 전체 6.82초. JIT 엄격 할당 감사, Debug 및 fallback 없는 LLVM Release의 할당·해제 수 일치와 live 0, WASM 게스트 힙 할당·해제 수 일치와 live 0을 확인했다. 모든 타깃의 정상 출력 `42`, `E3099`, 양쪽 수정과 스냅샷 순회를 확인했다. 첫 실행에서 JIT·Debug에 LLVM 공유 COW 전용 카운터를 단정한 테스트를 고쳤다. Cranelift가 공유를 아는 경우 명시적 Map 복사를 사용하므로 공통 `map_copies`를 검사한다. |
| `cargo test --offline -p avocet-rt --features map-counters --test rt_map_storage_tests` | 수정한 테스트 파일 전체: 7개 통과, 2개 무시(`ignored`). |
| 검토 중 임시 프로그램 대조 | 여섯 가지 키·값 형태의 맵 네 개를 무작위로 복사·수정·삭제·순회하는 프로그램 32개를 만들었다. JIT·Debug·엄격 LLVM Release·WASM의 출력이 모두 Python 모델의 정답과 같았고 JIT 할당 감사와 WASM 잔여량에 누수가 없었다. 레코드·문자열·리스트를 300만 번 만드는 프로그램의 Release 중앙값은 수정 전 1,078.6 ms, 수정 후 1,074.2 ms(15회 교대)로, 공통 할당 함수의 변경에 따른 저하는 없었다. 이 프로그램들은 저장소에 넣지 않았다. |
| `cargo fmt --all --check` | 성공. |
| `cargo clippy --locked --offline -p avocet-rt -p avocet-codegen-mlir -p avocet-cli --all-targets --features avocet-cli/map-counters -- -D warnings` | 성공. |
| `python tools/check-docs.py` | Markdown 386개, 문제 0건. |
| `cargo miri --version` | 현재 Windows stable 도구 체인에 Miri 없음. 새 런타임 테스트의 Miri 실행은 미실행. |

첫 기준선 수집에서 문자열 키 벤치마크의 소스 치환 범위가 넓어 `E4001`이 났다. 정수 값 테이블의 키 식만 치환하도록 고친 뒤 기준선을 다시 수집했다. 새 할당 실패 테스트의 첫 빌드에서는 Map 길이 반환형 `i64`와 키 생성을 위한 `u64`를 직접 비교해 컴파일이 실패했다. 길이 비교형을 고친 뒤 위 결과를 얻었다.

기존 회귀 스위트, 전체 workspace nextest, `tools/run-local-tests.py`는 미실행이다. Linux·macOS 및 ARM64 빌드와 성능, WASM의 별도 성능 측정, 전체 PERF-5 메모리·속도 게이트도 미실행이다. 희소 맵은 원본 버킷 수를 유지하고, 네이티브 문자열 키 할당에는 4바이트 참조 계수와 정렬 패딩이 들어간다. 이 두 변경의 최대 메모리 영향은 측정하지 않았다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md)

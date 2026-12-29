# Hotfix: LLVM Map 빌린 순회

상태: `completed` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 재현과 원인

`ea7ff65`와 작업 시작 당시 스테이지에 있던 변경을 포함한 격리 worktree에서 수정 전 컴파일러와 런타임을 새로 빌드했다. 수정 전 엄격 LLVM Release IR에는 순회 진입의 `avocet_map_keys_v1`, 항목마다 호출하는 `avocet_map_get_owned_v1`과 16바이트 튜플의 `avocet_alloc`이 있었다. 문자열 키는 키 목록을 만들 때마다 새 문자열로 복제됐다. 정수 맵의 512만 번 방문에서 소유 조회 512만 회, 계측 할당 5,125,001회를 확인했다.

[RFC-0018](../../rfcs/0018-common-iteration-design.md)은 Accepted 상태다. 수정 전에도 Cranelift와 LLVM의 **동등 비교**는 `avocet_map_iter_*_v1`을 사용했다. `for`와 이를 생성하는 Map `enumerate()`는 공통 MIR의 키 목록과 소유 조회 경로를 사용했다. 공개 순회 계약은 [영문 명세](../../spec/avocet-spec.md)와 [한국어 명세](../../spec/avocet-spec.ko.md)의 시작 스냅샷, 단일 평가, 미지정 방문 순서를 따른다.

## 구현과 선택

- 공통 MIR이 스냅샷 소유권과 순회 위치를 보존한다. LLVM은 그 위치에 고정 크기 커서와 출력 슬롯을 만들고 런타임의 `begin`·`next`·`end`를 호출한다. 동기 함수는 진입 블록, 비동기 함수는 코루틴 프레임에 슬롯을 둔다. 정상 소진, `return`, `?`와 협력적 취소에서 커서를 닫은 뒤 Perceus가 스냅샷을 해제한다.
- 구조 분해와 직접 필드 투영은 키와 값 슬롯을 읽는다. 소유한 값이 필요한 위치는 기존 참조 계수와 해제 경로를 사용한다. `enumerate()`도 같은 커서에서 읽고 eager 결과에 필요한 소유 튜플을 만든다.
- 문자열 키는 삽입 때 복구 가능한 한 번의 할당으로 원자적 참조 계수를 가진 표준 `str`에 저장한다. 새 `avocet_map_iter_str_key_v1`은 기존 커서가 반환한 바이트 뷰를 해당 문자열로 투영한다. 키 해시와 비교는 같은 바이트를 사용한다. 문자열 헤더, 길이, NUL과 표준 문자열 용량 때문에 삽입 시 키 저장 비용은 커질 수 있다.
- 기존 스택 커서 ABI와 MIR 정리 경로를 재사용했다. 힙 반복자 객체는 순회마다 할당이 필요하다. 키 전용 바이트 표현에 머물면 문자열을 읽을 때 순회 중 복사하거나 문자열 ABI를 이원화해야 한다. 기존 소유 키 목록은 명시적인 `Map.keys()`와 Cranelift·WASM의 순회에 계속 쓰인다.

[공통 순회 설계](../../design/mir/iteration-plan.md#native-llvm-map-cursor) · [범용 Map 저장](../../design/memory/generic-map-value-storage.md#string-keys-and-borrowed-iteration) · [백엔드 일치](../../quality/backend-parity.md) · [성능 목표](../../quality/performance-targets.md)

| 범위 | 변경 파일 |
| --- | --- |
| MIR과 Cranelift | [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs), [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/value_ops.rs), [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs) |
| LLVM | [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs), [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs) |
| 런타임 | [`values.rs`](../../../runtime/avocet-rt/src/values.rs), [`collections.rs`](../../../runtime/avocet-rt/src/collections.rs), [`alloc.rs`](../../../runtime/avocet-rt/src/alloc.rs) |
| 새 테스트 | [`collections_map_borrowed_iteration_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_borrowed_iteration_e2e.rs), [동기 입력](../../../tests/llvm_values/map_borrowed_iteration.avo), [비동기 입력](../../../tests/llvm_values/map_borrowed_iteration_async.avo) |
| 설계와 참조 | [공통 순회 설계](../../design/mir/iteration-plan.md), [범용 Map 저장](../../design/memory/generic-map-value-storage.md), [LLVM 설계](../../design/codegen/llvm.md), [타깃 지원표](../../reference/target-support.md), [hotfix 목록](../README.md), [CHANGELOG](../../../CHANGELOG.md) |

## 수정 전후 교대 측정

Windows x86-64 (10.0.26300), Intel Core i7-9700KF, `rustc 1.100.1`, `clang 23.1.7`. 수정 전후 각각 `CARGO_BUILD_JOBS=6`으로 아래 명령을 실행했다. `AVOCET_RT_DIR`은 각 빌드 직후 같은 worktree의 `target/release` 절대 경로로 설정했다. LLVM 컴파일러는 `AVOCET_LLVM_CLANG=C:/Program Files/LLVM/bin/clang.exe`로 지정했다.

~~~powershell
cargo build --locked --offline --release -p avocet-cli -p avocet-rt --features avocet-cli/map-counters
target/release/avocet.exe build --release --emit-llvm-ir <출력.ll> -o <출력.exe> <입력.avo>
python target/map-iteration-hotfix/measure.py
~~~

정수 입력은 `m[i] = i + 1`로 항목 1,024개를 채워 5,000번 전체 순회하며 `k + v`를 누적했다. 문자열 입력은 `m["key-{i}"] = ["word"]`로 항목 1,024개를 채워 1,000번 전체 순회하며 `k.len + v.len`을 누적했다. 각 실행 파일을 한 번 예열하고 15쌍을 전→후와 후→전 순서로 번갈아 실행했다. 실행 시간에는 프로세스 시작과 맵 생성이 들어간다. 할당은 같은 실행 파일을 `AVOCET_DUMP_MAP_COUNTERS=1`로 별도 실행해 수집했다. 입력, 실행 파일, IR과 원시 표본 `measurement.json`은 worktree의 `target/map-iteration-hotfix/`에 있다.

| 입력 | LLVM 함수 | 체크섬 | 전 중앙값 [최소–최대], 표준편차 (ms) | 후 중앙값 [최소–최대], 표준편차 (ms) | 짝별 변화율 중앙값 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `i64: i64` | 전후 2/2 | 5,242,880,000 | 429.09 [425.55–441.06], 4.01 | 36.99 [36.63–44.89], 2.11 | −91.37% |
| `str: [str]` | 전후 2/2 | 8,106,000 | 187.54 [184.88–197.06], 3.77 | 34.45 [33.93–35.72], 0.51 | −81.68% |

네 빌드 모두 `--release`의 기본 엄격 모드로 생성했고, 입력별 stdout SHA-256이 전후 일치했다. 전체 실행 계측 할당은 정수가 5,125,001→1회, 문자열 키와 리스트 값이 2,053,097→5,121회였다. 수정 후 두 입력의 계측 할당은 맵 생성과 채우기에서 발생했고 순회 IR에는 키 목록·소유 조회·중간 튜플 할당 호출이 없다. 소유 조회와 값 복제 callback은 모두 0회였다. 커서 시작/종료는 정수 5,000/5,000회, 문자열 1,000/1,000회였다. 네 실행의 할당과 해제는 균형을 이뤘고 살아 있는 객체 및 바이트는 0이었다.

## 실행 검증

새 테스트에서는 `CARGO_BUILD_JOBS=6`, `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`을 설정했다. AOT 계측은 `AVOCET_RT_DIR=target/debug`의 절대 경로로 지정했고 Wasmtime 51.0.2를 사용했다.

| 실행한 명령 | 결과 |
| --- | --- |
| `cargo build --locked --offline -p avocet-rt --features map-counters` | 계측 런타임 빌드 성공. |
| `cargo test --locked --offline -p avocet-cli --features map-counters --test collections_map_borrowed_iteration_e2e -- --nocapture` | 새 테스트 6/6 통과 (12.58초). JIT 엄격 할당 감사, Debug, 엄격 LLVM Release와 Wasmtime 결과가 일치했다. 1→128개 정수 항목과 문자열 맵 방문 2→256회에서 계측 할당 수가 같았다. |
| 검토 중 임시 프로그램 대조 | 순회 중 같은 맵 수정과 재할당, 중첩 순회, 항목 저장, 조기 반환, `enumerate()`를 섞은 무작위 프로그램 32개의 출력이 네 백엔드에서 Python 모델의 정답과 같았다. JIT 할당 감사와 WASM 잔여량에 누수가 없었다. 이 프로그램들은 저장소에 넣지 않았다. |
| `cargo fmt --all --check` | 성공. |
| `cargo clippy --locked --offline -p avocet-cli -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-mir -p avocet-rt --all-targets --features avocet-cli/map-counters -- -D warnings` | 성공. |
| `python tools/check-docs.py` | Markdown 387개, 문제 0건. |

정상 입력은 COW 변경 중 방문 집합, 빈 맵, 중첩, 소스 단일 평가, 키/값 한쪽 사용, refutable 패턴, `return`·`?`, 문자열·힙 값의 수명 탈출, 0·1·2 워드 저장과 eager `enumerate()`를 확인한다. 오류 입력은 본문에서 `E3020` 트랩, 별도 입력은 `break`·`continue`의 `E4002` 진단을 확인한다. 네이티브는 정지 후 재개와 제한 시간 취소 시 `defer` 출력 및 잔여 할당 0을 확인한다. LLVM에서는 취소를 포함해 프로세스 전체의 시작/종료 수를 계측한다. WASM은 정상 종료 시 게스트 할당·해제가 같고 살아 있는 객체가 0이며, 실제 정지·취소 입력의 태스크 연산은 지원 진단으로 거부된다.

첫 재현 명령의 `--emit-llvm-ir`에는 출력 경로가 필요했다. 개발 중 Cranelift의 내부 호출 이름, Rust import 및 지역 변수, 픽스처의 중첩 튜플 필드 구문에서 발생한 실패를 수정하고 새 검증을 다시 실행했다. 문서 검사의 영문 명세 링크 오류도 수정했다.

## 남은 범위

- 기존 회귀 테스트, 전체 workspace nextest, `tools/run-local-tests.py`는 미실행이다. Linux·macOS·ARM64 실행과 ASan·LSan, 전체 성능 게이트도 미실행이다.
- Cranelift와 WASM의 키 목록과 소유 조회는 후속 최적화 범위다. LLVM도 항목 전체를 일급 튜플로 전달하거나 저장하면 소유 튜플을 만든다. 여기에는 빌린 인자로 전체 튜플을 넘기는 경우가 포함된다. 명시적인 `Map.keys()`와 eager `enumerate()`의 출력도 할당한다.
- `break`와 `continue`는 현재 언어에서 정의되지 않는다. 복구 불가능한 본문 트랩은 RFC-0018의 기존 종료 계약을 따르므로 이후 정리를 보장하는 경로로 계측하지 않았다. WASM의 `task.sleep_ms`와 `task.timeout`에는 실행 가능한 정지·취소 경로가 없다.
- 문자열 키를 표준 `str`로 보관하면서 키마다 헤더, 길이, 용량이 더해져 삽입과 조회가 느려졌다. 같은 컴파일러로 [Map COW trivial 값 복제](2026-12-26-map-cow-trivial-clone.md) 이전의 런타임과 비교한 엄격 Release 중앙값(15회 교대, 두 번 측정)은 문자열 키 2만 개 삽입 × 100회에서 393.4→428.8 ms와 401.7→433.1 ms(약 8~9%), 문자열 키 20만 개 맵의 300만 회 조회에서 416.8→438.5 ms와 422.4→445.5 ms(약 5%)이다. 조회 프로그램의 최대 메모리는 28.2→31.4 MB이다. 조회 비용은 [Map 조회 오버헤드](../2026-12-26-map-lookup-overhead.md)에서 함께 다룬다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md)

# Week 98 `v0.1.1` 릴리스 게이트

## 판정

[마일스톤](../milestone.md#다음-패치-릴리스-v011)의 `v0.1.1` 릴리스 게이트 7개를 모두 통과했다. 미충족 항목은 없다. 아래 근거는 `develop`의 `99ee955`(명세 `v0.4.15`) 기준이며, Windows 11 x86_64에서 로컬로 확인한 항목과 세 플랫폼 CI로 확인한 항목을 구분해 적는다.

## 게이트별 결과

| 게이트 | 결과 | 근거 |
| :--- | :--- | :--- |
| check·실행 일치 | 통과 | `remediation_r1_e2e`의 엄격 검사 회귀와 Week 85~97 e2e가 `check` 통과 프로그램의 JIT·Debug·Release 빌드를 검사한다. 세 플랫폼 CI의 `cargo nextest run --workspace`가 통과했다. |
| P0~P13 해결 | 통과 | [0.1.0 검토 결과](../milestone.md#010-검토-결과)의 P0~P13이 모두 해결 주차와 함께 기록되어 있다. P11의 남은 LLVM 폴백 18개는 아래 목록처럼 원인과 함께 고정했다. |
| FN·GEN·NAT·FFI 픽스처 | 통과 | 항목별 픽스처의 JIT·Debug·Release 출력 일치와 `AVOCET_STRICT_ALLOC_AUDIT=1` 통과를 Week 86~97 e2e가 검사하고, 세 플랫폼 CI가 통과했다. |
| LLVM 적용 | 통과 | `tests/ui/pass` 실행 픽스처의 함수 325개 중 307개가 LLVM이다. 남은 18개는 0.1.1에서 추가한 기능이 아니며 [Week 97 테스트](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)가 함수와 원인을 고정한다. CI는 Windows·Linux·macOS에 LLVM 도구를 설치하고 `AVOCET_TEST_REQUIRE_LLVM=1`로 실행한다. |
| Elm 수용 예제 | 통과 | `week92_ffi_callbacks_e2e`의 `elm_acceptance_example_updates_its_model_from_c_events`와 `week95`의 `elm_acceptance_example_builds_every_module_with_llvm`이 세 플랫폼 CI의 LLVM 필수 단계에서 통과했다. |
| 0.1.0 결과 유지 | 통과 | 아래 회귀 비교. 공개 예제와 데모 3종은 CI의 `tests/verify_freeze_examples.py`(고정 기대 출력)가 통과했다. |
| 문서 동기화 | 통과 | 영문·한국어 명세의 절 25개와 진단 코드 집합이 같다. 0.1.1에서 추가한 진단(`E2041`, `E2042`, `E3014`, `E3021`, `E3022`, `E4017`의 WASM 함수 값 사용, `W6030`)이 두 명세와 매니페스트 진단 표에 모두 있다. EBNF는 괄호 타입, `(T,)`, 호출의 타입 인자(`CallSuffix`·`InstSuffix`), 이름 붙은 인자를 반영했다. 명세 버전을 `v0.4.15`로 올렸다. |

## CI

`develop`에 CI 트리거만 더한 `week97-ci` 브랜치로 실행했다. CI는 `main` push와 PR에서만 실행된다.

실행 `49702815779`(`99ee955` 기준)의 작업 9개가 모두 통과했다.

- Build, Lint & Test: Windows, Ubuntu, macOS. 각 플랫폼에서 `cargo fmt --check`, `cargo clippy`, `cargo nextest run --workspace`, LLVM 필수 단계(`AVOCET_TEST_REQUIRE_LLVM=1`)를 실행한다.
- ASAN·LSAN, TSAN(Linux nightly).
- MLIR 방언과 `mlir-opt` 검증, 4개 타깃 교차 컴파일(x86_64, ARM64, RISC-V, WASM).
- 공개 예제와 데모 타깃, PostgreSQL 통합.

로컬 Windows x86_64에서도 `cargo nextest run --workspace` 513/513 통과, `cargo clippy --workspace --all-targets --all-features`와 `cargo fmt --check`가 깨끗하다.

## 0.1.0 회귀 비교

`v0.1.0` 태그(`6b893a1`)와 `develop`을 각각 Release로 빌드한 `avocet`으로 비교했다(Windows 11 x86_64).

- 0.1.0의 `tests/ui/pass` 파일 195개 모두 `check` 종료 상태가 같다.
- 0.1.0의 `main`이 있는 실행 픽스처 35개는 0.1.1에서 Debug·Release 출력과 종료 코드가 모두 0.1.0과 같다.
- 현재 실행 픽스처 42개 중 38개가 같다. 나머지 4개 중 `function_values_abi`, `function_values_storage`, `generic_expected_type`은 0.1.1의 새 기능을 쓰므로 0.1.0이 빌드하지 못한다. `implicit_optional`은 0.1.0이 잘못된 포인터로 중단(P13, 종료 코드 139)하고 0.1.1은 `main`, `fallback`을 출력한다.

## 성능

LLVM-4에 따라 CPU 벤치마크를 0.1.0 Release, 0.1.1 Cranelift Release, 0.1.1 LLVM Release로 다시 측정했다. 0.1.0은 모든 벤치마크를 Cranelift 폴백으로 빌드했다. 0.1.1 Cranelift는 `AVOCET_LLVM_CLANG`에 없는 경로를 주어 강제했다.

- 환경: Windows 11 x86_64, Intel Core Ultra 9 285K(24스레드).
- 방법: 실행 파일을 한 번 미리 실행한 뒤 세 실행 파일을 번갈아 11회 실행한 벽시계 시간(프로세스 시작 포함)의 중앙값(ms).
- 런타임: 개발 트리의 링커는 `debug`·`release` 디렉터리 중 수정 시각이 최신인 `libavocet_rt`를 고른다. 디버그 런타임이 링크되면 시간이 몇 배로 늘므로, 두 버전 모두 `AVOCET_RT_DIR`로 각자의 `target/release` 런타임을 지정했다.

| 벤치마크 | 0.1.0 Release | 0.1.1 Cranelift | 0.1.1 LLVM | LLVM 함수 |
| :--- | ---: | ---: | ---: | :--- |
| `numeric_loop` | 73.3 | 72.1 | 65.4 | 3/3 |
| `parser_scan` | 79.0 | 82.6 | 53.3 | 3/3 |
| `sort_bench` | 128.3 | 142.3 | 75.8 | 4/4 |
| `tree_update` | 140.7 | 140.8 | 65.3 | 2/2 |
| `cow_loop` | 112.4 | 118.5 | 46.4 | 2/2 |
| `json_decode` | 95.1 | 95.3 | 95.6 | 전체 폴백 |
| `arena_graph` | 71.0 | 71.2 | 70.9 | 3/3 |

- 세 실행 파일의 출력은 모두 같다. `json_decode`는 출력에 경과 시간(`elapsed=`)이 있어, 그 값을 뺀 출력이 같다.
- LLVM Release는 0.1.0 대비 `cow_loop` 59%, `tree_update` 54%, `sort_bench` 41%, `parser_scan` 33% 짧다. `json_decode`는 `std.time.now` 때문에 전체가 Cranelift로 빌드된다.
- 0.1.1 Cranelift의 `sort_bench`가 0.1.0보다 약 11% 느리고, `cow_loop`(5.4%)와 `parser_scan`(4.6%)도 느리다. 나머지 벤치마크의 차이는 2% 이내다. 0.1.1 Release의 기본 경로는 LLVM이므로 릴리스를 막지 않으며, 다음 릴리스에서 원인을 확인한다.

## 남은 LLVM 폴백

다음 18개 함수는 Cranelift에 남는다. 모두 0.1.0부터 있던 기능이며 0.1.1 범위 밖이다.

- 비동기 함수: `remediation_r4_async_poll`, `remediation_r4_threads`.
- `str`의 `chars`·`split`·`lines`와 슬라이스.
- `std.path`·`std.time`·`std.fs`·`std.env`·`std.io`.
- 동적 값 메서드(`value.__fmt` 등).

## 배포 절차

- 제품 버전(`Cargo.toml`, VS Code 확장)은 `0.1.1`이다. `CHANGELOG.md`의 `[0.1.1]` 절에 배포 날짜를 적었다.
- `develop`을 `main`에 `--no-ff`로 병합한다. `v0.1.1` 태그를 push하면 `.github/workflows/release.yml`이 릴리스 게이트를 다시 실행한 뒤 플랫폼별 패키지와 VS Code 확장을 만들어 GitHub Release에 올린다.

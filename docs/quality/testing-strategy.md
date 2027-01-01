---
title: 테스트 전략
id: QUALITY-TEST-001
type: quality
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-27
related: [QUALITY-CONF-001, QUALITY-MEM-001, QUALITY-PARITY-001, QUALITY-REL-001, QUALITY-PERF-001]
---

# 테스트 전략

## 테스트 종류

| 종류 | 위치 | 확인하는 것 |
| --- | --- | --- |
| 단위 | 각 크레이트의 `src`와 `tests` | 패스, 파서, 배치, 런타임 함수 |
| 진단 스냅샷 | [`tests/ui`](../../tests/ui/README.md) | AI-JSON의 코드, 위치, 패치 |
| 실행 픽스처 | `tests/ui/pass` | `check`를 통과한 프로그램이 실행되고 누수가 없는지 |
| 종단 간 | [`crates/avocet-cli/tests`](../../crates/avocet-cli/tests/README.md) | 배포하는 CLI로 JIT, Debug, Release, WASM |
| 퍼징 | `avocet-parser`의 `fuzz_proptest` | 임의 입력에서 패닉 없음 |
| 공개 예제 | [`verify_freeze_examples.py`](../../tests/verify_freeze_examples.py) | `examples`와 세 데모의 고정 출력 |
| 성능 | [`tests/benchmarks`](../../tests/benchmarks/README.md) | [성능 목표](performance-targets.md) |

## 작성 규칙

1. **진단을 먼저 쓴다.** 새 검사 규칙은 구현하기 전에 `tests/ui`의 입력과 기대 스냅샷을 추가한다.
2. **실행으로 증명한다.** 기능마다 컴파일한 프로그램을 Debug와 Release로 실행해 출력을 비교하는 테스트를 하나 이상 둔다. MIR이나 IR의 텍스트, 런타임 단위 테스트만으로 완료로 보지 않는다.
3. **메모리를 함께 검사한다.** 새 실행 픽스처는 `AVOCET_STRICT_ALLOC_AUDIT=1`을 통과해야 한다.
4. **버그는 회귀로 남긴다.** 고치기 전에 실패하는 테스트를 추가한다.
5. **건너뜀을 숨기지 않는다.** 도구가 없어 건너뛰면 기록한다. CI와 릴리스는 필수 변수를 설정해 건너뛰면 실패하게 한다.
6. **한 테스트는 20초를 넘기지 않는다.** 넘으면 nextest가 `SLOW`로 표시하므로 독립된 테스트로 나눈다. 반대로 트랩 없이 끝나는 짧은 사례는 한 프로그램으로 묶어 빌드 횟수를 줄인다. 트랩은 프로그램을 끝내므로 사례마다 테스트를 하나씩 둔다. 한도는 [`nextest.toml`](../../.config/nextest.toml)에 있다.
7. **시간 측정을 기능 검사와 나눈다.** 걸린 시간을 재거나 상한을 검사하는 테스트에는 `#[ignore = "speed test: run tools/run-local-tests.py --speed"]`를 붙인다. 같은 코드의 결과 검사는 시간 조건이 없는 별도 테스트로 남긴다. `#[ignore]`는 이 용도로만 쓴다.

필수 검사 변수는 [환경 변수](../reference/environment-variables.md#테스트)에 있다.

## 표준 라이브러리 API 범위

[`stdlib_api_coverage_e2e.rs`](../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs)가 공개 API의 계약마다 테스트가 있는지 센다. 현재 수치와 누락은 [집계 결과](../reports/stdlib-api-coverage.md)에 있다.

- **대상:** [선언 카탈로그](../design/stdlib/declarations-and-bindings.md#data-structures)의 공개 함수, 메서드, 필드, 마커 트레이트. `avocet doc --stdlib`과 같은 목록이다. `use` 없이 쓰는 `print`, `println`은 증거 목록의 `extra_apis`에 적는다. 타입은 그 메서드와 필드로 센다.
- **계약:** 모든 API는 정상 결과를 확인해야 한다. `Result`를 반환하면 `Err`, `T?`를 반환하면 `none`, `requires`가 있으면 트랩도 확인한다. 시그니처에 나타나지 않는 계약은 명세를 근거로 `extra_contracts`에 적는다.
- **증거:** 언어로 API를 호출해 그 계약을 확인하는 테스트 하나를 [`stdlib-api-coverage.json`](../../tests/stdlib-api-coverage.json)에 적는다. 런타임 단위 테스트는 증거로 쓰지 않는다.

API나 증거를 바꾸면 결과를 다시 만든다.

```sh
AVOCET_UPDATE_STDLIB_COVERAGE=1 cargo test -p avocet-cli --test stdlib_api_coverage_e2e
```

결과가 오래됐거나 증거로 적은 테스트가 없으면 테스트가 실패한다. 누락 자체는 실패로 처리하지 않는다.

## 로컬 테스트

원격 CI가 모든 검사를 실행하고 통과 여부를 정한다. 로컬 테스트는 CI를 대신하지 않는다. CI에서 날 오류를 푸시하기 전에 찾는 것이 목적이며, CI는 로컬 결과를 확인하지 않는다. `main`에 푸시하기 전에 저장소 루트에서 실행한다.

```sh
python tools/run-local-tests.py
```

CI의 검사 중 그 PC에서 실행할 수 있는 것을 차례로 실행한다. 한 검사가 실패해도 나머지를 계속하고, 끝에 결과와 실행하지 못한 검사를 요약한다.

| 검사 | 내용 | 실행 환경 |
| --- | --- | --- |
| `format`, `docs`, `extension`, `stdlib`, `clippy` | 포맷, 문서, VS Code 확장 설정, 표준 라이브러리 선언, Clippy | 모두 |
| `tests` | 워크스페이스의 모든 테스트(Debug) | 모두 |
| `fuzz` | 파서 퍼징(Release) | 모두 |
| `parity` | Python 프로토타입과의 진단 비교 | 모두 |
| `package` | 배포 패키지를 만들어 저장소 밖에서 검사. 배포용 런타임을 LTO로 빌드하므로 몇 분 걸린다 | 모두 |
| `examples` | 공개 예제와 데모 | Linux x86_64 |
| `asan` | 런타임, MIR, FFI, HAL, JIT의 ASAN·LSAN | Linux x86_64, Rust nightly |

Windows에서는 WSL에서 `examples`와 `asan`을 실행할 수 있다. 다른 플랫폼, 교차 타깃, PostgreSQL, TSAN, `mlir-opt`, 최대 메모리 검사는 CI에서만 확인한다.

문제가 되는 검사만 골라 실행할 수 있다.

```sh
python tools/run-local-tests.py clippy tests         # 이름을 준 검사만
python tools/run-local-tests.py --test rt_map_storage  # 테스트나 파일 이름에 이 문자열이 있는 테스트만
python tools/run-local-tests.py --failed             # 지난번에 실패한 테스트만
```

`cargo-nextest`, C 컴파일러, LLVM `clang`, Wasmtime(CLI와 Python 패키지)이 필요하고, 없으면 건너뛰지 않고 실패한다. Vulkan 1.1 이상의 GPU가 있으면 GPU 테스트도 실행한다. GPU를 쓰는 백엔드를 직접 고르려면 `AVOCET_TEST_GPU`를 설정한다.

### 속도 측정

CI는 속도를 측정하지 않는다. 다음 명령은 속도 테스트를 Release로 한 번에 하나씩 실행하고 결과를 화면에 출력한다. 상한을 넘은 테스트는 두 번까지 다시 측정하고 재시도한 사실을 출력한다. 측정하는 동안 다른 무거운 작업을 하지 않는다.

```sh
python tools/run-local-tests.py --speed
```

## CI 작업

CI는 Linux, macOS, Windows에서 모든 테스트를 실행한다. 시간을 줄이려고 플랫폼마다 테스트를 세 작업으로 나눈다. 나누지 않는 검사(포맷, 문서, Clippy, 퍼징, 프로토타입 비교)는 첫 작업에서 실행한다.

같은 테스트를 같은 조건으로 두 작업에서 실행하지 않는다. 다시 실행하는 것은 조건이 다를 때뿐이다. 예를 들면 Sanitizer, 교차 타깃, Release 빌드, 또는 기본 작업에 없는 의존성(PostgreSQL, Vulkan, PyTorch)이 필요한 경우다.

| 작업 | 플랫폼 |
| --- | --- |
| 포맷, Clippy, 모든 테스트(C 라이브러리, LLVM, Wasmtime 필수), 파서 퍼징, 프로토타입 비교 | Linux, macOS, Windows |
| 배포 패키지 스모크. 푼 패키지로 테스트, Debug·Release 빌드와 실행, 실행 파일 크기를 검사한다. Windows에서는 PATH에 Rust와 gcc가 없는 상태의 빌드도 검사하고, `link.exe`와 자동으로 고른 링커를 모두 쓴다 | Linux, macOS, Windows |
| 문서 검사 | Linux |
| 공개 예제와 데모, Wasmtime | Linux |
| PostgreSQL 통합 | Linux |
| ASAN·LSAN, 최대 메모리 10 MiB | Linux nightly |
| TSAN | Linux nightly |
| `mlir-opt` 검증 | Linux |
| x86_64, ARM64, RISC-V, WASM 교차 컴파일과 구조적 동등 비교의 QEMU 실행 | Linux |

정의는 [`ci.yml`](../../.github/workflows/ci.yml)에 있다. CI와 [FFI·Vulkan 감사](../../.github/workflows/platform-audit.yml)는 `main`과 `develop`으로의 push 및 모든 PR에서 실행된다. CI는 수동으로도 실행할 수 있다.

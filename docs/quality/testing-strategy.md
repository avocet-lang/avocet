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

- **대상:** `avocet doc --stdlib`이 나열하는 함수, 메서드, 공개 필드, 마커 트레이트와 컴파일러의 내장 메서드. 둘 다에 없는 API는 증거 목록의 `extra_apis`에 적는다. 타입은 그 메서드와 필드로 센다.
- **계약:** 모든 API는 정상 결과를 확인해야 한다. `Result`를 반환하면 `Err`, `T?`를 반환하면 `none`, `requires`가 있으면 트랩도 확인한다. 시그니처에 나타나지 않는 계약은 명세를 근거로 `extra_contracts`에 적는다.
- **증거:** 언어로 API를 호출해 그 계약을 확인하는 테스트 하나를 [`stdlib-api-coverage.json`](../../tests/stdlib-api-coverage.json)에 적는다. 런타임 단위 테스트는 증거로 쓰지 않는다.

API나 증거를 바꾸면 결과를 다시 만든다.

```sh
AVOCET_UPDATE_STDLIB_COVERAGE=1 cargo test -p avocet-cli --test stdlib_api_coverage_e2e
```

결과가 오래됐거나, 증거로 적은 테스트가 없거나, 호출할 수 없다고 적은 API가 동작하면 테스트가 실패한다. 누락 자체는 실패로 처리하지 않는다.

## 로컬 테스트

플랫폼과 무관한 테스트와 속도 측정은 개발자의 PC에서 실행하고, CI는 그 결과만 확인한다. `main`에 푸시하기 전에 저장소 루트에서 실행한다.

```sh
python tools/run-local-tests.py
```

이 명령 하나가 다음을 차례로 실행한다.

1. CI에서 실행하는 것을 포함한 워크스페이스의 모든 테스트(Debug)
2. Python 프로토타입과의 진단 비교
3. 속도 측정(Release, 한 번에 하나씩)

`cargo-nextest`, LLVM `clang`, Wasmtime이 필요하고, 없으면 건너뛰지 않고 실패한다. Vulkan 1.1 이상의 GPU가 있으면 GPU 테스트도 실행하고, 장치 이름을 보고서에 남긴다. GPU를 쓰는 백엔드를 직접 고르려면 `AVOCET_TEST_GPU`를 설정한다. 속도 측정 중에는 다른 무거운 작업을 하지 않는다. 상한을 넘은 속도 테스트는 두 번까지 다시 측정하고, 재시도한 사실을 보고서에 남긴다.

속도만 측정할 때는 다음을 실행한다. 결과를 화면에 출력하고 보고서는 바꾸지 않는다.

```sh
python tools/run-local-tests.py --speed
```

### 결과 보고서

결과는 [`docs/reports/local-tests/`](../reports/local-tests/README.md)에 생긴다. 실패가 있어도 보고서를 만들므로, 실패 목록을 보고 고친 뒤 다시 실행한다. 모두 통과한 보고서를 소스와 함께 커밋한다. 푸시 전에 CI와 같은 검사를 실행할 수 있다.

```sh
python tools/run-local-tests.py --verify
```

부하 때문에 시간 제한을 넘긴 경우처럼 소스를 고치지 않아도 되는 실패는 그 테스트만 다시 실행할 수 있다. 이름의 일부를 주면 실패한 테스트 중 일치하는 것만, 주지 않으면 실패한 테스트를 모두 실행한다.

```sh
python tools/run-local-tests.py --rerun
python tools/run-local-tests.py --rerun u64_function_values_trap
```

통과한 테스트는 실패 목록에서 빠지고 `다시 실행해 통과한 테스트`에 남는다. 나머지 결과를 그대로 쓰므로 소스 지문, PC, 도구 버전이 전체 실행 때와 같아야 한다. 다르거나 빌드·프로토타입 비교가 실패했으면 거부하므로 전체를 다시 실행한다. 다시 실행해야만 통과하는 테스트는 시간 제한이나 부하를 줄이는 방법을 찾는다.

보고서는 다음을 모두 만족할 때 유효하다.

- 보고서의 소스 지문이 현재 소스와 같다. 지문은 테스트에 영향을 주는 파일의 경로와 내용으로 계산한다. `docs/spec/`을 뺀 `docs/`, `.github/`, 루트의 Markdown은 제외하므로 문서만 고치면 다시 실행하지 않아도 된다.
- 세 검사에 통과한 테스트가 있고 실패가 없다.

병합하면 소스가 달라질 수 있다. PR의 CI는 `main`과 병합한 결과를 검사하므로, `main`이 앞서 있으면 먼저 병합하고 다시 실행한다. 이 검사는 실행을 빠뜨리거나 오래된 결과를 올리는 실수를 막는다. 보고서를 손으로 고치는 것까지 막지는 못한다.

## CI 작업

CI의 테스트는 플랫폼에 따라 결과가 달라지는 것(런타임, 네이티브 코드와 링크, C ABI, 파일, 프로세스, 네트워크)과 배포 품질에 핵심적인 것(릴리스 게이트, 배포하는 CLI·LSP·MCP)으로 제한한다. 목록은 [`nextest.toml`](../../.config/nextest.toml)의 `ci` 프로필에 있다. 새 테스트가 이 조건에 맞으면 그 목록에 추가한다.

같은 테스트를 같은 조건으로 두 작업에서 실행하지 않는다. `ci` 프로필에 있는 테스트를 다른 작업에서 다시 실행하는 것은 조건이 다를 때뿐이다. 예를 들면 Sanitizer, 교차 타깃, Release 빌드, 또는 `ci` 작업에 없는 의존성(PostgreSQL, Vulkan, PyTorch)이 필요한 경우다.

| 작업 | 플랫폼 |
| --- | --- |
| [로컬 테스트 보고서](#결과-보고서)의 유무와 유효성 | Linux |
| 포맷, Clippy, `ci` 프로필 테스트(C 라이브러리와 LLVM 필수) | Linux, macOS, Windows |
| 문서 검사 | Linux |
| 공개 예제와 데모, Wasmtime | Linux |
| PostgreSQL 통합 | Linux |
| ASAN·LSAN, 최대 메모리 10 MiB | Linux nightly |
| TSAN | Linux nightly |
| `mlir-opt` 검증 | Linux |
| x86_64, ARM64, RISC-V, WASM 교차 컴파일과 구조적 동등 비교의 QEMU 실행 | Linux |

정의는 [`ci.yml`](../../.github/workflows/ci.yml)에 있다. CI는 `main`으로의 push와 PR에서 실행된다.

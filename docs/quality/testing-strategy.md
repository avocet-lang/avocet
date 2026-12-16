---
title: 테스트 전략
id: QUALITY-TEST-001
type: quality
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-16
related: [QUALITY-CONF-001, QUALITY-MEM-001, QUALITY-PARITY-001, QUALITY-REL-001]
---

# 테스트 전략

## 테스트 종류

| 종류 | 위치 | 확인하는 것 |
| --- | --- | --- |
| 단위 | 각 크레이트의 `src`와 `tests` | 패스, 파서, 배치, 런타임 함수 |
| 진단 스냅샷 | [`tests/ui`](../../tests/ui/README.md) | AI-JSON의 코드, 위치, 패치 |
| 실행 픽스처 | `tests/ui/pass` | `check`를 통과한 프로그램이 실행되고 누수가 없는지 |
| 종단 간 | `crates/avocet-cli/tests` | 배포하는 CLI로 JIT, Debug, Release, WASM |
| 퍼징 | `avocet-parser`의 `fuzz_proptest` | 임의 입력에서 패닉 없음 |
| 공개 예제 | [`verify_freeze_examples.py`](../../tests/verify_freeze_examples.py) | `docs/examples`와 세 데모의 고정 출력 |
| 성능 | [`tests/benchmarks`](../../tests/benchmarks/README.md) | [성능 목표](performance-targets.md) |

## 작성 규칙

1. **진단을 먼저 쓴다.** 새 검사 규칙은 구현하기 전에 `tests/ui`의 입력과 기대 스냅샷을 추가한다.
2. **실행으로 증명한다.** 기능마다 컴파일한 프로그램을 Debug와 Release로 실행해 출력을 비교하는 테스트를 하나 이상 둔다. MIR이나 IR의 텍스트, 런타임 단위 테스트만으로 완료로 보지 않는다.
3. **메모리를 함께 검사한다.** 새 실행 픽스처는 `AVOCET_STRICT_ALLOC_AUDIT=1`을 통과해야 한다.
4. **버그는 회귀로 남긴다.** 고치기 전에 실패하는 테스트를 추가한다.
5. **건너뜀을 숨기지 않는다.** 도구가 없어 건너뛰면 기록한다. CI와 릴리스는 필수 변수를 설정해 건너뛰면 실패하게 한다.
6. **시간 한도 안에서 나눈다.** 한 테스트가 제한 시간에 가까우면 독립된 테스트로 나눈다. 한도는 [`nextest.toml`](../../.config/nextest.toml)에 있다.

필수 검사 변수는 [환경 변수](../reference/environment-variables.md#테스트)에 있다.

## CI 작업

| 작업 | 플랫폼 |
| --- | --- |
| 포맷, Clippy, 전체 테스트, C 라이브러리와 LLVM 필수 단계 | Linux, macOS, Windows |
| 문서 검사 | Linux |
| 공개 예제와 데모, Wasmtime | Linux |
| PostgreSQL 통합 | Linux |
| ASAN·LSAN, 최대 메모리 10 MiB | Linux nightly |
| TSAN | Linux nightly |
| `mlir-opt` 검증 | Linux |
| x86_64, ARM64, RISC-V, WASM 교차 컴파일 | Linux |

정의는 [`ci.yml`](../../.github/workflows/ci.yml)에 있다. CI는 `main`으로의 push와 PR에서 실행된다.

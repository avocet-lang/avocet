# Week 83 RC 게이트 및 Feature Freeze 판정

## 판정

Feature Freeze와 RC 통합 게이트를 완료 처리하지 않는다. Linux WSL2에서 전체 CI 프로필의 워크스페이스 테스트 425개가 통과했고, 포맷과 Clippy도 통과했다. 다만 Week 80/82의 LLVM 실행 및 메모리 기준과 Week 83의 타깃·커버리지·모델 검증이 남아 있어 공개 API 동결 조건을 충족하지 못했다. 마일스톤은 미완료 상태로 유지한다.

## 이번 점검에서 수정한 항목

- 베타 4 검증 보고서가 압축 명세를 `v0.4.13`으로 기록했지만 현재 영문·한국어 명세는 `v0.4.14`였다. 보고서 값을 동기화해 릴리스 artifact 회귀를 통과시켰다.
- CPU 최적화 회귀가 LLVM 모듈 전체에서 `alloca [2 x i64]`를 검색했다. 호출부에 인라인되어 사용되지 않는 `make_vec` 함수의 heap 할당까지 검사해 실패했다. 이제 `sum_vecs` 함수 본문에서 16바이트 스택 할당과 heap 할당 부재를 확인한다.
- JSON 런타임은 레코드와 튜플 필드를 모두 8바이트 슬롯으로 저장했지만 컴파일러의 Value Layout은 compact 필드 크기와 stride를 사용했다. JSON 레코드·튜플의 저장, 조회, 해제에 타입별 배치와 튜플의 네이티브 narrow-integer 확장 규칙을 반영했다. `i8`, `f32`, 중첩 레코드와 튜플을 포함한 JSON fixture가 strict ownership audit에서 통과한다.
- 풀 ID 발급기가 Rust 1.95에 추가된 `AtomicU64::try_update`를 사용해 저장소 MSRV 1.85와 맞지 않았다. Relaxed `compare_exchange_weak` 루프로 바꿔 토큰 비재사용·고갈 트랩 동작을 유지했다. `avocet_list_data`에 누락된 Safety 계약도 추가했다.
- [풀 ID 설계 문서](../pool-spec.md), [API 개선안](../api-improvement-plan.md), [Week 77 검증 기록](week77-freeze-validation.md)의 완료되지 않은 현재형 설명을 후속 구현과 남은 게이트에 맞게 갱신했다.

## 검증

| 검증 | 결과 |
| --- | --- |
| `PATH=/home/doosik/.wasmtime/bin:$PATH XDG_CACHE_HOME=/tmp/avocet-wasmtime-cache cargo nextest run --workspace --profile ci` | 425/425 통과, 건너뜀 0. 로컬 loopback 테스트를 위해 네트워크 샌드박스 밖에서 실행 |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 통과 |
| `cargo fmt --all -- --check` 및 `git diff --check` | 통과 |
| Wasmtime CLI `48.0.11` | WASI Component 회귀와 Week 82 다중 워드 그래프 출력 비교 통과 |

전체 워크스페이스 실행 뒤 풀 ID 토큰의 MSRV 호환 CAS 변경을 반영했다. 변경 후 관련 회귀를 다시 확인한 결과 `cargo test -p avocet-rt` 72/72 통과, `cargo test -p avocet-cli --test std_core_arena_e2e` 3/3 통과다. Clippy와 포맷 검증도 이 변경 뒤 다시 통과했다.

전체 CI 테스트 명령은 Wasmtime CLI 테스트를 실행했다. Python `wasmtime` 모듈은 설치되어 있지 않아 Python 호스트 fixture는 별도로 실행하지 않았다. 프로젝트 CI에서는 Python Wasmtime을 설치하고 `AVOCET_REQUIRE_WASMTIME=1`로 해당 경로를 필수화한다.

## Feature Freeze 전에 남은 검증

- 현재 실행 환경에는 `clang`, `llc`, `llvm-as`, `mlir-opt`가 없다. LLVM IR 생성·구조 테스트와 fallback 경로는 통과했지만 LLVM 오브젝트 생성·실행 및 Cranelift/WASI 결과 비교는 확인하지 못했다. Week 80·82 완료 조건에 남아 있다.
- Week 82에 기록한 scalar·graph 시간은 짧은 프로세스 표본이고, graph peak RSS 실측은 없다. 저장 ID의 논리적 payload 증가 추정은 실측 메모리 지표를 대체하지 않는다.
- Week 71~76의 공개 예제 전체와 필수 HTTP·NumPy·GPU demo target 조합을 이 실행에서 모두 반복 검증하지 못했다. `tests/verify_freeze_examples.py`는 이 환경에 없는 NumPy와 실제 LLVM 도구가 필요한 조합을 포함한다.
- macOS·Windows GitHub Actions 결과를 확인하지 못했다. 현재 로컬 실행은 Linux WSL2에 한정된다.
- 표준 라이브러리 핵심 API의 inline test 및 contract 100% 커버리지 수치를 생성하지 않았다.
- 기존 Week 68의 recorded model replay는 현재 압축 명세 해시와 맞지 않는다. 현재 prompt에서의 새 LLM 측정 결과가 없다.

이 항목들이 검증되기 전에는 `v0.1.0` Feature Freeze를 선언하지 않는다. 현재 Value Layout 상태는 [Value Layout 설계·이행 기록](../value-layout.md), ID 계약은 [풀 설계](../pool-spec.md)에 기록한다.

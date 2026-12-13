# Week 77 동결 및 RC 후보 통합 검증

검증 기준은 Week 76 커밋 `7062308`과 이 변경의 워크트리다. 릴리스 판정 기준은 Week 77·78의 기존 게이트를 따른다. [마일스톤](../milestone.md) · [API 개선안의 동결 전 항목](../api-improvement-plan.md#1-동결-전에-해결할-계약)

이 보고서의 아래 판정은 Week 77 시점의 기록이다. 풀 ID 결함은 Week 79~82의 Value Layout 작업에서 수정되어 현재 계약은 [풀 설계](../pool-spec.md)와 두 언어 명세에 반영되었다. 동결에 대한 최신 판정과 남은 근거는 [Week 83 RC 게이트 기록](week83-rc-gate.md)을 참고한다.

## CI 실패와 수정

- 보고된 세 건은 모두 약 60초에 종료됐다. 수정 전 테스트를 같은 `ci` 프로필로 로컬에서 골라 실행하니 23.829초, 27.045초, 29.662초로 통과했다. 확인 가능한 최근 GitHub 실행 `48975446967`에서도 세 테스트는 통과했고, Ubuntu에서 각각 36.832초, 36.933초, 45.059초가 걸렸다. 보고된 시간 초과의 원격 실행 ID는 확인 범위 밖에 있다. [최근 GitHub Actions 실행](https://github.com/doosik71/avocet/actions/runs/48975446967)
- 0으로 나누기·나머지와 불변식 실패의 여섯 사례를 두 테스트로, 좁은 정수 오버플로의 일곱 네이티브 사례를 두 테스트로 분리했다. 각각 Debug와 Release에서 종료 코드와 기존 진단을 검사한다. JIT 오버플로는 별도 테스트에서 AI-JSON을 확인한다. `link-heavy` 그룹은 다섯 링크 집약 테스트의 동시 실행을 두 개로 제한하고 기본·CI 프로필 모두 60초 간격으로 최대 세 번까지 허용한다. 전체 워크스페이스의 기본 한도와 재시도 정책은 기존 설정을 적용한다. [nextest 설정](../../.config/nextest.toml) · [R1 회귀](../../crates/avocet-cli/tests/remediation_r1_e2e.rs) · [R3 회귀](../../crates/avocet-cli/tests/remediation_r3_e2e.rs) · [nextest 그룹 설정](https://nexte.st/docs/configuration/test-groups/)
- SIMD의 Debug CI는 기존 입력과 커널 호출 재배치를 검사하고 각 실행 파일을 한 번씩 실행한다. 고정 체크섬과 C SIMD 대조를 유지한다. Release 테스트는 빈 프로세스 보정과 5회 중앙값을 수집한다. [SIMD 회귀](../../crates/avocet-cli/tests/simd_benchmarks_e2e.rs)
- 최근 원격 실행의 MLIR 스냅샷을 Week 76의 `println` 호출에 맞췄다. Windows 출력 테스트는 체크아웃 줄 끝을 먼저 통일하고 리터럴 안에 CRLF를 의도적으로 삽입한다. Windows의 MCP 지연 검사는 첫 요청과 캐시 이후 7회 중앙값을 따로 기록하고, 기존 Debug 100 ms·Release 10 ms 예산을 중앙값에 적용한다. 로컬에서 추가로 발견한 NumPy 테스트는 두 소스 파일을 프로젝트로 낮추고 실제 예제 출력과 NumPy 스텁 경로를 검증하도록 고쳤다. [GitHub Actions 실행](https://github.com/doosik71/avocet/actions/runs/48975446967) · [Windows 출력 회귀](../../crates/avocet-cli/tests/wasm_cli_e2e.rs) · [MCP 성능 회귀](../../crates/avocet-cli/tests/beta2_release_qa_e2e.rs) · [NumPy FFI 회귀](../../crates/avocet-codegen-cranelift/tests/ffi_py_tests.rs)

## 표준 라이브러리 동결 범위

| 영역 | 기준 계약 및 실행 범위 |
| :--- | :--- |
| 동기 파일·경로·시간 | 네이티브와 WASI Preview 2. WASI 파일 경로는 호스트가 사전 개방한 디렉터리 범위에서 사용한다. `write_new`의 배타적 파일 생성과 `rename_new`의 덮어쓰기 방지·부분 실패 상태를 명세에 기록했다. |
| 비동기 파일 I/O·네트워크·프로세스 | 비동기 텍스트 파일 I/O, TCP/TLS·HTTP, 서브프로세스는 네이티브다. 별도 플랫폼 요구와 WASI 미지원 진단을 회귀에서 검증한다. TLS는 지원 호스트 아키텍처를 따른다. |
| 표준 입출력·URL·MIME | `read_line`, `std.url.parse`, `std.mime.from_extension`은 네이티브·WASI에서 실행한다. 문자열·정수·불리언의 stdout 바이트를 타깃별로 비교한다. stderr 도우미, 환경 변수·프로세스 인자 조회는 네이티브 범위다. |
| 아레나·컬렉션·계산 | 같은 풀의 복사와 슬롯 재사용에서 ID 동작을 기록했다. 교차 풀 ID 혼용은 Week 79~82의 128비트 ID 및 backend 이관으로 수정됐으며, 현재 차단 항목은 LLVM 실행·메모리 측정과 타깃별 증거다. WASM과 GPU의 컬렉션·커널 실행은 명세의 지원 레이아웃과 타깃 제약을 따른다. GPU 장치 실행과 CPU 폴백을 따로 기록한다. |
| 문서·도구 | 비동기 파일 API 두 개와 URL·MIME 선언을 생성 문서에 실었다. 이 범위의 차이는 기존 호출 시그니처와 별도로 플랫폼 동작과 문서에서 설명한다. |

[영문 압축 명세](../spec/avocet-spec.md) · [한국어 압축 명세](../spec/avocet-spec.ko.md) · [네트워킹 계약](../../stdlib/std/network.md) · [WASI 연산표](../../crates/avocet-codegen-mlir/src/wasm_system.rs) · [생성 문서 회귀](../../crates/avocet-cli/tests/week69_docs_registry_e2e.rs)

## 통합 검증 기록

- 로컬 Linux x86-64에서 전체 CI 프로필을 루프백 네트워크 접근 허용 상태로 실행해 413/413 통과, 0 건너뜀을 확인했다. 이 검증에는 HTTP·TCP/TLS·MCP 통합, 50 ms 런타임 예산과 분할한 네이티브 트랩·SIMD 사례가 포함된다. 샌드박스 안의 407/413 결과는 로컬 바인딩 차단과 실행 오버헤드로 발생했으며 통합 결과로 채택하지 않았다. `cargo fmt --all -- --check`와 `cargo clippy --locked --offline --workspace --all-targets --all-features -- -D warnings`도 통과했다.
- Linux x86-64에서 공개 튜토리얼·레시피 25개와 checkout/pricing 패키지를 검증했다. HTTP, NumPy, GPU의 필수 데모 12개 경로가 각각 3회 실행됐고 건너뜀은 0건이었다. NumPy와 GPU의 이식 가능한 계산은 실제 clang 19 LLVM Release와 Wasmtime WIT에서 결과가 일치했다. GPU 앱은 Debug·Release에서 lavapipe Vulkan 디스패치를 확인했다. [공개 예제 재현 명령](../examples/README.md#공개-예제와-데모-타깃-검증)
- 동시 파일 이동의 승자·패자 상태, WASI에서의 기존 파일 보존과 지원하지 않는 비동기 호출, 아레나 복사와 `clear` 이후의 ID, 생성 문서의 새 항목을 회귀에서 확인했다. Week 71~76의 네이티브·WASI 계약 회귀를 GitHub Actions의 공개 예제 잡에도 추가했다. [CI 워크플로](../../.github/workflows/ci.yml)
- Week 68의 실제 Qwen 응답을 기록 당시의 압축 명세(`f4b1c94`)로 현재 컴파일러에서 재생해 두 번 이내 90/100을 재확인했다. 현재 명세의 프롬프트 해시는 기록과 달라 현재 프롬프트로 재생하면 하네스가 기록을 거부한다. 현재 프롬프트의 신규 실시간 측정은 확인 대기다. [Week 68 측정 보고서](../../tests/benchmarks/ai_self_healing_week68_report.md) · [재생 계약](../../tests/benchmarks/self_healing/README.md)

## 동결 판정에 남은 근거

Week 77 당시에는 Feature Freeze를 선언하지 않았다. 그때 기록한 교차 풀 ID 결함은 후속 Value Layout 주차에서 수정됐다. 이 보고서 작성 이후에도 확인되지 않았던 Windows·macOS GitHub Actions 결과, 핵심 모듈 API의 인라인 테스트·계약 커버리지 수치, 현재 프롬프트에서의 모델 측정은 Week 83 점검 시점에도 릴리스 근거로 사용할 최신 결과가 없다. 현재 남은 구현 게이트와 로컬 통합 테스트 결과는 [Week 83 RC 게이트 기록](week83-rc-gate.md)에 갱신한다. 이 과거 기록은 RC 통과 선언이 아니다.

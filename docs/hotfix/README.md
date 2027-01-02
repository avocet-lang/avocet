# Hotfix 계획

hotfix 계획은 이슈별 작업의 범위, 근거, 구현 순서와 완료 조건을 기록한다. 백로그에서 옮긴 기능·성능·검증 과제는 초안이며 일정 배정을 뜻하지 않는다. 구현 설계 자체를 새로 정의하지 말고, 필요한 명세·설계 문서를 확인해 링크한다.

> [!NOTE]
> **GitHub Issues 및 Projects 이전 안내 (2027-01-02):**
> 2027-01-02부터 hotfix·결함·백로그 관리의 단일 원본은 [GitHub Issues (`label:hotfix`)](https://github.com/avocet-lang/avocet/issues?q=label%3Ahotfix)와 [Avocet Development (GitHub Projects #2)](https://github.com/orgs/avocet-lang/projects/2)로 이전했다.
>
> - 기존 미완료 hotfix 51건(Open, `P0`~`P5`·`on-hold` 라벨)과 [`completed/`](completed/README.md) 151건(Closed)을 모두 GitHub Issues와 Project #2에 등록했다.
> - 이 디렉터리와 [`completed/`](completed/README.md)의 기존 문서는 과거 기록 보존용 아카이브로 유지한다.
> - 신규 hotfix와 결함·개선 작업은 이 디렉터리에 문서를 추가하지 않고 [GitHub Issues](https://github.com/avocet-lang/avocet/issues)에서 `hotfix` 라벨과 등급 라벨(`P0`~`P5`, `on-hold`)을 붙여 관리한다([`template.md`](template.md)의 항목 구성은 이슈 본문 작성 기준으로 계속 참고할 수 있다).

## 계획 파일 작성

1. [`template.md`](template.md)를 복사한다.
2. 파일 이름은 `YYYY-MM-DD-<주제>.md`로 정하고, 주제는 소문자와 하이픈으로 쓴다.
3. 재현 절차와 현재 결과를 기록하고, 예상 결과 및 원인 판단의 근거를 구분한다.
4. 변경 대상과 필요한 명세·설계·테스트를 식별하고, 작고 검증 가능한 구현 단계로 나눈다.
5. 관련 백엔드와 회귀 범위를 포함한 완료 조건을 적는다. 아직 확인하지 않은 결과를 완료로 표시하지 않는다.
6. hotfix가 끝나면 실제 변경과 검증 결과를 계획에 반영하고 문서를 `completed/`로 옮긴다. 장기 작업은 해당 마일스톤이나 백로그로 옮긴다.

완료된 계획은 [완료 hotfix 목록](completed/README.md)에서 찾는다.

## 계획 목록

위에서부터 하나씩 진행한다. 순서는 피해의 크기(메모리 안전성, 올바른 프로그램의 거부, 검증 신뢰성, 백엔드 차이, 성능, 새 기능)로 정하고, 같은 등급에서는 선행 관계를 따른다. 등급은 작업 순서만 나타내며 일정 배정이나 설계 승인을 뜻하지 않는다.

| 순서 | 등급 | 계획 | 범위 | 상태 |
| --- | --- | --- | --- | --- |
| 13 | P1 | [수치 트랩 메시지에 소스 위치가 없음](2026-12-30-numeric-trap-source-location.md) | `avocet run`과 실행 파일의 `E3020`·`E3021`·`E3024`·`E3025`가 위치를 알리지 않음. RFC-0022 완료 조건 | 진행 중 |
| 14 | P2 | [Windows 신규 실행 파일 실패](2026-12-26-windows-new-exe-failures.md) | 갓 만든 실행 파일의 실행이나 덮어쓰기가 간헐적으로 실패. Windows CI에서도 발생 | 초안 |
| 16 | P2 | [비동기 취소 테스트의 간헐 실패](2026-12-26-async-cancellation-test-flakiness.md) | 검증 | 초안 |
| 19 | P2 | [릴리스 공개 심볼 비교](2026-12-26-release-symbol-comparison.md) | 검증 | 초안 |
| 19a | P2 | [가이드 코드 블록 검사](2026-12-30-guide-code-block-check.md) | 검증. 가이드의 `avocet` 블록 23개를 자동으로 검사하지 않음 | 초안 |
| 31 | P3 | [LLVM 교차 타깃과 오브젝트 방출](2026-12-26-llvm-cross-target-objects.md) | 컴파일러와 백엔드 | 초안 |
| 34b | P4 | [편집 뒤 MCP 증분 검사가 느려짐](2026-12-27-mcp-incremental-check-latency.md) | 1만 줄 프로젝트의 증분 검사가 5.7 → 7.1ms. 상한 10ms 안 | 초안 |
| 35 | P4 | [Cranelift Map 빌린 투영](2026-12-26-cranelift-map-borrowed-projection.md) | 성능 최적화 | 초안 |
| 36 | P4 | [Map 조회의 Some 상자 할당](2026-12-26-map-option-allocation.md) | 성능 최적화 | 초안 |
| 37 | P4 | [Map 조회 오버헤드](2026-12-26-map-lookup-overhead.md) | 성능 최적화 | 초안 |
| 38 | P4 | [정렬 핫 패스 성능](2026-12-26-sorting-hot-path.md) | 성능 최적화 | 초안 |
| 38a | P4 | [`scale_add`의 SIMD 처리량](2026-12-27-simd-scale-add-throughput.md) | C SIMD의 75% 수준이고 측정이 흔들림 | 초안 |
| 38b | P4 | [레코드 재사용 갱신 성능](2026-12-27-fbip-tree-update-performance.md) | `tree_update`가 C의 76% 수준 | 초안 |
| 38c | P4 | [문자열 캡처 클로저와 enum 풀의 작은 성능 저하](2026-12-27-closure-and-pool-small-slowdowns.md) | Linux `closure_make_str` +5%, Windows `pool_msg` +5% | 초안 |
| 38d | P4 | [`parser_scan` 성능](2026-12-30-parser-scan-performance.md) | Windows에서 C의 85–88% 수준 | 초안 |
| 38e | P4 | [CPU·WASM·GPU 비교 벤치마크 보고서](2026-12-30-benchmark-comparison-report.md) | 검증. C·Rust·Python 대비 결과와 미달 사유 공개(REL-2) | 초안 |
| 39 | P4 | [Id 그래프 최대 메모리](2026-12-26-id-graph-peak-memory.md) | 검증 | 초안 |
| 40 | P5 | [std.net 바이트 I/O와 UTF-8](2026-12-26-std-net-byte-io.md) | 표준 라이브러리 | 초안 |
| 41 | P5 | [고유 임시 파일](2026-12-26-unique-temp-files.md) | 표준 라이브러리 | 초안 |
| 42 | P5 | [크기 제한 및 청크 I/O](2026-12-26-bounded-io.md) | 표준 라이브러리 | 초안 |
| 43 | P5 | [표준 파일 핸들](2026-12-26-file-handles.md) | 표준 라이브러리 | 초안 |
| 44 | P5 | [HTTP 요청과 응답 값 타입](2026-12-26-http-value-types.md) | 표준 라이브러리 | 초안 |
| 45 | P5 | [HTTP 연결 재사용](2026-12-26-http-connection-reuse.md) | 표준 라이브러리 | 초안 |
| 46 | P5 | [HTTP 서버 단계별 종료](2026-12-26-http-graceful-shutdown.md) | 표준 라이브러리 | 초안 |
| 47 | P5 | [프로세스 스트리밍](2026-12-26-process-streaming.md) | 표준 라이브러리 | 초안 |
| 48 | P5 | [장기 실행 프로세스](2026-12-26-long-running-processes.md) | 표준 라이브러리 | 초안 |
| 49 | P5 | [자식 프로세스 트리 제어](2026-12-26-process-tree-control.md) | 표준 라이브러리 | 초안 |
| 50 | P5 | [JSON 유연한 디코딩](2026-12-26-json-flexible-decoding.md) | 표준 라이브러리 | 초안 |
| 51 | P5 | [DB 타입 있는 바인딩](2026-12-26-db-typed-bindings.md) | 표준 라이브러리 | 초안 |
| 52 | P5 | [타입 별칭](2026-12-26-type-aliases.md) | 언어 | 초안 |
| 53 | P5 | [트레이트 기본 메서드](2026-12-26-trait-default-methods.md) | 언어 | 초안 |
| 54 | P5 | [메서드 참조](2026-12-26-method-references.md) | 언어 | 초안 |
| 55 | P5 | [가변 캡처 클로저](2026-12-26-mutable-closure-captures.md) | 언어 | 초안 |
| 56 | P5 | [트레이트 객체](2026-12-26-trait-objects.md) | 언어 | 초안 |
| 57 | P5 | [운영체제 스크립트 런처](2026-12-26-os-script-launcher.md) | 도구 | 초안 |
| 58 | P5 | [릴리스 파일의 라이선스와 SBOM](2026-12-30-release-licenses-and-sbom.md) | 도구. 압축 파일에 `LICENSE`와 외부 라이선스 고지가 없음 | 초안 |
| 59 | P5 | [Python·Rust·C 이전 가이드](2026-12-30-migration-guides.md) | 문서. 19a를 먼저 진행 | 초안 |
| - | 보류 | [List Pool Closure 공통 값 저장](2026-12-26-shared-value-storage.md) | 성능 최적화. 선행 조건: RFC-0025 승인 | 초안 |
| - | 보류 | [WebSocket API 위치와 구현](2026-12-26-websocket-api.md) | 표준 라이브러리. 선행 조건: 표준 라이브러리와 별도 패키지 중 위치 결정 | 초안 |
| - | 보류 | [where 절](2026-12-26-where-clauses.md) | 언어. 선행 조건: 필요성 확인 | 초안 |
| - | 보류 | [원격 패키지 레지스트리](2026-12-26-remote-package-registry.md) | 도구. 선행 조건: 서비스 운영 결정 | 초안 |
| - | 보류 | [CUDA DLPack 왕복 검증](2026-12-26-cuda-dlpack-roundtrip.md) | 검증. 선행 조건: CUDA 러너 | 초안 |
| - | 보류 | [Linux 및 ARM64 CPU 성능 검증](2026-12-26-cpu-performance-linux-arm64.md) | 검증. 선행 조건: Linux·ARM64 장비 | 초안 |
| - | 보류 | [현재 명세 LLM 자가 치유율](2026-12-26-llm-self-healing-remeasurement.md) | 검증. 선행 조건: LLM 호출 비용과 모델 결정 | 초안 |
| - | 보류 | [Homebrew 배포](2026-12-26-homebrew-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [Cargo 배포](2026-12-26-cargo-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [WinGet 배포](2026-12-26-winget-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [Docker 이미지](2026-12-30-docker-image.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [에디터 확장 마켓플레이스 배포](2026-12-30-editor-extension-marketplace.md) | 도구. 선행 조건: 게시자 계정과 공개 승인 | 초안 |
| - | 보류 | [릴리스 파일의 코드 서명](2026-12-30-release-code-signing.md) | 도구. 선행 조건: 인증서와 키 보관 방법 결정 | 초안 |
| - | 보류 | [공식 웹사이트](2026-12-30-official-website.md) | 문서. 선행 조건: 공개와 운영 결정 | 초안 |

| 등급 | 기준 |
| --- | --- |
| P0 | 잘못된 메모리 접근 |
| P1 | 올바른 프로그램의 거부와 계약 불일치 |
| P2 | 검증의 신뢰성 |
| P3 | 백엔드 지원 차이 |
| P4 | 성능 |
| P5 | 새 라이브러리·언어·도구 기능 |
| 보류 | 선행 결정이나 외부 환경 필요 |

hotfix 계획은 [개발 로드맵](../roadmap/README.md)의 버전별 계획을 대체하지 않는다. 공개 의미론이나 내부 설계가 바뀌면 일반 문서 정책에 따라 명세·설계 문서도 함께 갱신한다.

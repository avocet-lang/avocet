# RFC-0006: 셀프 호스팅 컴파일러

- **상태**: Withdrawn (2026-12-30) · 별도 프로젝트 [Avo](https://github.com/avocet-lang/avo)로 시작해 이 저장소의 제안에서 철회했다. 아래 본문은 철회 당시의 기록이며 이 저장소의 계획이 아니다. 셀프 호스팅과 무관한 작업은 [따로 옮겼다](#철회에-따른-작업-이관).
- **관련 크레이트**: 컴파일러 전체
- **로드맵**: [별도 프로젝트](../roadmap/roadmap-1.md#별도-프로젝트)

이 문서는 기존 마일스톤의 Release 9에 배정했던 셀프 호스팅 컴파일러 개발을 별도 프로젝트로 분리해 기록한다. 기존 Week 85–96 일정은 확정된 실행 계획이 아니라 출발점이며, 프로젝트 착수 때 범위·단계·검증 기준·일정을 다시 검토한다.

제품 버전 `0.1.0`과 VS Code 확장 버전은 숫자와 점으로만 구성한다. 주차별 완료 기록은 `0.1.0`까지 [`docs/archive/legacy-milestones/weekly-changelog-week01-98.md`](../archive/legacy-milestones/weekly-changelog-week01-98.md)의 `0.0.<주차>` 식별자를 사용했고, 이후 주차는 배포 버전(`0.1.1`)으로 기록한다.

## 제안된 범위: 셀프 호스팅 및 정식 공개 (Week 85 ~ Week 96 / 12주 · 3개월)

- **목표**: Phase 4 완료 — Avocet으로 작성한 Avocet 컴파일러 **셀프 호스팅(Bootstrap Stage 1 → Stage 2 비트 동일성 검증)** 달성, RC 피드백 반영 및 `v0.1.0` 공식 오픈소스 런칭. 원래 Week 61~72 과제를 18주 뒤로 옮겼다.
- **릴리스 게이트**:
  - 셀프 호스팅 부트스트랩: `Stage 1 (Rust 빌드 avocetc)` → `Stage 2 (Avocet 빌드 avocetc)` → `Stage 3` **Stage 2 == Stage 3 바이너리 결정적 일치**
  - RC 접수 치명·주요 이슈 0건
  - CPU 벤치마크 C(`-O3`) 대비 90~100% 목표 달성 또는 미달 사유 공개(REL-2)
  - 공식 웹사이트·튜토리얼·`llms.txt`·VS Code/Cursor 확장·오픈소스 라이선스(Apache-2.0) 공개 완료

| 주차 | 핵심 주제 | 주요 구현 과제 | 대상 크레이트/경로 | 주간 완료 기준 (Exit Criteria) |
| :---------- | :------------------------------------------------------------------ | :------------------------------------------------------------------------------------------------------------------------------------ | :------------------------------------ | :------------------------------------------------------------------ |
| **Week 85** | 셀프 호스팅 부트스트랩 설계 & 진단/렉서 포팅 (기존 Week 61) | • `avocet-diag`, `avocet-lexer`를 Avocet(`.avo`)으로 포팅 및 기존 UI 스냅샷 대조 | `compiler/` (Avocet 셀프 호스팅) | Avocet 작성 렉서·AI-JSON 포매터가 Rust 버전과 출력 100% 일치 |
| **Week 86** | 셀프 호스팅 파서 & AST 포팅 (기존 Week 62) | • 에러 복구 Pratt 파서 및 전체 EBNF AST를 `.avo`로 구현 | `compiler/` | 전체 UI 테스트 파일(250+건) AST 덤프 100% 일치 |
| **Week 87** | 셀프 호스팅 HIR & 타입 체커 포팅 (기존 Week 63) | • 심볼 테이블, 타입 추론, 제네릭, `match` 완전성 검사 `.avo` 포팅 | `compiler/` | 타입 검사 및 `E4xxx` 진단 스냅샷 100% 일치 |
| **Week 88** | 셀프 호스팅 MIR & Perceus 패스 포팅 (기존 Week 64) | • MVS 배타적 접근(`E2041`), copy-on-write(`make_unique`), 정확 수명 분석, 빌림 추론, FBIP 재사용 분석 `.avo` 포팅 | `compiler/` | MIR 덤프 및 Perceus 재사용 최적화 비율 Rust 버전과 동등 |
| **Week 89** | 셀프 호스팅 코드 생성 & CLI/MCP 연결 (기존 Week 65) | • C FFI를 통한 Cranelift/MLIR/LLVM 바인딩 연결 및 `avocet` CLI·MCP 서버 포팅 | `compiler/`, `avocet-ffi` | Stage 1(Rust 빌드)으로 Stage 2(Avocet 작성) 컴파일러 최초 빌드 성공 |
| **Week 90** | 3단계 부트스트랩 결정성 검증 (기존 Week 66) | • Stage 2로 Stage 3를 컴파일해 바이너리 해시 일치(Reproducible Build) 검증<br>• 셀프 호스팅 컴파일러 빌드 속도·메모리 사용량 튜닝 | `compiler/`, CI | `sha256(Stage2) == sha256(Stage3)` CI 자동 검증 통과 |
| **Week 91** | `v0.1.0-rc.1` 커뮤니티 피드백, 버그 수정 & 성능 튜닝 (기존 Week 67) | • 외부 테스터 리포트 이슈 분류·수정 및 에러 메시지·자동 패치 정밀도 보완<br>• Week 58 재측정에서 미달한 CPU 벤치마크 튜닝(REL-2 달성) | 전체 워크스페이스, `tests/benchmarks` | RC Blocker/Critical 이슈 100% 해결, 튜닝 결과 재측정 |
| **Week 92** | 공식 문서·튜토리얼·AI 컨텍스트 확정 (기존 Week 68) | • Avocet 공식 가이드북, 마이그레이션 가이드(Python/Rust/C→Avocet), `avocet-spec.md` v1.0 및 `llms.txt` 최종 확정 | `docs/` | 문서 내 모든 `.avo` 코드 블록 `avocet test` 자동 검증 통과 |
| **Week 93** | 배포 인프라·패키지 채널 리허설 (기존 Week 69) | • GitHub Releases, Homebrew, WinGet, Cargo, Docker 이미지, VS Code/Cursor 마켓플레이스 배포 리허설 | CI / 배포 파이프라인 | 3대 OS(Linux/macOS/Windows) 클린 환경 원커맨드 설치·실행 검증 |
| **Week 94** | 최종 성능·AI 벤치마크 리포트 확정 (기존 Week 70) | • C(`-O3`)/Rust/Python 대비 CPU·WASM·GPU 최종 벤치마크 측정<br>• AI 에이전트 자가 치유율 공식 벤치마크 리포트 공개 준비<br>• CUDA 장치에서 PyTorch DLPack 왕복 검증(GPU-5 잔여) | `tests/benchmarks`, `tests/tensor`, `docs/` | 핵심 KPI 목표 달성 여부 확인(REL-2 포함) 및 재현 스크립트 공개, CUDA 왕복 시 장치와 포인터 동일성 확인 |
| **Week 95** | 최종 릴리스 동결(Hard Freeze) & 보안 서명 (기존 Week 71) | • 코드 동결, 공급망 보안(SBOM, SHA256 체크섬, 바이너리 서명), 라이선스(Apache-2.0) 최종 감사 | 전체 워크스페이스 | 서명된 최종 릴리스 후보 아티팩트 검증 완료 |
| **Week 96** | **`v0.1.0` 공식 오픈소스 런칭** (기존 Week 72) | • `v0.1.0` 태그 발행 및 전 채널 배포<br>• 공식 발표, 합성 데이터셋·벤치마크·로드맵(`v0.2.0` 기획) 공개 | 전체 프로젝트 | **`Avocet v0.1.0` 공식 오픈소스 공개 완료** |

---

## 관련 잔여 항목

- REL-2 최종 CPU 벤치마크 재측정은 이전 계획에서 Week 85–88에 배정했다. C(`-O3`)/Rust 대비 결과, 재현 스크립트와 미달 사유를 공개한다.
- GPU-5 잔여 검증은 CUDA 러너에서 PyTorch DLPack 왕복을 수행하고 장치 번호와 원본 포인터를 확인하는 내용으로 Week 88에 배정했다.

## 프로젝트 분리 시 재검토할 결정

- `v0.1.0` 공개가 셀프 호스팅의 완료를 반드시 요구하는지, 또는 독립된 안정성·지원 기준을 둘지 정한다.
- Rust 구현을 유지하는 Stage 1의 지원 기간과 Stage 2/3 부트스트랩의 재현성 범위를 정한다.
- 백엔드 라이브러리 경계, 컴파일러 저장소 구조, CI 실행 자원과 크로스 플랫폼 지원 범위를 정한다.
- 단계별 성공 기준을 측정 가능하게 정의하고, 미달 시 진행·중단 판단 규칙을 둔다.

## 철회에 따른 작업 이관

2026-12-30에 정리했다. 진행 상태는 각 링크에서 관리한다.

| 이 RFC의 작업 | 옮긴 곳 |
| --- | --- |
| 컴파일러 포팅과 부트스트랩(Week 85–90) | [Avo](https://github.com/avocet-lang/avo) |
| REL-2 결과와 미달 사유 공개, CPU·WASM·GPU 최종 벤치마크 | [비교 벤치마크 보고서](../hotfix/2026-12-30-benchmark-comparison-report.md) |
| `parser_scan` 목표 미달 | [`parser_scan` 성능](../hotfix/2026-12-30-parser-scan-performance.md) |
| `tree_update` 목표 미달 | [레코드 재사용 갱신 성능](../hotfix/2026-12-27-fbip-tree-update-performance.md) |
| `sort_bench` 목표 미달, `numeric_loop` 재현성 | 등록하지 않음. [로컬 테스트 보고서](../reports/local-tests/latest.md)에서 둘 다 90% 이상 |
| GPU-5 CUDA DLPack 왕복 | [CUDA DLPack 왕복 검증](../hotfix/2026-12-26-cuda-dlpack-roundtrip.md) |
| AI 자가 치유율 벤치마크 | [현재 명세 LLM 자가 치유율](../hotfix/2026-12-26-llm-self-healing-remeasurement.md) |
| 문서의 코드 블록 자동 검증 | 명세는 [완료](../hotfix/completed/2026-12-26-spec-code-block-check.md), 가이드는 [가이드 코드 블록 검사](../hotfix/2026-12-30-guide-code-block-check.md) |
| 마이그레이션 가이드 | [Python·Rust·C 이전 가이드](../hotfix/2026-12-30-migration-guides.md) |
| Homebrew, WinGet, Cargo 배포 | [Homebrew](../hotfix/2026-12-26-homebrew-distribution.md), [WinGet](../hotfix/2026-12-26-winget-distribution.md), [Cargo](../hotfix/2026-12-26-cargo-distribution.md) |
| Docker 이미지, 에디터 마켓플레이스 | [Docker 이미지](../hotfix/2026-12-30-docker-image.md), [에디터 확장 배포](../hotfix/2026-12-30-editor-extension-marketplace.md) |
| SBOM과 라이선스 감사 | [릴리스 파일의 라이선스와 SBOM](../hotfix/2026-12-30-release-licenses-and-sbom.md) |
| 바이너리 서명 | [릴리스 파일의 코드 서명](../hotfix/2026-12-30-release-code-signing.md) |
| 공식 웹사이트 | [공식 웹사이트](../hotfix/2026-12-30-official-website.md) |
| 명세 v1.0 확정 | [1.0 로드맵](../roadmap/roadmap-1.md#minor-버전별-목표) |
| GitHub Releases, SHA-256 체크섬, 튜토리얼, `llms.txt` 생성, `v0.1.0` 공개 | 완료. 등록하지 않음 |

# Avocet (`.avo`) — 차세대 AI-Native 범용 컴파일 언어

Avocet은 **C의 실행 속도**, **Python의 간결한 문법**, **Rust의 메모리 안전성**을 결합하고, **바이브 코딩(Vibe Coding)** 환경에서 AI 에이전트가 최소한의 오류로 코드를 생성·검증할 수 있도록 설계된 차세대 이기종(CPU·WASM·GPU) 범용 컴파일 언어입니다.

- **공식 언어명 / CLI**: `Avocet` / `avocet`
- **소스 파일 확장자**: `.avo`

## 핵심 특징

- **명시적 라이프타임(`'a`)·GC 없는 메모리 안전성**: 가변 값 의미론(Mutable Value Semantics, MVS)과 Perceus 정밀 참조 카운팅·제자리 재사용(FBIP)을 결합해 순환 참조와 데이터 레이스를 컴파일 타임에 차단하고 C급 속도를 달성합니다.
- **단일 코드베이스 이기종 컴파일**: CPU·WebAssembly·GPU를 공통 프런트엔드로 다룹니다. 아래 현재 지원 범위와 [타깃 지원표](docs/reference/target-support.md)에서 타깃별 진척을 확인할 수 있습니다.
- **AI-Native 자가 치유 아키텍처**: 단일 정규 문법, 내장 계약, 인라인 `test` 블록, 기계 적용 가능 패치가 포함된 AI-JSON 진단과 내장 MCP 서버를 제공합니다.
- **제로 코스트 C / Python FFI**: 별도 래퍼 없이 C 헤더(`use c`)와 Python 모듈(`use py`)을 직접 호출하며, 64비트 객체 헤더의 `pinned` 비트와 PEP 3118 Buffer Protocol·DLPack으로 메모리 안전성과 제로 카피를 양립합니다.

## 현재 지원 범위

- Debug는 Cranelift AOT를 사용합니다. Release는 LLVM이 지원하는 함수를 `clang -O3` 또는 `llc -O3`로, 나머지 함수를 Cranelift로 컴파일해 런타임과 함께 하나의 실행 파일로 링크하고, Cranelift에 남긴 함수를 경고로 알립니다. 작업 공간은 모듈마다 LLVM 오브젝트를 만들어 함께 링크합니다. LLVM 도구가 없거나 지원하는 함수가 없으면 경고와 함께 Cranelift를 사용합니다. `--emit-llvm-ir`로 IR을 저장할 수 있습니다. Windows에서는 `winget install LLVM.LLVM`으로 설치하면 PATH에 없어도 기본 설치 경로의 `clang`을 찾습니다. 다른 위치의 도구는 `AVOCET_LLVM_CLANG`으로 지정합니다.
- `avocet build --target=wasm32-wasip2`는 코어 `.wasm`, WASI Preview 2 `.component.wasm`, `.wit`를 생성합니다. 컴포넌트에서 스칼라·문자열·리스트·레코드·열거형을 WIT로 교환할 수 있고, `print`·`println`, `std.fs`·`std.path`·`std.time`을 사용할 수 있습니다. 파일 접근은 호스트가 열어 준 디렉터리로 제한됩니다. [WASM 백엔드](crates/avocet-codegen-mlir/README.md#webassembly와-wasi) · [WASM 설계](docs/design/codegen/wasm.md)
- `v0.1.0-beta.4`부터 일반 코드 경로의 Perceus 메모리 회수, `task.scope` 구조적 동시성, 맵과 클로저 값이 네이티브 코드에서 실행됩니다. 아직 실행되지 않는 네이티브 구문은 `check`가 `E4017`로 보고합니다. [현재 명세](docs/spec/avocet-spec.ko.md) · [beta.4 릴리스 검증 보고서](docs/reports/release-validation/v0.1.0-beta.4-release-validation.md#5-known-limitations) · [백로그](docs/roadmap/backlog.md)

## 시작하기

`avocet pkg init`으로 첫 패키지를 만들고 `avocet test`로 인라인 테스트를 실행할 수 있습니다. `avocet spec`으로 내장 명세를 오프라인에서 읽을 수 있습니다. [설치 후 첫 테스트와 MCP 연결](docs/guides/tutorials/10-diagnostics-and-builds.md)

## 로컬 테스트

`main`에 푸시하기 전에 저장소 루트에서 실행합니다. 모든 테스트와 속도 측정을 실행하고 결과를 [`docs/reports/local-tests/`](docs/reports/local-tests/README.md)에 만듭니다. CI는 플랫폼에 의존하는 테스트와 배포에 핵심적인 테스트만 실행하고 나머지는 이 보고서로 확인하므로, 보고서를 소스와 함께 커밋합니다.

```sh
python tools/run-local-tests.py            # 전체 테스트와 속도 측정, 보고서 생성
python tools/run-local-tests.py --rerun    # 보고서의 실패한 테스트만 다시 실행하고 보고서 갱신
python tools/run-local-tests.py --speed    # 속도 측정만 실행하고 결과 출력
python tools/run-local-tests.py --verify   # 보고서가 현재 소스에 유효한지 확인
python tools/check-docs.py                 # 문서의 링크, 메타데이터, 목록 검사
```

필요한 도구와 보고서의 유효 조건은 [테스트 전략](docs/quality/testing-strategy.md#로컬-테스트)에 있습니다.

## 프로젝트 디렉터리 구조

```text
avocet/
├── README.md                              # 프로젝트 개요 및 문서 인덱스
├── docs/                                  # 문서 (안내: docs/README.md)
│   ├── spec/                              # 언어, 문법, 매니페스트의 공개 계약
│   ├── architecture/                      # 구성 요소의 책임과 관계
│   ├── design/                            # 기능별 내부 설계
│   ├── rfcs/, adr/                        # 변경 제안, 결정과 이유
│   ├── roadmap/                           # 로드맵, 마일스톤, 백로그, 기술 부채
│   ├── guides/, reference/                # 설치·튜토리얼·기여, CLI·진단·타깃
│   ├── quality/, reports/                 # 품질 기준, 검증과 측정 결과
│   ├── templates/                         # 새 문서의 형식
│   └── archive/                           # 과거 계획과 주간 기록
├── examples/                              # 테스트가 실행하는 예제와 패키지
├── crates/
│   ├── avocet-cli/                        # 단일 바이너리 CLI (build, run, check, test, spec, fmt, pkg, mcp, lsp)
│   ├── avocet-diag/                       # Span, AI-JSON 직렬화, 결정적 AST 패치 생성기
│   ├── avocet-lexer/                      # 토크나이저 및 소스 오프셋 매핑
│   ├── avocet-parser/                     # 오류 복구 지원 Pratt 파서 및 AST
│   ├── avocet-hir/                        # 이름 해석, 정적 타입 추론, 트레잇/계약 정규화
│   ├── avocet-mir/                        # MVS 배타적 접근(E2041) 검사, Perceus RC/재사용 분석
│   ├── avocet-codegen-cranelift/          # JIT와 Debug 백엔드
│   ├── avocet-codegen-mlir/               # Phase 3+ MLIR(avocet dialect) + LLVM/SPIR-V/NVPTX
│   ├── avocet-ffi/                        # C 헤더(libclang) 및 Python C-API/Buffer/DLPack 바인더
│   ├── avocet-mcp/                        # 내장 MCP 서버(stdio/HTTP) 및 가상 버퍼 검증기
│   └── avocet-lsp/                        # IDE 연동용 Language Server (salsa 쿼리 공유)
├── runtime/
│   ├── avocet-rt/                         # 64비트 Perceus 힙 할당기, Deferred Drop, Pinning
│   └── avocet-hal/                        # dlopen 기반 CUDA/Metal/Vulkan/CPU SIMD 디스패처
├── stdlib/                                # Avocet 표준 라이브러리 (std.fs, std.par, std.arena 등)
├── tests/
│   ├── ui/                                # 컴파일 성공 및 AI-JSON 에러 스냅샷 테스트
│   └── benchmarks/                        # 성능 KPI 및 AI 자가 치유율 벤치마크
└── tools/
    ├── transpile/                         # Python/Rust → Avocet 변환 및 MCP 검증 데이터셋 생성
    └── proto-py/                          # Phase 0 검증용 Python 프로토타입(avocet_proto.py)
```

## 문서

전체 목록과 목적별 읽는 순서는 [문서 안내](docs/README.md)에 있습니다.

| 목적 | 문서 |
| --- | --- |
| 설치하고 배우기 | [설치](docs/guides/installation.md), [튜토리얼](docs/guides/tutorials/README.md), [예제](examples/README.md) |
| 언어 규칙 확인 | [압축 명세 EN](docs/spec/avocet-spec.md)·[KR (v0.4.20)](docs/spec/avocet-spec.ko.md), [문법](docs/spec/grammar-ebnf.md), [매니페스트](docs/spec/package-manifest.ko.md) |
| 명령과 진단 찾기 | [CLI](docs/reference/cli.md), [진단 코드](docs/reference/diagnostics.md), [타깃 지원표](docs/reference/target-support.md) |
| 내부 구조 이해 | [비전](docs/vision.md), [아키텍처](docs/architecture/README.md), [설계](docs/design/README.md), [결정 기록](docs/adr/README.md), [RFC](docs/rfcs/README.md) |
| 개발 참여 | [개발 환경](docs/guides/contributing/development-setup.md), [테스트 전략](docs/quality/testing-strategy.md), [문서 관리 정책](docs/documentation-policy.md), [AGENTS.md](AGENTS.md) |
| 진행 상황 | [로드맵](docs/roadmap/roadmap-1.md), [마일스톤](docs/roadmap/milestone-0.1.md), [CHANGELOG](CHANGELOG.md) |
| 검증 결과 | [보고서 목록](docs/reports/README.md), [0.1.1 게이트](docs/reports/release-validation/v0.1.1-release-gate.md), [beta.3](docs/reports/release-validation/v0.1.0-beta.3-release-validation.md), [beta.4](docs/reports/release-validation/v0.1.0-beta.4-release-validation.md) |
| 변환 도구 | [Python / Rust 변환기](tools/transpile/README.md) |

## 라이선스

Avocet은 [Apache License 2.0](LICENSE)에 따라 배포됩니다.

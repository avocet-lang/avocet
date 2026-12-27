# 주차별 변경 이력

> **보관 문서.** 작성 당시의 기록이며 더 이상 고치지 않는다. 현행 문서: [CHANGELOG](../../../CHANGELOG.md)

이 문서는 완료된 마일스톤의 변경 내용을 주차별로 기록한다. Week 84(`0.1.0` 배포)까지의 주차 버전은 SemVer의 `MAJOR.MINOR.PATCH` 표기인 `0.0.<주차>`를 사용한다. 이 버전은 주차 기록 식별자이며, 배포 태그를 뜻하지 않는다. SemVer 숫자 식별자의 선행 0은 허용되지 않으므로 Week 1–9는 `0.0.1`–`0.0.9`로 적는다. `0.1.0` 이후 주차는 `0.0.<주차>` 식별자를 쓰지 않고, 해당 주차가 속한 배포 버전으로 적는다. Week 85–98은 모두 `0.1.1`이다.

실제 배포 이력과 릴리스별 상세 변경은 저장소 루트의 [CHANGELOG](../../../CHANGELOG.md)와 [릴리스 검증 보고서](../../reports/)를 참고한다. 현재 개발 버전은 `0.1.1`이다.

## 완료된 주차

### [0.0.1] — Week 1: 기반 구축 & 핵심 프론트엔드

- **주요 구현:**
  - Cargo Workspace·CI(`cargo-nextest`, `insta`, `sccache`) 셋업
  - `avocet-diag`: AI-JSON v1.0 스키마, `Span`, `E1xxx` 정의
  - `avocet-lexer`/`parser`: `fn`, `let`/`mut`, `if`, `return`, `requires`/`ensures`, `test`, `assert` 구현
- **대상:** `Cargo.toml`, `avocet-diag`, `avocet-lexer`, `avocet-parser`
- **완료 기준·검증:** `bank_ok.avo` 등 20개 UI 테스트 파일 파싱 통과, 문법 오류 시 패닉 없이 `E1xxx` AI-JSON 출력

### [0.0.2] — Week 2: 정적 분석 & MVS 배타적 접근

- **주요 구현:**
  - `avocet-hir`: 심볼 테이블, 함수 경계 타입 검사, 지역 변수 타입 추론
  - `avocet-mir`: 배타적 가변 접근(`E2041`)·불변 변수 수정(`E2042`) 검사
  - `avocet-diag`: `E2041`/`E2042` AST 자동 수정 패치(`edits`) 생성
- **대상:** `avocet-hir`, `avocet-mir`, `avocet-diag`, `tests/ui`
- **완료 기준·검증:** `transfer(acc, acc, 300)`에서 `primary`+`conflict` 스팬 및 `.clone()` 패치 정확 출력, 스냅샷 100% 통과

### [0.0.3] — Week 3: Cranelift JIT 실행 & 계약 검증

- **주요 구현:**
  - `avocet-codegen-cranelift`: 정수·불리언·조건문·함수 호출·`mut` 포인터 전달 JIT
  - `requires`/`old(...)`/`ensures` 런타임 단언 코드 생성
  - `avocet-cli`: `avocet check`, `avocet test` 명령 연결
- **대상:** `avocet-codegen-cranelift`, `avocet-cli`
- **완료 기준·검증:** `avocet test bank_ok.avo` 50ms 이내 JIT 통과, 계약 위반 시 `E3012`/`E3013` AI-JSON 출력

### [0.0.4] — Week 4: 내장 MCP 서버 & AI 루프 실증

- **주요 구현:**
  - `salsa` 기반 메모리 내 가상 버퍼 검증 파이프라인 연결
  - `avocet-mcp`: stdio 전송, `avocet_check`, `avocet_apply_patch`, `avocet_run_tests`, `avocet://spec/compact` (`include_str!`) 구현
  - Cursor / Claude Code 연동 실전 바이브 코딩 검증
- **대상:** `avocet-mcp`, `avocet-cli`
- **완료 기준·검증:** MCP 자가 치유 루프 2회 이내 완주, 가상 버퍼 검사 10ms 미만 달성

### [0.0.5] — Week 5: Phase 0 프로토타입 회귀 대조 & 확장

- **주요 구현:**
  - `tools/proto-py/avocet_proto.py` 배치 및 Rust 컴파일러 출력과 자동 회귀 비교 스크립트 작성
  - `const` 컴파일 타임 상수, 부동소수(`f32`/`f64`), 명시적 형변환(`f64(x)`), 문자열 리터럴/보간 지원 추가
- **대상:** `tools/proto-py`, `avocet-lexer`, `avocet-parser`, `avocet-hir`
- **완료 기준·검증:** Python 프로토타입 3대 데모 및 신규 상수·형변환 UI 테스트 40건 통과

### [0.0.6] — Week 6: `v0.1.0-alpha.1` 안정화 및 배포

- **주요 구현:**
  - 금지 패턴(`;`, `::`, `&&`, `\|\|`,`!`,`null`) 전용`E1xxx` 진단 및 패치 보강
  - 크로스 플랫폼 CI 바이너리 패키징 및 `v0.1.0-alpha.1` 태그 발행
- **대상:** 전체 워크스페이스, `docs/spec`
- **완료 기준·검증:** CI 그린, `v0.1.0-alpha.1` 바이너리·`avocet-spec.md`·릴리스 노트 배포 완료

### [0.0.7] — Week 7: 구조체·불변식·열거형 프론트엔드

- **주요 구현:**
  - `struct` 필드 기본값 및 `invariant` 절 파싱·AST/HIR 모델링
  - `enum`(튜플형/구조체형 베리언트), `StructLit`, 필드 접근(`.`) 구현
- **대상:** `avocet-parser`, `avocet-hir`
- **완료 기준·검증:** `Temperature`/`ConfigError` 스펙 예제 파싱 및 HIR 검증 통과

### [0.0.8] — Week 8: 트레이트·구현·제네릭 & 모듈 경로

- **주요 구현:**
  - `trait`, `impl [Path for] Type`, 제네릭 파라미터(`<T>`)·인자 파싱
  - `use Path [as IDENT]` 모듈 임포트 및 `.` 경로 해석 체계 구축
- **대상:** `avocet-parser`, `avocet-hir`
- **완료 기준·검증:** 멀티 파일 모듈 임포트 및 `Printable for Temperature` 해석 통과

### [0.0.9] — Week 9: 컬렉션·Optional/Result·연산자

- **주요 구현:**
  - `[T]` 리스트, `{K: V}` 맵, `(A, B)` 튜플, `T?` 축약 문법, 람다(`\|x\| ...`) 구현
  - `?` 전파, `??` 기본값, `match` 표현식·패턴 가드(`if`) 파싱
- **대상:** `avocet-lexer`, `avocet-parser`, `avocet-hir`
- **완료 기준·검증:** `load_config` 에러 전파 및 컬렉션 리터럴 예제 파싱·HIR 변환 통과

### [0.0.10] — Week 10: 제어 흐름·`defer`·비동기 구문

- **주요 구현:**
  - `while`, `for ... in ...`, `defer` 구문 및 `async fn`/`await` 구문 파싱
  - 구문 오류 다중 복구(Error Recovery) 고도화 및 동기화 토큰 테이블 완성
- **대상:** `avocet-parser`, `avocet-diag`
- **완료 기준·검증:** 깨진 `.avo` 파일 30종에서 패닉 0건, 다중 `E1xxx` 진단 스냅샷 통과

### [0.0.11] — Week 11: 정규 포매터(`avocet fmt`) & 퍼징

- **주요 구현:**
  - AST 기반 멱등 포매터(`avocet fmt`) 구현
  - `proptest` 기반 렉서·파서 랜덤 입력 퍼징 테스트 CI 통합
- **대상:** `avocet-cli`, `avocet-parser`, `tests/ui`
- **완료 기준·검증:** `fmt(fmt(src)) == fmt(src)` 100% 만족, 퍼징 10만 케이스 크래시 0건

### [0.0.12] — Week 12: `v0.1.0-alpha.2` RFC 동결 및 배포

- **주요 구현:**
  - RFC-0001~0005 및 EBNF 문법 1차 동결(Phase 1 종료 리뷰)
  - `avocet-spec.md` 동기화 및 `v0.1.0-alpha.2` 릴리스 배포
- **대상:** `docs/rfcs`, `docs/spec`, 전체
- **완료 기준·검증:** UI 테스트 100+건 통과, `v0.1.0-alpha.2` 태그 및 릴리스 아티팩트 배포

### [0.0.13] — Week 13: 정적 타입 체커 코어

- **주요 구현:**
  - 제약 기반 타입 추론(양방향 타입 검사), 암묵적 숫자 형변환 금지(`E4xxx`)
  - `Option<T>`/`Result<T, E>`와 `?`/`??` 타입 규칙 검증
- **대상:** `avocet-hir`, `avocet-diag`
- **완료 기준·검증:** 타입 불일치 시 정확한 기대/실제 타입과 변환 패치 AI-JSON 출력

### [0.0.14] — Week 14: 제네릭·트레잇 해석 & `match` 완전성

- **주요 구현:**
  - 제네릭 타입 인자 추론 및 트레잇 바운드 검사
  - `enum`/패턴 `match` 완전성 검사(Exhaustiveness & Reachability)
- **대상:** `avocet-hir`, `avocet-diag`
- **완료 기준·검증:** 누락된 `enum` 분기 자동 생성 패치(`safe_auto_apply`) 스냅샷 통과

### [0.0.15] — Week 15: HIR → MIR 하강 & `defer`/계약 통합

- **주요 구현:**
  - 제어 흐름 그래프(CFG) 기반 MIR 빌더 구축
  - `defer` LIFO 해제 경로(정상 반환 및 `?` 조기 반환 포함) 및 `invariant` 삽입
- **대상:** `avocet-mir`
- **완료 기준·검증:** 모든 분기에서 `defer` 및 `invariant` 검증 MIR 그래프 덤프 스냅샷 통과

### [0.0.16] — Week 16: MVS 2급 참조 규칙 & Aliasing 고도화

- **주요 구현:**
  - 구조체 필드·반환값에 참조 저장/탈출 원천 차단 검사
  - 필드 단위·배열 인덱스 경로 기반 정밀 배타적 가변 접근(`E2041`) 확장
- **대상:** `avocet-mir`, `avocet-diag`
- **완료 기준·검증:** 복합 구조체 Aliasing 테스트 25건 100% 정확 탐지

### [0.0.17] — Week 17: `avocet-rt` 64비트 객체 헤더 & 힙 할당기

- **주요 구현:**
  - 8바이트 단일 헤더(`ref_count` 60b, `kind` 2b, `flags` 2b) 레이아웃 구현
  - 스레드 로컬 비원자적 RC(`kind=00`) 및 정적 상수(`kind=10`) 경로 구현
- **대상:** `runtime/avocet-rt`
- **완료 기준·검증:** 단위 테스트에서 비원자적 `dup`/`drop` 및 헤더 비트 조작 100% 통과

### [0.0.18] — Week 18: Perceus 정확 수명 분석 & 빌림 추론

- **주요 구현:**
  - 마지막 사용 직후 `drop` 삽입(Exact Liveness) MIR 패스 구현
  - 읽기 전용 매개변수 기본 빌림(Borrowing Inference) 및 탈출 지점 `dup` 삽입
- **대상:** `avocet-mir`
- **완료 기준·검증:** 읽기 전용 함수 호출 시 생성되는 RC 명령 수 0건 확인

### [0.0.19] — Week 19: Perceus 재사용 분석(FBIP) & RC 상쇄

- **주요 구현:**
  - `drop_reuse(old)` + `alloc_at(token, T)` 매칭 및 제자리 덮어쓰기(Fast Path) / CoW(Slow Path) 생성
  - 연속 `dup`/`drop` 소거(RC Elision) 패스 구현
- **대상:** `avocet-mir`
- **완료 기준·검증:** `increment_head(Node)` 예제에서 `rc==1` 시 `malloc`/`free` 0회 검증

### [0.0.20] — Week 20: 탈출 분석(스택 승격) & 지연 해제

- **주요 구현:**
  - 비탈출 로컬 구조체·소형 배열 스택 승격(Escape Analysis) 패스
  - `avocet-rt` 스레드 로컬 프리리스트 기반 지연 해제(Deferred Drop) 구현
- **대상:** `avocet-mir`, `runtime/avocet-rt`
- **완료 기준·검증:** 깊이 100만 연결 리스트 해제 시 스택 오버플로 0건, 스택 승격 시 RC 0건

### [0.0.21] — Week 21: Cranelift 백엔드 Perceus·컬렉션 연동

- **주요 구현:**
  - Cranelift 코드 생성기에 구조체·열거형·슬라이스·문자열·`avocet-rt` 호출 연결
  - 제네릭 단형화 파이프라인 연동
- **대상:** `avocet-codegen-cranelift`, `runtime/avocet-rt`
- **완료 기준·검증:** 복합 예제(`Temperature`, `Node` FBIP, `load_config`) 네이티브 실행 통과

### [0.0.22] — Week 22: `v0.1.0-alpha.3` 메모리 안정화 및 배포

- **주요 구현:**
  - ASAN/LSAN 기반 메모리 누수·UAF 전수 감사
  - Perceus 성능 프로파일링 리포트 작성 및 `v0.1.0-alpha.3` 배포
- **대상:** `avocet-mir`, `avocet-rt`, `tests`
- **완료 기준·검증:** 메모리 누수 0건, UI 테스트 200+건 통과, `v0.1.0-alpha.3` 태그 발행

### [0.0.23] — Week 23: Cranelift AOT 오브젝트 & 링커 통합

- **주요 구현:**
  - `cranelift-object` 기반 `.o` 오브젝트 생성 및 `avocet-rt` 정적 링크
  - `avocet build` / `avocet run` 독립 네이티브 바이너리 출력
- **대상:** `avocet-codegen-cranelift`, `avocet-cli`
- **완료 기준·검증:** Linux/macOS/Windows에서 독립 실행 파일 생성 및 실행 통과

### [0.0.24] — Week 24: 증분 컴파일 캐시(`salsa`) 최적화

- **주요 구현:**
  - 파일/모듈 단위 `salsa` 쿼리 세분화 및 변경 함수 단위 재컴파일
  - 1만 줄 합성 프로젝트 증분 빌드 벤치마크 구축
- **대상:** `avocet-hir`, `avocet-mir`, `tests/benchmarks`
- **완료 기준·검증:** 1만 줄 기준 단일 함수 수정 증분 빌드 100ms 미만 달성

### [0.0.25] — Week 25: `async`/`await` 상태 머신 & `task.scope`

- **주요 구현:**
  - `async fn` 코루틴 상태 머신 하강 및 `task.scope` 구조적 동시성 스케줄러 구현
  - 스코프 탈출 고아 태스크 컴파일 타임 차단 및 취소 전파
- **대상:** `avocet-mir`, `runtime/avocet-rt`
- **완료 기준·검증:** `fetch_pair`·`timeout` 병렬 테스트 및 취소 시 `defer` 정리 통과

### [0.0.26] — Week 26: 멀티스레드 원자적 RC 자동 승격

- **주요 구현:**
  - `s.spawn` 경계 통과 객체 트리의 헤더 `kind` 비트 `00 → 01`(원자적) 승격 함수 생성
  - `std.arena.Pool<T>` / `Id<T>` 순환 자료구조 프로토타입 구현
- **대상:** `avocet-mir`, `runtime/avocet-rt`, `stdlib`
- **완료 기준·검증:** TSAN 활성화 멀티스레드 스트레스 테스트 데이터 레이스 0건

### [0.0.27] — Week 27: `avocet-codegen-mlir` 활성화 & `avocet` 다이얼렉트

- **주요 구현:**
  - MLIR 텍스트 방출 및 외부 `mlir-opt` 검증 경로
  - 전용 `avocet` MLIR 다이얼렉트(`avocet.dup`, `drop_reuse`, `alloc_at`, `assume`, `assert`) 정의
- **대상:** `avocet-codegen-mlir`, `Cargo.toml`
- **완료 기준·검증:** MIR → `avocet` MLIR 텍스트 IR 방출 및 `mlir-opt` 검증 통과

### [0.0.28] — Week 28: MLIR 계약 기반 최적화 & `scf`/`memref` 하강

- **주요 구현:**
  - `avocet.assume` 범위 전파를 통한 배열 경계 검사 제거 패스
  - `avocet` 다이얼렉트 → `scf` + `memref` + `arith` 점진적 하강
- **대상:** `avocet-codegen-mlir`
- **완료 기준·검증:** 계약 조건이 있는 루프에서 경계 검사 분기 100% 제거 확인

### [0.0.29] — Week 29: MLIR → LLVM IR & `noalias` 네이티브 방출

- **주요 구현:**
  - MVS 규칙 기반 함수 매개변수 `noalias` 속성 자동 부여
  - `memref`/`scf` → `llvm` 다이얼렉트 → LLVM `-O3` 오브젝트 방출(`avocet build --release`)
- **대상:** `avocet-codegen-mlir`, `avocet-cli`
- **완료 기준·검증:** Release 모드 네이티브 바이너리 생성 및 전 기능 테스트 통과

### [0.0.30] — Week 30: 패키지 매니저(`avocet pkg`) & 매니페스트 초안

- **주요 구현:**
  - `Avocet.toml` 프로젝트 매니페스트 및 잠금 파일(`Avocet.lock`) 스키마 구현
  - 로컬/Git 의존성 해석 및 워크스페이스 빌드 연결
- **대상:** `avocet-cli`
- **완료 기준·검증:** 멀티 패키지 프로젝트 `avocet build` / `avocet test` 정상 동작

### [0.0.31] — Week 31: Phase 2 성능 벤치마크 & 튜닝

- **주요 구현:**
  - C(`-O3`)/Rust 대비 CPU 핵심 벤치마크(정렬, 트리 갱신, 수치 루프, 파싱) 측정
  - 핫 루프 인라이닝·스택 승격·FBIP 비율 튜닝
- **대상:** `tests/benchmarks`, `avocet-mir`, `avocet-codegen-mlir`
- **완료 기준·검증:** 핵심 CPU 벤치마크 C(`-O3`) 대비 90~100% 수준 달성

### [0.0.32] — Week 32: `v0.1.0-beta.1` 안정화 및 배포

- **주요 구현:**
  - Phase 2 종료 QA, 크로스 플랫폼 Release 빌드 패키징
  - `v0.1.0-beta.1` 태그 발행 및 벤치마크 리포트 공개
- **대상:** 전체 워크스페이스
- **완료 기준·검증:** 모든 Debug/Release 테스트 및 성능 KPI 통과, `v0.1.0-beta.1` 배포

### [0.0.33] — Week 33: MCP 심볼 조회 & 컨텍스트 슬라이싱

- **주요 구현:**
  - `avocet_query_symbol`(시그니처·계약·불변식·용례 반환) 구현
  - `avocet_slice_context`(호출 그래프 기반 최소 의존성 토큰 예산 추출) 구현
- **대상:** `avocet-mcp`, `avocet-hir`
- **완료 기준·검증:** 대형 프로젝트에서 토큰 예산 내 의존성 추출 및 10ms 미만 응답

### [0.0.34] — Week 34: MCP 리소스·가드레일 & Streamable HTTP

- **주요 구현:**
  - `avocet://project/api-index`, `avocet://diagnostics/live` 리소스 구현
  - 동일 오류 2회 반복 `escalation_recommended: true` 및 계약 약화 금지 `W9001` 구현
  - 원격 에이전트용 Streamable HTTP 전송 추가
- **대상:** `avocet-mcp`, `avocet-diag`
- **완료 기준·검증:** 가드레일 시나리오(반복 오류, `requires` 삭제 시도) 100% 차단 검증

### [0.0.35] — Week 35: `avocet-lsp` 코어 구현

- **주요 구현:**
  - `salsa` 캐시 공유 기반 진단, 호버(타입·계약), 정의 이동, 자동완성 구현
  - AI-JSON 패치 기반 LSP Code Action(Quick Fix) 및 인라인 `test` CodeLens 연동
- **대상:** `avocet-lsp`, `avocet-cli`
- **완료 기준·검증:** LSP 프로토콜 통합 테스트 스위트 100% 통과

### [0.0.36] — Week 36: VS Code / Cursor IDE 확장 구축

- **주요 구현:**
  - `.avo` TextMate 문법 하이라이팅, `avocet lsp`/`avocet mcp` 자동 연결 확장 제작
  - AI 자가 치유율 벤치마크(30개 코딩 과제) 1차 측정
- **대상:** `tools/`, `tests/benchmarks`
- **완료 기준·검증:** VS Code·Cursor에서 `.avo` 편집·진단·테스트 실행 정상 동작

### [0.0.37] — Week 37: MLIR `linalg` → `affine` → `vector` SIMD

- **주요 구현:**
  - `std.par` (`map`, `zip_map`, `reduce`) → `avocet.par_map` → `linalg.generic` 하강
  - One-Shot Bufferization 및 `vector` 다이얼렉트(AVX-512, ARM NEON, RVV) 자동 벡터화
- **대상:** `avocet-codegen-mlir`, `stdlib`
- **완료 기준·검증:** `scale_add` 등 수치 루프에서 수동 C SIMD 코드와 동등 처리량 달성

### [0.0.38] — Week 38: WebAssembly (`wasm32-wasip2`) 백엔드

- **주요 구현:**
  - 단일 스레드 비원자적 RC 고정 WASM 하강 경로 구축
  - `pub struct`/`enum`/`fn` → WASI Component Model **WIT** 자동 생성
- **대상:** `avocet-codegen-mlir`, `avocet-cli`
- **완료 기준·검증:** Avocet WASM 컴포넌트를 JS(Node) 및 Python(wasmtime) 호스트에서 무래퍼 호출 성공

### [0.0.39] — Week 39: ARM64 & RISC-V 크로스 컴파일

- **주요 구현:**
  - `--target=aarch64-*`, `--target=riscv64-*` 크로스 컴파일 매트릭스 구성
  - QEMU/ARM64 러너 기반 CI 테스트 자동화
- **대상:** `avocet-codegen-mlir`, `runtime/avocet-rt`
- **완료 기준·검증:** x86_64, ARM64, RISC-V, WASM 4개 타깃 교차 테스트 통과

### [0.0.40] — Week 40: `v0.1.0-beta.2` 안정화 및 배포

- **주요 구현:**
  - MCP/LSP 지연 시간·메모리 점유율 회귀 점검
  - `v0.1.0-beta.2` 릴리스 및 VS Code 확장 프리뷰 배포
- **대상:** 전체 워크스페이스
- **완료 기준·검증:** MCP <10ms, 4대 타깃 CI 통과, `v0.1.0-beta.2` 배포 완료

### [0.0.41] — Week 41: 메모리 Pinning 4대 규칙 & FFI 진단

- **주요 구현:**
  - `flags.pinned = 1` 스코프 자동 Pinning, 재진입 콜백 시 강제 CoW, `ffi.PinGuard<T>` 구현
  - `ffi.View<T>` 탈출 금지(`E6010`), C 포인터 Null 미검증(`E6022`), `defer` 누락(`W6030`) 진단 및 패치
- **대상:** `avocet-mir`, `avocet-ffi`, `runtime/avocet-rt`
- **완료 기준·검증:** Pinning 4대 규칙 및 `E6010`/`E6022`/`W6030` 스냅샷 테스트 100% 통과

### [0.0.42] — Week 42: C FFI (`use c`) 헤더 직접 임포트

- **주요 구현:**
  - `libclang` 기반 `.h` 헤더 파서 및 `c_layout` 구조체·함수 시그니처 AST 투영
  - `ffi { ... }` 블록, 정적/스택 NUL 문자열 최적화, MCP `avocet_query_symbol("c:...")` 연동
- **대상:** `avocet-ffi`, `avocet-mcp`
- **완료 기준·검증:** `use c "sqlite3.h"` 예제(버전 조회·쿼리 실행) 무래퍼 빌드·실행 통과

### [0.0.43] — Week 43: Python FFI (`use py`) & PEP 3118

- **주요 구현:**
  - `.pyi` 스텁 파서 및 CPython C-API(`PyObject_Vectorcall`) 프로세스 내 직결
  - `AvocetPyBuffer` PEP 3118 제로 카피, `PyError` 자동 변환, GIL/Free-Threaded(3.13+) 대응
- **대상:** `avocet-ffi`, `avocet-mcp`, `runtime/avocet-rt`
- **완료 기준·검증:** `normalize_with_python` NumPy 제로 카피 예제 및 `py:` 심볼 조회 통과

### [0.0.44] — Week 44: GPU 커널 아웃라이닝 & 안전 서브셋

- **주요 구현:**
  - MLIR `gpu.module` 아웃라이닝 및 커널 내 동적 힙 RC/문자열 금지 정적 검증(`E5010`)
  - `gpu → nvvm → PTX/CUBIN` 및 `gpu → spirv` (Vulkan/WebGPU/MSL) 이중 코드 생성
- **대상:** `avocet-codegen-mlir`, `avocet-diag`
- **완료 기준·검증:** `scale_add` 단일 코드에서 PTX·SPIR-V 바이너리 생성 및 `E5010` 스냅샷 통과

### [0.0.45] — Week 45: `avocet-hal` Fat Binary & 드라이버 프로빙

- **주요 구현:**
  - `.avocet_hal_manifest`, `.avocet_kern_ptx`/`.spv`/`.msl` 섹션 패키징
  - `dlopen`/`LoadLibrary` 무의존 로딩, `HalBackendVTable` 8개 함수 인터페이스 구현
- **대상:** `runtime/avocet-hal`, `avocet-codegen-mlir`
- **완료 기준·검증:** GPU 드라이버 미설치 CPU 서버에서 크래시 없이 CPU SIMD로 정상 실행

### [0.0.46] — Week 46: `HalBuffer` 상태 머신 & 비용 기반 라우팅

- **주요 구현:**
  - `HostOnly`/`DeviceOnly`/`Synced`/`Unified(UMA)` 상태 전이 및 VRAM 슬랩 풀(GPU FBIP) 구현
  - 임계치(이산 64KB / UMA 16KB) 기반 자동 라우팅, OOM 시 CPU 폴백(`--strict-gpu` 지원)
- **대상:** `runtime/avocet-hal`
- **완료 기준·검증:** CUDA·Vulkan·Metal·CPU 폴백 통합 시나리오 및 GPU FBIP 재사용 검증

### [0.0.47] — Week 47: DLPack GPU 텐서 & HAL 관측 가능성

- **주요 구현:**
  - `HalBuffer` ↔ PyTorch/JAX `DLManagedTensor` GPU 제로 카피 연동
  - `AVOCET_HAL_TRACE=1` JSON 트레이스 및 MCP `avocet_profile_hal` 병목 진단 패치 구현
- **대상:** `avocet-ffi`, `runtime/avocet-hal`, `avocet-mcp`
- **완료 기준·검증:** `run_torch_layer` DLPack 제로 카피 통과, D2H 핑퐁 자동 탐지 패치 확인

### [0.0.48] — Week 48: `v0.1.0-beta.3` 안정화 및 배포

- **주요 구현:**
  - Phase 3 전체(AI 툴체인·WASM·FFI·GPU HAL) 통합 회귀 검증
  - `v0.1.0-beta.3` 릴리스 배포
- **대상:** 전체 워크스페이스
- **완료 기준·검증:** C/Python FFI·Fat Binary E2E 통과, `v0.1.0-beta.3` 배포 완료

### [0.0.49] — Week 49: `std.core`, `std.collections`, `std.arena`

- **주요 구현:**
  - 기본 컬렉션 메서드(`map`/`filter`/`sort`), 문자열·포매팅 API 완성
  - 세대 인덱스 아레나 `std.arena.Pool<T>` / `Id<T>` 정식 구현 및 그래프 벤치마크
- **대상:** `stdlib/std`
- **완료 기준·검증:** 그래프·트리 아레나 테스트 통과 및 캐시 지역성 벤치마크 확보

### [0.0.50] — Week 50: `std.fs`, `std.path`, `std.time`

- **주요 구현:**
  - 동기 파일 I/O, 경로 조작, 고해상도 타이머·Duration 구현(비동기 I/O는 Week 56)
  - 플랫폼별 호환성 테스트(WASI는 Week 62)
- **대상:** `stdlib/std`, `runtime/avocet-rt`
- **완료 기준·검증:** Linux/macOS/Windows 파일·시간 표준 테스트 통과

### [0.0.51] — Week 51: 보완 R3-1: 언어 기능 정확성

- **주요 구현:**
  - 제네릭 enum 생성자·패턴 인스턴스화(LANG-6)
  - 크기 지정 정수 연산의 선언 폭 절단 또는 trap(LANG-7, 리터럴 범위 검사는 완료)
  - `let` 패턴(LANG-11), 구조체 리터럴의 명시적 제네릭 인자(LANG-12), 중첩 패턴 완전성 힌트(LANG-13)
  - 튜플 원소 대입 `t.0 = v`(LANG-15, copy-on-write 포함)
- **대상:** `avocet-parser`, `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`
- **완료 기준·검증:** `Maybe<T>` 예제 실행, `u8` 오버플로 trap 테스트, `let (a, b) = …`·`Box<str> { … }`·`t.0 = v` 회귀 테스트가 JIT·AOT에서 통과

### [0.0.52] — Week 52: 보완 R3-2: 모듈과 테스트 격리

- **주요 구현:**
  - 단일 파일 빌드의 형제 `.avo` 모듈 해석(LANG-5)
  - 다른 모듈의 레코드 필드 조회·코드 생성(LANG-16)
  - 테스트 단위 컴파일: 미지원 구문이 있는 테스트만 진단으로 실패(LANG-10)
  - `Avocet.lock` 상대 경로(TOOL-3), MCP `c::` 표기(TOOL-5)
- **대상:** `avocet-cli`, `avocet-hir`, `avocet-codegen-cranelift`, `avocet-mcp`
- **완료 기준·검증:** `tests/ui/modules/main_ok.avo` check·test 통과, 형제 모듈 호출과 모듈 간 필드 읽기 E2E, 한 테스트의 실패가 다른 테스트를 막지 않음

### [0.0.53] — Week 53: 보완 MEM-8-1: 네이티브 Perceus 커버리지 확대

- **주요 구현:**
  - 중첩·원소 필드 대입, 문자열 리터럴 필드 대입, 튜플·열거형 페이로드 갱신을 네이티브 경로로 생성(copy-on-write 포함)
  - `while` 안 `match`의 옵셔널 사슬 순회, 레코드 기본값 `??`, 리스트의 리스트 `push`
  - 옵셔널 레코드 필드를 담는 FBIP 재사용
- **대상:** `avocet-codegen-cranelift`, `avocet-mir`
- **완료 기준·검증:** [값 독립성 픽스처](../../../tests/ui/pass/mvs_value_independence.avo)가 엄격 검사 통과, 결과가 JIT·Debug·Release에서 동일

### [0.0.54] — Week 54: 보완 MEM-8-2: 엄격 검사 전면화

- **주요 구현:**
  - 힙 값을 다루는 본문이 트리 경로에 남지 않게 정리하고, 남는 형태는 `check` 진단으로 전환
  - 모듈 간 FBIP 재사용(MEM-6 잔여, LANG-16 이후)
  - 작업 공간 탐침의 ASAN 실행(CI-6)
  - copy-on-write 검사 비용 측정, 루프 안 반복 검사 제거(REL-5)
- **대상:** `avocet-codegen-cranelift`, `avocet-mir`, CI
- **완료 기준·검증:** `tests/ui/pass` 전체 엄격 검사 통과(예외 목록 0~소수), CI가 엄격 검사를 기본으로 실행, CoW 검사 비용 보고. [Week 54 검증 및 측정](#week-54-검증과-cow-측정)

### [0.0.55] — Week 55: 보완 R4-1: task 런타임과 async 코드 생성

- **주요 구현:**
  - `avocet_task_spawn`/`await`/`join` C ABI와 스케줄러(스레드 풀 + 협력적 취소)(CONC-2)
  - 코루틴 프레임·poll 코드 생성, `task.*` intrinsic 하강(CONC-1 1단계)
- **대상:** `runtime/avocet-rt`, `avocet-mir`, `avocet-codegen-cranelift`
- **완료 기준·검증:** 네이티브 스칼라 `async fn` 호출과 `await`가 JIT·AOT에서 실행. [async 코드 생성 탐침](../../../tests/ui/pass/remediation_r4_async_poll.avo) · [스케줄러 회귀 테스트](../../../runtime/avocet-rt/tests/rt_task_scope_tests.rs)

### [0.0.56] — Week 56: 보완 R4-2: 구조적 동시성 완성

- **주요 구현:**
  - `task.scope` 취소와 `defer` 정리(CONC-1 완료)
  - 원자적 RC 승격을 실제 `spawn`에서 실행하는 TSAN 스트레스(CONC-3)
  - `std.fs` 비동기 I/O(CONC-4)
- **대상:** `runtime/avocet-rt`, `avocet-codegen-cranelift`, `stdlib/std`, CI
- **완료 기준·검증:** [태스크 스코프 예제](../../../examples/recipes/task-scope.avo) 실행, 취소 E2E 통과, `.avo` spawn 스트레스 TSAN 0건

### [0.0.57] — Week 57: 보완 R5-1: LLVM Release 경로

- **주요 구현:**
  - `.ll`에서 `print`, 런타임 호출, 리스트 copy-on-write를 하강하고 LLVM `-O3`로 컴파일·링크(REL-1)
  - 도구 부재 또는 미지원 경로에서 경고 후 Cranelift 폴백
  - MLIR 텍스트 방출과 외부 검증으로 구현 확정(REL-3, DOC-9)
- **대상:** `avocet-codegen-mlir`, `avocet-cli`
- **완료 기준·검증:** [Debug·LLVM Release·폴백 출력 일치 E2E](../../../crates/avocet-cli/tests/llvm_release_build_e2e.rs)

### [0.0.58] — Week 58: 보완 R5-2: 성능 재측정

- **주요 구현:**
  - 복잡한 `while`의 CFG에서 경계 검사 제거 확장(REL-4)
  - LLVM·Perceus·CoW CPU 재측정과 SIMD 실행 경로 재검증(REL-2 측정, REL-5, DOC-2, DOC-7)
- **대상:** `avocet-codegen-mlir`, `tests/benchmarks`, `docs/reports`
- **완료 기준·검증:** `sort_bench` 경계 검사 6/15 제거, [통합 성능 보고서](../../reports/benchmarks/week58-cpu-and-simd-performance.md), 미달 3개는 [후속 프로젝트 RFC](../../rfcs/0006-self-hosting-compiler.md)에서 재측정

### [0.0.59] — Week 59: 맵·클로저 값과 콜백

- **주요 구현:**
  - 맵 리터럴 `{K: V}`, 함수·클로저 값, 불변 스냅숏 캡처(LANG-9 2단계)
  - 동기 C 콜백 재진입 CoW(FFI-2), 네이티브 `py.Object`의 Perceus 해제와 호출 소유권 규칙(FFI-4)
- **대상:** `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-ffi`, `docs/spec`
- **완료 기준·검증:** [엄격 JIT·AOT 출력, C 콜백 및 CPython 종료자 검증](../../../crates/avocet-cli/tests/memory_ffi_and_closure_snapshots_e2e.rs)

### [0.0.60] — Week 60: `v0.1.0-beta.4` 안정화 및 배포

- **주요 구현:**
  - 보완 항목 전체 통합 회귀(UI 전체 check/test 일치, 엄격 검사, 메모리 탐침, MVS 스위트, sanitizer)
  - 릴리스 QA 결과와 Known limitations 기록, `v0.1.0-beta.4` 배포
- **대상:** 전체 워크스페이스
- **완료 기준·검증:** 릴리스 게이트 전체 통과, `v0.1.0-beta.4` 태그 발행. [릴리스 검증 보고서](../../reports/release-validation/v0.1.0-beta.4-release-validation.md)

### [0.0.61] — Week 61: 보완 R6-1: WASI와 WASM 힙 런타임

- **주요 구현:**
  - 코어 모듈의 WASI Preview 1 `fd_write` 연결
  - 리스트·문자열·열거형 런타임과 리스트·풀 copy-on-write를 WASM으로 하강(WASM-1)
  - CI의 Wasmtime 설치·검증 실패를 잡 실패로 처리(WASM-5)
- **대상:** `avocet-codegen-mlir`, `avocet-cli`, CI
- **완료 기준·검증:** [힙 런타임 예제](../../../tests/wasm/heap_runtime.avo)의 Wasmtime과 네이티브 Debug 출력 일치, 범위 밖 리스트 접근 trap, 메모리 증가 후 기존 바이트 보존

### [0.0.62] — Week 62: 보완 R6-2: Component Model과 WASI fs/time

- **주요 구현:**
  - canonical ABI lift/lower로 정식 컴포넌트 export, WIT 시그니처 일치(WASM-3)
  - Preview 2 stdout 연결 및 `std.fs`/`std.path`/`std.time`의 WASI 구현(WASM-4)
- **대상:** `avocet-codegen-mlir`, `runtime/avocet-wasi`
- **완료 기준·검증:** `std_fs_path_time` 5개 테스트를 Wasmtime에서 통과하고 Component API로 WIT 함수와 `wasi:cli/run` 호출. [CLI 테스트](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)

### [0.0.63] — Week 63: `std.json` & 직렬화 트레이트 (기존 Week 51)

- **주요 구현:**
  - 컴파일 타임 타입 레이아웃으로 네이티브 `std.json.encode`/`decode<T>` 구현
  - `Serialize`/`Deserialize` 마커 트레이트와 구조체 생성 불변식 검사 연결
- **대상:** `stdlib/std`, `avocet-hir`, `avocet-mir`, `avocet-rt`
- **완료 기준·검증:** 엄격 할당 검사와 네이티브 계약·오류 테스트 통과. [JSON 파싱 벤치마크](../../../tests/benchmarks/README.md#json-파싱-처리량-week-63)에서 약 20 MiB/s

### [0.0.64] — Week 64: `std.net` & `std.http` (기존 Week 52)

- **주요 구현:**
  - 네이티브 TCP/TLS 소켓, HTTP/1.1·HTTP/2 클라이언트 및 서버
  - `task.scope` 병렬 요청, 네트워크 대기 취소, `std.json` 연동
- **대상:** `stdlib/std`, `avocet-hir`, `avocet-rt`
- **완료 기준·검증:** [`fetch_dashboard`](../../../examples/recipes/13-fetch-dashboard.avo) 병렬 요청과 TCP·TLS·HTTP/2 루프백, 엄격 할당 검사 통과

### [0.0.65] — Week 65: `std.db` & 리소스 풀링 (기존 Week 53)

- **주요 구현:**
  - SQLite·PostgreSQL C 드라이버, 연결 풀과 트랜잭션, 매개변수 바인딩 SQL과 `tx.insert`
  - C 헤더 `#include` 재귀 해석(FFI-1)
- **대상:** `stdlib/std`, `avocet-ffi`, `avocet-rt`
- **완료 기준·검증:** [`register_user`](../../../examples/recipes/14-register-user.avo)와 [PostgreSQL 통합 테스트](../../../tests/db/postgres.avo), 중첩 헤더 상수·타입 해석 통과

### [0.0.66] — Week 66: `std.par` & `std.tensor` 완성 (기존 Week 54)

- **주요 구현:**
  - [다차원 텐서](../../../stdlib/std/tensor.md), 브로드캐스팅과 벡터·배치 행렬곱, CPU·CUDA DLPack
  - 스칼라 비교·선택·형변환, CUDA 트리 합계, 연속 GPU 버퍼 재사용, [직접 방출과 MLIR 퓨전](../../../crates/avocet-codegen-mlir/README.md#gpu-장치-코드-방출)
- **대상:** `stdlib/std`, `avocet-codegen-mlir`, `runtime/avocet-hal`, `avocet-ffi`
- **완료 기준·검증:** [CPU SIMD·CUDA 행렬곱 벤치마크](../../../tests/benchmarks/README.md#텐서-행렬곱-week-66), CUDA·Vulkan 연속 커널, CPU 전용 PyTorch DLPack 검증

### [0.0.67] — Week 67: Python / Rust → Avocet 코드 변환기 (기존 Week 55)

- **주요 구현:**
  - [Python/Rust 스칼라 함수의 Avocet 변환과 계약 추출](../../../tools/transpile/README.md)
  - 원본 실행 결과와 대조하는 MCP 검증 합성 데이터셋 생성기
- **대상:** `tools/`
- **완료 기준·검증:** MCP 검사·테스트를 통과한 `.avo` 1,024개와 원본 실행 결과 비교 6,400건

### [0.0.68] — Week 68: AI 자가 치유 종합 벤치마크 & 튜닝 (기존 Week 56)

- **주요 구현:**
  - CLI·웹 API·그래프·C FFI·GPU 병렬 100개 과제의 [실시간 LLM 및 기록 재생 하네스](../../../tests/benchmarks/self_healing/README.md), 수정 횟수 상한 제거(CI-3)
  - 압축 명세 및 AI-JSON 패치 개선
- **대상:** `tests/benchmarks`, `avocet-diag`, `avocet-hir`, `docs/spec`
- **완료 기준·검증:** [Qwen 2회 이내 90/100, 오프라인 재생 일치](../../reports/benchmarks/week68-llm-self-healing-100-tasks.md)

### [0.0.69] — Week 69: 패키지 모듈·레지스트리·문서 생성기(`avocet doc`) (기존 Week 57)

- **주요 구현:**
  - [패키지 내부 다중 파일 모듈과 매니페스트 공개 목록](#week-69-패키지-모듈)
  - `avocet pkg publish`/레지스트리 인덱스 프로토콜 구현
  - 계약·불변식·인라인 예제를 자동 추출하는 `avocet doc` (`llms.txt` 출력 포함) 구현
  - `stdlib/std` 선언 전용 `.avo` 소스(STD-1), CLI 증분 캐시 연결(TOOL-2), LSP 기능별 테스트(TOOL-4)
- **대상:** `avocet-pkg`, `avocet-hir`, `avocet-cli`, `avocet-lsp`, `avocet-mcp`, `stdlib/std`
- **완료 기준·검증:** 패키지 모듈의 공개·비공개 및 이름 충돌 검증, Debug·Release 실행 결과 일치, 표준 라이브러리 전체 HTML + `llms.txt` 문서 자동 생성 확인, 두 번째 `build`가 캐시 사용

### [0.0.70] — Week 70: 보안·메모리·퍼징 종합 감사 (기존 Week 58)

- **주요 구현:**
  - 컴파일러 프론트엔드/MIR/FFI/HAL 전 계층 퍼징 및 메모리 안전성 감사
  - 계약 위반·Aliasing·MVS copy-on-write·FFI Pinning 경계 취약점 점검
  - FFI·GPU E2E를 의존성을 갖춘 CI 잡으로 실행하고 건너뛴 테스트 수 보고(CI-1), 교차 링크 필수화(CI-2), 프로토타입 대조 확장(CI-4), 스냅샷 게이트 문구 정리(CI-5), 쓰기 가능 PEP 3118 버퍼와 3.13t(FFI-3)
  - Cranelift 업그레이드 또는 JIT 코드·데이터 배치 수정으로 ASAN에서 `ui_jit_tests`를 통과시키고, `aot_build_tests`를 ASAN 런타임으로 링크해 ASAN 잡에 다시 포함(CI-7)
- **대상:** 전체 워크스페이스, `tests`, CI
- **완료 기준·검증:** Critical/High 버그 0건, ASAN/TSAN 전수 통과, 릴리스 QA에서 건너뛴 E2E 0건

### [0.0.71] — Week 71: 동결 준비 · 오프라인 명세와 시작 안내

- **주요 구현:**
  - MCP와 같은 내장 압축 명세를 출력하는 `avocet spec` 구현
  - `avocet pkg init`부터 테스트·MCP 연결까지 [시작 안내](../../guides/tutorials/10-diagnostics-and-builds.md#첫-패키지에서-테스트와-mcp-연결-확인) 정비 및 기존 확장의 설정 파일 보존 보완
  - 공개 예제의 미지원 진단과 검증 가능한 AI-JSON 패치 정비
- **대상:** `avocet-cli`, `avocet-mcp`, `avocet-diag`, `tools/vscode-avocet`, `docs`
- **완료 기준·검증:** 오프라인 명세가 MCP 본문과 바이트 단위로 일치, 새 패키지에서 인라인 테스트 및 MCP 연결 성공, 기존 설정 보존 및 진단 회귀 통과

### [0.0.72] — Week 72: 동결 준비 · 공개 예제와 데모 타깃 검증

- **주요 구현:**
  - 공개 튜토리얼·레시피를 문서가 약속한 타깃에서 자동 검사·빌드·실행하고 지원 경로의 `E4017` 해결
  - HTTP·NumPy·GPU 데모의 기준 입력과 기대 결과를 고정하고 [타깃별 검증](weekly-milestones-week61-98.md#세-데모의-타깃-계약) 구현
- **대상:** `docs/examples`, `tests`, CI, 관련 백엔드
- **완료 기준·검증:** 공개 지원 경로 `E4017` 0건, 필수 데모 조합 12개에서 백엔드·결과·반복 실행 확인, 건너뜀 0건. [검증 재현](../../../examples/README.md#공개-예제와-데모-타깃-검증)

### [0.0.73] — Week 73: 동결 준비 · shebang과 표준 입력

- **주요 구현:**
  - 첫 줄 shebang과 `std.io.read_line()` 구현
  - [동결 전 스크립팅 계약](weekly-milestones-week61-98.md#동결-전-스크립팅-계약)에 따른 검증
- **대상:** 렉서·포매터, 런타임, CLI·LSP·MCP, `docs/spec`
- **완료 기준·검증:** shebang 위치·포맷·진단 회귀 통과, Linux 네이티브 JIT·Debug·Release 및 Wasmtime에서 표준 입력 검증. [네이티브 회귀](../../../crates/avocet-cli/tests/stdlib_stdin_e2e.rs) · [Wasmtime 회귀](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)

### [0.0.74] — Week 74: 동결 준비 · 서브프로세스 실행

- **주요 구현:**
  - `std.process.run`의 인자 전달, 표준 스트림 처리, 타임아웃·취소 계약 확정 및 구현
  - 서브프로세스와 표준 입력을 함께 사용하는 파이프라인 검증
- **대상:** `stdlib`, 런타임, CLI, `tests`, `docs/spec`
- **완료 기준·검증:** Linux JIT·Debug·Release에서 실행 결과, 동시 출력 수집, 출력 상한, 종료·회수 검증 통과. WASI 미지원 진단 확인. macOS·Windows CI 결과 확인 대기

### [0.0.75] — Week 75: 동결 준비 · 바이너리 전송·URL·MIME

- **주요 구현:**
  - `std.fs` 바이너리 읽기·쓰기와 `std.http` 바이너리 요청·응답 및 헤더 처리
  - 독립 `std.url` 파싱과 `std.mime`의 확장자 기반 타입 조회
- **대상:** `stdlib/std`, HIR·런타임·백엔드, CLI 테스트, `docs/spec`
- **완료 기준·검증:** Linux JIT·Debug·Release(Cranelift 폴백)의 HTTP/1.1·HTTP/2 이미지 왕복이 원본과 바이트 단위로 일치. Wasmtime에서 바이너리 파일 I/O·URL·MIME 검증 및 HTTP 미지원 진단 확인. [네이티브 회귀](../../../crates/avocet-cli/tests/stdlib_net_http_e2e.rs) · [WASI 회귀](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs)

### [0.0.76] — Week 76: 동결 준비 · 문자열 리터럴·연결과 표준 출력

- **주요 구현:**
  - 삼중 따옴표 멀티라인 문자열
  - `str + str` 연결
  - `print`·`println` 줄바꿈 계약과 기존 예제 이관
- **대상:** 렉서·파서·포매터, HIR·MIR·백엔드·런타임, CLI·LSP·MCP, `docs/spec`
- **완료 기준·검증:** 멀티라인 포맷 왕복과 CLI·LSP·MCP 진단 위치 검증 통과. Linux JIT·Debug·Release(Cranelift 폴백)와 Wasmtime에서 문자열 연결과 표준 출력 바이트 일치. [문자열·출력 회귀](../../../crates/avocet-cli/tests/wasm_cli_e2e.rs) · [진단 회귀](../../../crates/avocet-cli/tests/cli_fmt_e2e.rs)

### [0.0.77] — Week 77: 동결 준비 · 풀 ID 런타임 의미와 레이아웃 기반 설계

- **주요 구현:**
  - u64 풀 토큰과 복사/COW 공유 정책을 런타임에 적용
  - 8바이트 고정값 가정을 공통 Value Layout 개선 과제로 승격하고 `Memory Layout`, `Value Representation`, `ABI Lowering` 계약을 분리
  - 모든 값 전달·저장 경로와 성능·소유권 수용 기준을 확정
- **대상:** HIR/MIR, `avocet-rt`, `docs/value-layout.md`, `docs/pool-spec.md`
- **완료 기준·검증:** 풀 ID·복사/COW 런타임 의미와 공통 layout 단계별 계획을 확정. `cargo test -p avocet-rt` 통과. Cranelift 및 후속 백엔드의 다중 워드 회귀는 Week 79–82에서 완료하기 전까지 동결하지 않는다.

### [0.0.78] — Week 78: 공통 Value Layout 기반

- **주요 구현:**
  - 타입 크기·정렬·필드 오프셋·stride API 구현
  - generic substitution, 옵션, 튜플, 중첩 레코드의 layout 검증
  - 기존 64비트 스칼라와 레코드 배치 동일성 보장
- **대상:** `avocet-hir`, `avocet-mir`, layout 테스트
- **완료 기준·검증:** HIR layout 테스트 4개 통과. 중첩 제네릭·옵션·튜플·stride의 결정적 결과와 64비트 word 레코드 크기·오프셋이 고정됨. [공통 설계](../../design/memory/value-layout.md)

### [0.0.79] — Week 79: Cranelift 다중 워드 값 전달 및 저장

- **주요 구현:**
  - 두 워드 ID의 JIT/AOT 인자·반환·레코드·옵션·리스트 경로 검증
  - 공통 layout 크기·오프셋·stride를 Cranelift 메모리 접근에 연결
  - CoW·FBIP·Perceus 소유권과 packed ID 필드 추출 보정
- **대상:** Cranelift JIT/AOT, `avocet-rt`, CLI 회귀
- **완료 기준·검증:** `std_arena_graph.avo`의 풀·트리·그래프 fixture가 JIT에서 strict allocation audit 포함 통과. `??` fallback 단락 평가로 불필요한 빈 자식 리스트 9개 생성을 제거하고, Optional `?` 반환 표현 및 32비트 ID 필드 추출을 수정. compact 레코드 필드 load/store와 payload 크기 일치. `cargo test -p avocet-mir`, `cargo test -p avocet-codegen-cranelift`, `cargo test -p avocet-cli --test std_core_arena_e2e` 통과. Debug/Release 네이티브 실행과 arena graph AOT 회귀 통과

### [0.0.81] — Week 81: WASM/WASI 다중 워드 값 이관

- **주요 구현:**
  - WASM local/stack에 ID를 두 개의 `i64` lane으로 전달하고 linear memory 및 리스트에 공통 크기·stride 적용
  - 레코드 저장과 narrow scalar 접근을 layout에 연결하고 loop-carried ID 두 lane을 보존
  - Canonical ABI의 리스트 lift에 element stride를 전달하고 복사 주소 계산에 반영
  - Optional ID를 두 워드 niche 표현으로 저장하고 boxed variant의 다중 워드 payload 크기·오프셋을 보존
- **대상:** MLIR WASM emitter, WASI 런타임, Wasmtime 회귀
- **완료 기준·검증:** `cargo test -p avocet-codegen-mlir` 및 `cargo test -p avocet-cli --test wasm_cli_e2e` 통과. Node에서 Core WASM의 ID ABI·리스트 경로를 실행하고, Wasmtime CLI에서 중첩 레코드·옵션 ID·ID 리스트·사용자 함수 왕복 그래프 fixture를 구동해 네이티브 출력과 일치함을 확인

### [0.1.1] — Week 85: check·실행 일치 게이트와 모듈 간 단형화

- **주요 구현:**
  - 모듈 간 제네릭 인스턴스화(GEN-1). 호출하는 모듈은 다른 모듈의 제네릭 함수·메서드 호출을 `name$<인코딩된 타입 인자>` 인스턴스 이름으로 바꾸고 요청을 기록한다. 드라이버는 모든 모듈의 HIR을 먼저 만든 뒤, 새 요청이 없을 때까지 MIR 하강을 반복한다(최대 16회). 정의 모듈은 요청받은 인스턴스를 단형화해 내보내고, 인스턴스가 쓰는 다른 모듈의 타입 정의를 한정 이름으로 받는다.
  - 인스턴스의 매개변수는 소유권 승격 없이 `Borrowed`로 고정한다. 호출하는 모듈이 인스턴스보다 먼저 하강되어도 알 수 없는 호출 대상의 기본 가정과 같으므로 호출 규약이 일치한다.
  - 메서드 단형화. 자체 타입 매개변수가 있는 메서드와 제네릭 impl의 메서드를 수신자 타입 인자별로 특수화한다. 제네릭 impl의 특수화는 별도의 구체 impl에 둔다.
  - `check`를 통과한 UI 픽스처가 Debug·Release 오브젝트로 빌드되는지 검사하는 회귀 스위트와, 다음 주차에 고칠 불일치를 고정하는 목록(`KNOWN_MISMATCHES`)을 추가했다.
  - 제품 버전을 `0.1.1`로 올리고 `v0.1.1` 계획을 [마일스톤](weekly-milestones-week61-98.md#다음-패치-릴리스-v011)에 기록했다.
- **대상:** `avocet-mir` 단형화·`cross_module`·Perceus, `avocet-cli` 워크스페이스 드라이버, `tests/ui/modules/generics*`, `tests/ui/pass/generic_methods.avo`, `tests/ui/parity`
- **LLVM 도구 탐색(Windows):** 공식 LLVM 설치 프로그램(`winget install LLVM.LLVM`)은 PATH를 등록하지 않는다. `PATH`와 `AVOCET_LLVM_CLANG`에서 찾지 못하면 `%ProgramFiles%\LLVM\bin\clang.exe`도 확인한다. 이 호스트에 LLVM 23.1.7을 설치하고 `AVOCET_TEST_REQUIRE_LLVM=1`로 전체 테스트 436/436이 통과했다. CPU 벤치마크 4종(`numeric_loop`, `parser_scan`, `sort_bench`, `tree_update`)이 LLVM `-O3`로 빌드되어 기준 체크섬과 일치했다.
- **완료 기준·검증:** 다른 모듈과 의존 패키지(앱 → 중간 패키지 → 정의 패키지)의 제네릭 함수·메서드를 호출측 레코드·enum으로 인스턴스화한 예제가 `test`(엄격 할당 감사 포함), Debug, Release에서 같은 출력을 낸다. 0.1.0 바이너리는 같은 예제에서 링크에 실패한다. `impl<T>`의 `Holder<f64>.get()`은 0.1.0에서 Cranelift 검증 오류로 실패했으나 이제 실행된다. `tests/ui/pass`에서 `check`를 통과한 픽스처는 모두 Debug·Release 오브젝트로 빌드된다. Windows x86_64에서 `cargo nextest run --workspace` 436/436 통과.
- **남은 제한:**
  - 워크스페이스 Release는 기존대로 Cranelift로 폴백하므로 LLVM 경로의 모듈 간 인스턴스는 검증하지 않았다. 단일 모듈이라도 네이티브 LLVM 경로는 `i64`·`u64`·`f32`·`bool`·`str`·`unit`, 타입 인자 없는 레코드, `[i64]`만 받는다. 그래서 `f64`, `[str]`, 제네릭 레코드, `Id<T>`, 문자열 보간 등을 쓰는 프로그램은 Cranelift로 폴백한다. `tests/ui/pass`에서 `main`이 있는 픽스처 중 LLVM으로 빌드되는 것은 1개다.
  - 필드 기본값 식(P5)의 불일치는 Week 86 GEN-2에서 해결했다.
  - 다른 모듈의 트레이트 제약 제네릭 함수는 `check`가 `E4014`로 거부한다(P10). Week 89 GEN-4에서 해결한다.
  - 엄격 할당 감사에서 두 가지 기존 누수를 확인했고, 제네릭과는 무관하다. payload가 있는 enum을 원소로 갖는 리스트(`[Msg.Rename("r")]`)는 원소를 해제하지 않는다. 타입 인자가 있는 레코드(`Holder<i64>`)를 메서드에 넘기는 본문은 Perceus 경로 밖의 트리 방출기로 컴파일된다(`W4019`).

### [0.1.1] — Week 86: 선언 기본값 (GEN-2)

- **주요 구현:**
  - 다른 모듈 함수·메서드의 기본 인자(P4). 정의 모듈은 공개 함수·메서드·구조체·구조체 variant의 기본값마다 인자 없는 함수(`text$default$size`, `Counter$bump$default$by`, `Panel$field$items`)를 만들어 내보낸다. 값을 생략한 다른 모듈은 이 함수를 호출한다. 따라서 기본값의 이름은 정의 모듈에서 해석되고 비공개 항목도 쓸 수 있으며, 호출마다 다시 평가된다. 제네릭 함수의 기본값은 기대 타입으로 Week 85의 모듈 간 인스턴스를 만든다.
  - 필드 기본값을 일반 식으로 생성(P5). 같은 모듈의 구조체 리터럴은 생략한 필드의 기본값 식을 HIR에서 채운다. 이전에는 코드 생성기가 계약 절 번역기로 기본값을 만들어 리스트 리터럴과 함수 호출을 거부했다.
  - 기본값 표 키 충돌 제거. 다른 모듈의 함수는 더 이상 `(이름, 매개변수 위치)` 키로 기본값을 찾지 않으므로, 같은 이름과 같은 바이트 위치의 기본값을 가진 두 파일이 서로의 값을 쓰지 않는다.
  - 증분 검사(LSP·MCP)의 내보내기는 필드 기본값 식을 지우면서 기본값의 존재도 잃어, 다른 모듈 구조체의 필드 생략을 `E4009`로 거부했다. 존재 표시는 남기도록 고쳤다.
  - 기본값 식의 오류는 선언과 생략 위치에서 두 번 검사되지만 한 번만 보고한다. JIT의 모듈 간 호출 표에 기본값 함수를 등록해 호출하는 본문이 Perceus 경로에 남게 했고, WIT 내보내기에서는 제외했다.
- **대상:** `avocet-hir` 호출·구조체 리터럴 검사와 내보내기, `avocet-mir` 모듈 간 인스턴스, `avocet-codegen-cranelift` JIT 모듈 표, `tests/ui/modules/defaults*`, 명세
- **완료 기준·검증:** 같은 작업 공간의 다른 모듈과 의존 패키지의 기본 인자·필드 기본값(비공개 함수·상수 참조, 제네릭 함수, 메서드, 제네릭 구조체, 구조체 variant, 리스트, 구조체 리터럴)을 생략한 예제가 `check`, `test`(엄격 할당 감사), Debug, Release에서 같은 출력을 낸다. 기본값을 출력으로 세어 호출마다 한 번씩 평가되는지 확인했다. P5 픽스처가 빌드·실행되어 Week 85의 알려진 불일치 목록이 비었다. HIR 테스트로 공백 제거된 내보내기에서도 기본값 함수 호출이 만들어지는지 확인했다. Windows x86_64에서 `cargo nextest run --workspace` 441/441, `AVOCET_TEST_REQUIRE_LLVM=1`로 Release·벤치마크 테스트 10/10 통과.
- **남은 제한:**
  - 엄격 할당 감사에서 제네릭 레코드(`Bag<i64>`)와 구조체 variant 값은 기본값 사용 여부와 관계없이 누수한다(P8·P9, Week 87). 예제의 해당 부분은 네이티브 빌드 출력으로만 검증했다.
  - 작업 공간 Release는 계속 Cranelift로 폴백한다(P11, Week 93~94).

### [0.1.1] — Week 87: 함수 값 ABI 확장 (FN-1, FN-3)

- **주요 구현:**
  - 함수 값의 인자·반환 타입 확장(FN-1, P2). 간접 호출은 인자를 빌려 넘기고 어댑터가 `owned` 매개변수에 참조를 더하므로, 한 워드 힙 값은 레이아웃과 관계없이 직접 호출과 같은 규칙을 따른다. `u64`를 뺀 정수, 부동소수점, `bool`, `str`, 리스트, 맵, 튜플, `T?`, `Result<T, E>`, 레코드, enum, 제네릭 인스턴스, 함수 값과 두 워드 `Id<T>`를 받는다.
  - 레코드·enum·튜플·옵션·`Result`와 그 리스트의 캡처. 런타임 클로저 슬롯에 `Released` 종류를 두고, JIT가 타입마다 만든 해제 함수를 `avocet_closure_set_release`로 등록해 클로저가 해제될 때 호출한다.
  - 함수 값의 출처 확장(FN-3). `ident<i64>`는 새 AST 노드(`Instantiate`)로 파싱하고, HIR이 `|$0, ...| ident<i64>($0, ...)` 람다로 바꾼다. `<`가 이름에 붙어 있고 `>` 뒤에서 식이 끝날 때만 이 형태로 읽으므로 비교식은 그대로다. 튜플 variant 생성자와 다른 모듈의 공개 함수를 값으로 쓰면 MIR 외부화 단계가 인자를 그대로 넘기는 함수를 만든다.
  - payload가 있는 enum 리스트의 해제(P8). variant마다 상자 크기가 다르므로 런타임에 원소별 크기 함수를 받는 `avocet_list_drop_sized`를 추가했다. 구조체 variant 값은 탈출 분석이 스택으로 옮겨 해제되지 않았으므로 스택 승격에서 제외하고, 네이티브 경로에서 태그 상자로 만든다.
  - 제네릭 레코드 인스턴스의 네이티브 경로(P9). 특수화한 impl의 메서드를 인스턴스 이름(`Holder<i64>::get$i64`)으로 등록하고, 다른 모듈의 제네릭 레코드도 특수화 대상에 넣고, 인스턴스 메서드를 다른 모듈에 내보낸다.
  - 작업 공간 AOT 빌드가 `value.__closure$…`를 다른 모듈 함수로 가져오려다 링크에 실패하던 기존 결함(0.1.0에서 재현)을 고쳤다.
- **대상:** `avocet-parser` (`Instantiate`), `avocet-hir` 호출 검사, `avocet-mir` 외부화·탈출 분석, `avocet-codegen-cranelift` `jit_values`·`jit_ownership`·JIT·AOT, `avocet-rt` 클로저·리스트 해제, `tests/ui/pass/function_values_abi.avo`, `tests/ui/modules/fnvalues*`, 명세
- **WASI 측정:** `wasm32-wasip2`는 검사기가 반복문으로 펼치는 리스트 고차 메서드만 빌드한다. 함수 값을 만들거나 호출하면 `unsupported wasm32-wasip2 operations`로 빌드에 실패한다. 함수 표 하강은 0.1.1 범위 밖으로 두고 명세에 기록했으며, `check` 단계 진단은 FN-4에서 다룬다.
- **완료 기준·검증:** P2 재현 예제와 타입별·출처별 픽스처(단일 모듈, 다른 모듈, 의존 패키지)가 `test`(엄격 할당 감사), `run`, Debug, Release에서 직접 호출과 같은 출력을 낸다. Release는 함수 값·enum 리스트를 쓰는 본문에서 경고와 함께 Cranelift로 폴백한다(P11). Week 86 예제의 엄격 감사 제외를 없애고 제네릭 레코드·구조체 variant 단언을 되돌렸다. Windows x86_64에서 `cargo nextest run --workspace` 446/446, `AVOCET_TEST_REQUIRE_LLVM=1`로 Release·벤치마크 테스트 10/10 통과.
- **남은 제한:**
  - `u64` 인자·반환과 `Id<T>` 캡처는 아직 함수 값에 쓸 수 없다(FN-1).
  - payload가 enum인 enum(`Node<Msg>`)은 네이티브 경로 밖이다(P12, Week 88 FN-2).
  - `T`를 `T?`에 암시적으로 넣은 값을 읽으면 중단되는 기존 결함을 발견했다(P13). 픽스처는 `Some(...)`을 쓴다.
  - 구조체 필드에 저장한 함수 값의 호출은 Week 88 FN-2 범위다.

### [0.1.1] — Week 88: 함수 값 저장과 필드 호출 (FN-2, FN-4, D1, P12, P13)

- **주요 구현:**
  - 함수 값 저장(FN-2, P3). 레코드 필드(제네릭 레코드 포함), enum 페이로드, 튜플 원소의 함수 값과 함수 값 리스트를 네이티브 경로가 만들고 읽고 해제한다. 소유 값의 스캐너가 `avocet_closure_drop`이나 새 런타임 함수 `avocet_list_drop_closures`로 해제한다. FBIP 재사용도 함수 값 필드를 해제한다. 맵 값과 `T?`는 기존 경로로 동작한다.
  - 필드 호출(D1). `app.update(s, m)`은 MIR에서 필드를 피연산자로 하는 `value.__invoke`로 내려간다. 이전에는 필드 호출을 `"app.update"` 이름의 호출로 남겨 네이티브 경로가 거부했다. `(app.update)(s, m)`도 같은 형태다. 같은 타입의 메서드(제네릭 `impl`·트레이트 구현과 트레이트의 메서드 포함)가 함수 값 필드와 같은 이름이면 메서드 선언에 `E4004`를 보고한다.
  - 괄호 타입. `(x)`가 식을 묶듯 `(T)`는 타입을 묶고, 원소 하나인 튜플은 `(T,)`로 쓴다. 옵션 함수 값은 `(fn(i64) -> i64)?`다. 타입 표시와 포매터도 이 표기를 쓴다.
  - enum 페이로드를 갖는 enum(P12). 다른 leaf enum을 payload로 갖는 enum, enum 타입 인자로 인스턴스화한 제네릭 enum(`Node<Msg>`의 `Button(str, M)`), 자기 자신의 리스트를 갖는 variant(`Row([Node<M>])`)를 네이티브 경로에서 처리한다. 자기 리스트는 같은 스캐너와 크기 함수로 `avocet_list_drop_sized`가 해제한다. 자기 참조 enum의 분류가 끝나도록 분류 중인 enum을 추적한다.
  - 암시적 `T?` 변환(P13). `T?`를 기대하는 상수, 필드 기본값, 함수 꼬리 식, `let`, `return`, 대입, 맵 값, 튜플·구조체 리터럴, 호출 인자, 기본 인자, 분기의 `T` 값을 HIR이 `Some`으로 감싼다. 이전에는 타입 검사만 통과하고 값을 감싸지 않아 읽을 때 중단됐다.
  - 진단 정비(FN-4). 네이티브 경로가 본문을 거부한 첫 바인딩이나 연산을 기록해, `E4017`이 값의 타입·위치·타깃(`x86_64-pc-windows-msvc` 등)을 표시하고 AI-JSON 검토 패치를 붙인다. `test`의 컴파일 실패도 같은 문구를 쓰고, 함수 값 연산에 `cross-module call` 문구를 더 이상 쓰지 않는다. `wasm32-wasip2` 빌드는 방출 전에 함수 값을 만들거나 호출하는 위치마다 `E4017`을 보고한다. 함수 값과 그것을 담은 값의 동등 비교·출력은 이미 `check`가 거부함을 테스트로 고정했다.
  - Elm 구조 수용 예제의 Avocet 부분([`docs/examples/elm`](../../../examples/elm)). `ui` 패키지는 `Node<M>`, 기본 인자가 있는 생성 함수, 필드 기본값이 있는 `Style`, `render`를 공개한다. `counter` 패키지는 `App<S, M>`에 `update`·`view`를 저장하고 메시지 열을 재생해 최종 상태와 트리 텍스트를 출력한다. 타입 인자는 명시한다.
- **대상:** `avocet-parser` 타입 파서·포매터, `avocet-hir` 선택형 변환·이름 충돌 진단·타입 표시, `avocet-mir` 필드 호출 하강·WASI 진단, `avocet-codegen-cranelift` `jit_ownership`·`jit_values`·`jit_project`·JIT, `avocet-rt` 리스트 해제, 픽스처 3개, 예제, 명세와 EBNF
- **완료 기준·검증:** P3 재현 예제, `App<S, M>` 저장·복사·교체·호출, 리스트 핸들러 순회, enum·튜플·옵션 저장 픽스처와 P12·P13 픽스처, 수용 예제가 `test`(엄격 할당 감사), `run`, Debug, Release에서 같은 출력을 낸다. Release는 Cranelift로 폴백한다(P11). P13으로 `str?` 함수가 `str`을 반환하던 FFI MIR 스냅샷이 `Some`을 포함하도록 바뀌었다. Windows x86_64에서 `cargo nextest run --workspace` 454/454, `AVOCET_TEST_REQUIRE_LLVM=1`로 Release·벤치마크 테스트 10/10 통과.
- **남은 제한:**
  - 옵션 원소를 갖는 튜플(`(i64, str?)`)은 `Some`을 명시해도 네이티브 경로 밖이어서 엄격 할당 감사에서 누수한다.
  - 다른 enum의 리스트(자기 리스트 제외)와 제네릭 enum 인스턴스를 payload로 갖는 enum은 네이티브 경로 밖이다.
  - `check`에는 타깃 선택이 없으므로 WASI 진단은 `build --target wasm32-wasip2`의 검사 단계에서 보고한다.

### [0.1.1] — Week 89: 기대 타입 기반 추론 (GEN-3, GEN-4, P1, P10)

- **주요 구현:**
  - 기대 타입 기반 추론(GEN-3, P1). 제네릭 호출의 반환 타입을 기대 타입과 대조해 얻은 타입 인자를 인자 검사의 힌트로 쓰고, 인자가 정하지 않은 매개변수를 채운다. 기대 타입은 `let` 타입 주석, `return`, 매개변수, 구조체 필드, 리스트 원소, `if`·`match` 분기, 기본값에서 오며, 중첩 호출 안쪽까지 전달된다. 인자에서 정한 타입이 우선하고, 충돌하면 기존처럼 `E4001`이다.
  - 인자 추론(GEN-4). 리스트·튜플·`T?` 안의 인자로 타입 매개변수를 정한다. 일부만 정해진 힌트(`[Node<_>]`)는 원소를 안내하되 원소 타입을 고정하지 않으며, 힌트만으로 정해지지 않은 원소는 형제 원소가 타입을 정한 뒤 그 타입으로 다시 검사한다(`column([text("a"), button("b", Msg.Inc)])`).
  - 추론 실패 진단(GEN-4). 끝까지 정해지지 않은 타입 매개변수는 `found 'Node<M>'` 대신 `Cannot infer type parameter 'M' of 'text' from the arguments or the expected type.`(`E4001`)로 보고하고, 타입 인자를 적는 `explicit_type_arguments` 패치를 붙인다. 보고한 매개변수는 오류 타입으로 바꿔 연쇄 오류를 막는다. 제네릭 enum variant 생성(`Node.Text("x")`, `Node.Empty`)과 제네릭 구조체 리터럴(`Box { items: [] }`)도 같은 진단을 낸다. 이전에는 `Node<<error>>`·`Box<T>` 타입으로 `check`를 통과하고 실행 시 누수했다.
  - 모듈 간 트레이트 제약(P10). 다른 모듈의 제네릭 함수 제약을 그 모듈의 트레이트 이름으로 한정해 구현 기록과 대조한다. 정의 모듈이 호출 모듈의 타입으로 만든 인스턴스(`lib.first_name$app_2eUser`)가 호출 모듈의 메서드를 다시 호출하므로, JIT·`check`·AOT가 모듈 간 네이티브 내보내기 집합이 더 바뀌지 않을 때까지 반복해 계산한다. AOT는 첫 컴파일에서 보지 못한 내보내기를 호출하는 모듈만 다시 컴파일한다.
  - 네이티브 해제 범위 확장. enum 필드나 enum·레코드 리스트 필드를 갖는 레코드, 옵션·enum·레코드 원소를 갖는 튜플, 다른 enum의 리스트나 제네릭 enum 인스턴스(`Wrap.One(Node<Msg>)`, `Pair<A>`의 `Node<A>`)를 payload로 갖는 enum을 네이티브 경로에서 만들고 해제한다. `p.pts[1].x`처럼 필드 경로 끝의 리스트를 색인하는 읽기도 지원한다. 인스턴스 분류가 끝나도록 분류 중인 enum 인스턴스를 추적한다.
  - 탈출 분석 수정. 힙 값을 반환하는 호출의 결과가 프레임을 떠나면 그 호출에 넘긴 값도 떠나는 것으로 본다. 이전에는 `return column([])`의 빈 리스트를 스택에 두어, 반환된 노드를 읽으면 중단됐다. `println(c.len)`처럼 값에서 읽은 스칼라만 넘기는 호출은 값을 데려가지 않는다.
  - Elm 수용 예제([`docs/examples/elm`](../../../examples/elm))에서 타입 인자를 모두 제거했다.
- **대상:** `avocet-hir` 호출·리스트·구조체 리터럴·enum 생성 검사, `avocet-mir` 탈출 분석, `avocet-codegen-cranelift` `jit_ownership`·JIT·`jit_project`·링커, 픽스처 2개, 예제, 명세
- **완료 기준·검증:** 위치별 추론 픽스처와 레코드·튜플·enum 해제 픽스처가 `test`(엄격 할당 감사), `run`, Debug, Release에서 같은 출력을 낸다. 타입 인자를 뺀 Elm 예제와 테스트가 `<Msg>`를 다시 넣은 사본이 `assert` 원문을 제외하고 같은 MIR을 낸다. P10 작업 공간이 네 경로에서 실행된다. 추론 실패 진단·패치와 충돌 진단, LSP 호버의 추론 타입, MCP `avocet_check`의 진단·패치를 테스트로 고정했다. Windows x86_64에서 `cargo nextest run --workspace` 462/462, `AVOCET_TEST_REQUIRE_LLVM=1`로 Release·벤치마크 테스트 10/10 통과.
- **남은 제한:**
  - 추론은 앞에서 뒤로만 진행한다. `let n = text("x")` 뒤의 `take(n)`이 `n`의 타입을 정하지 않으므로 바인딩에 타입을 적어야 한다.
  - 제네릭 enum을 쓰는 프로그램의 Release 빌드는 Cranelift로 폴백한다(P11).
  - 서로의 리스트를 payload로 갖는 enum 인스턴스는 네이티브 해제 대상에서 제외한다.
  - 힙 값을 반환하는 호출에 넘긴 리스트는, 호출된 함수가 그 리스트를 보관하지 않아도 결과가 프레임을 떠나면 힙에 둔다.

### [0.1.1] — Week 90: 네이티브 라이브러리 의존성 (NAT-0~4, D2, P6)

- **주요 구현:**
  - 매니페스트 표준(NAT-0). [`docs/spec/package-manifest.md`](../../spec/package-manifest.md)·[한국어](../../spec/package-manifest.ko.md)에 `Avocet.toml`의 TOML 부분집합, `[package]`·`[workspace]`·`[dependencies]`, `[native]` 키와 플랫폼 표, 병합·경로·전파·실행 규칙, 오류 표를 정리했다. 문서의 모든 `toml` 예제를 파서 테스트가 읽는다.
  - `[native]` 표(NAT-1). `libs`·`lib-dirs`·`include-dirs`·`runtime-files`와 `[native.windows]`·`[native.linux]`·`[native.macos]`를 읽고 쓴다. 대상 플랫폼은 `build --target`의 트리플로, 그 밖의 명령은 호스트로 정하며 wasm 대상에는 적용하지 않는다. 경로는 선언한 매니페스트 기준이고, 작업 공간 밖 의존 패키지는 자기 디렉터리를 벗어날 수 없으며, 대상 플랫폼의 경로만 존재를 검사한다. `[package]` 없는 `[native]`, 알 수 없는 키, 잘못된 라이브러리 이름은 오류다.
  - 전파(NAT-2). 해석한 의존 그래프 전체에서 의존하는 패키지부터 설정을 모으고 중복은 첫 위치를 남긴다. 패키지의 `libs`는 그 패키지 `use c` 헤더의 기본 라이브러리를 대체한다. `-l`·`-L`·`-I`는 매니페스트 설정 뒤에 붙고 같은 항목은 CLI 위치가 이긴다. 두 패키지의 같은 이름 `runtime-files`가 내용이 다르면 두 패키지를 밝혀 오류로 처리한다.
  - 실행 시 탐색(NAT-3). `build`는 `runtime-files`를 산출물 디렉터리에 복사하고, Linux·macOS에서는 `$ORIGIN`·`@executable_path` rpath를 넣는다. `run`은 `lib-dirs`와 `runtime-files` 디렉터리를 `PATH`·`LD_LIBRARY_PATH`·`DYLD_LIBRARY_PATH` 앞에 더해 실행한다. JIT(`test`)는 같은 디렉터리에서 라이브러리를 읽고, Windows에서는 읽은 DLL의 의존 DLL을 그 DLL의 디렉터리에서 찾는다. 작업 공간 `test`가 이제 `-l`·`-L`도 적용한다.
  - 도구 연동(NAT-4). `check`, LSP, MCP가 `include-dirs`로 `use c` 헤더를 찾는다. MCP `avocet_query_symbol("c:...")`은 링크할 라이브러리와 출처 패키지를 `link`로 보여 준다. 링크·로드 실패 시 `build`·`run`·`test`가 라이브러리와 출처 패키지, 라이브러리 디렉터리를 `note`로 출력한다. 잠금 파일 형식은 바뀌지 않았다.
  - 기존 결함 수정. 의존 패키지 모듈의 `use c` 호출을 작업 공간 AOT가 다른 모듈 함수로도 선언해 `LNK2001 avocet_mod_..._fn_<C 함수>`로 링크에 실패했다. C 함수와 `ffi` 내장 함수는 모듈 간 import에서 제외한다.
  - D2를 명세 FFI 절과 패키지 표에 반영했다. `[native]`를 쓰는 작업 공간은 빌드 캐시를 쓰지 않는다.
- **대상:** `avocet-pkg` 매니페스트·`native` 모듈, `avocet-hir` 모듈 레지스트리, `avocet-codegen-cranelift` FFI 링크 옵션·JIT 로더·링커·AOT import, `avocet-cli`, `avocet-mcp` db·`avocet_query_symbol`, `avocet-lsp`, 명세
- **완료 기준·검증:** gcc로 만든 C 라이브러리(`mathx.h` 헤더, 이름이 다른 `mathximpl` 라이브러리, Windows DLL)를 감싼 `mathx-sys` ← `mathx` ← `calc` 작업 공간이 플래그 없이 `check`, `test`(엄격 할당 감사), `run`, Debug·Release `build`를 통과하고, 빌드한 실행 파일이 `PATH` 변경 없이 복사된 DLL로 실행된다. CLI 중복·실패 노트, 런타임 파일 충돌, 의존 패키지 밖 경로 오류, LSP·MCP 헤더 탐색과 `link` 보고를 테스트로 고정했다. Windows x86_64에서 `cargo nextest run --workspace` 475/475(`AVOCET_TEST_REQUIRE_NATIVE=1`), `AVOCET_TEST_REQUIRE_LLVM=1`로 Release·벤치마크 테스트 10/10 통과.
- **남은 제한:**
  - Linux·macOS 경로(rpath, `LD_LIBRARY_PATH`·`DYLD_LIBRARY_PATH`, `.so`·`.dylib` 이름)는 이 환경에서 실행하지 못했다. 종료 기준의 세 플랫폼 확인은 CI(Week 94)로 넘긴다.
  - Linux·macOS의 JIT는 읽은 라이브러리의 의존 라이브러리를 그 라이브러리의 rpath와 시스템 경로에서만 찾는다.
  - LSP·MCP는 호스트 플랫폼의 표를 쓰고, 잘못된 항목은 건너뛴다. 매니페스트 오류는 명령줄 도구만 보고한다.

### [0.1.1] — Week 91: C FFI 데이터 전달 (D4, FFI-5, FFI-6)

- **주요 구현:**
  - 헤더 투영(D4). C 스칼라를 가리키는 매개변수를 `const T *`이면 `[T]`로, `T *`이면 `mut [T]`로 투영한다. `avocet_query_symbol`의 시그니처와 사용 예도 같은 표기를 쓴다. 일반 `char *`는 C 문자열 인자로 유지한다.
  - 리스트 전달(FFI-5). 원소 타입이 정확히 일치하는 리스트를 복사 없이 넘기고 호출 동안 고정한다. `mut [T]` 인자는 `mut` 매개변수와 같이 `let mut` 지역 변수만 받으며(`E2042`, `E2041`), 호출 전에 단독 소유로 만든다. 원소 타입이 다르면 C 타입과 기대 리스트 타입을 밝힌 `E4001`이다. 빈 리스트는 null이 아닌 포인터(리스트 객체 주소)를 넘긴다.
  - 리스트 저장 형식. C가 원소를 직접 읽을 수 있도록 `i8`·`u8`·`bool`, `i16`·`u16`, `i32`·`u32`·`f32` 리스트를 자연 크기 간격(1·2·4바이트)으로 저장한다. 런타임 리스트 함수, 인라인 원소 접근, 네이티브 CFG 경로, JSON·텐서·SIMD·Python 변환이 간격을 따른다.
  - 값으로 전달하는 구조체(FFI-6). 헤더의 `c_layout` 구조체를 `fd.Vec2i { x: 1, y: 2 }`로 만들고 필드를 읽으며, C 함수의 인자와 반환값으로 값 전달한다. 새 `jit_c_abi`가 Windows x64, System V x86-64, AArch64 AAPCS64의 집합체 분류(레지스터 쪼개기, 주소 전달, 스택 전달, 숨은 반환 포인터, HFA와 레지스터 부족 시 스택 배치)를 계산하고 JIT와 Cranelift AOT가 같은 계획을 쓴다.
  - 지원하지 않는 구조체 진단. 헤더 스캐너가 비트필드, 공용체 멤버, 중첩 정의, 분류할 수 없는 멤버를 이유와 함께 기록한다. 이런 구조체와 고정 길이 배열·함수 포인터 필드가 있는 구조체, 불투명 구조체는 생성 시 `E4002`, 값 전달 시 `E4001`로 해당 필드를 밝힌다.
  - 기존 결함 수정. 단일 파일 `run`이 `-L` 디렉터리를 실행 파일의 라이브러리 탐색 경로에 더하지 않아 DLL을 찾지 못한 자식 프로세스가 메시지 없이 종료 코드 1로 끝났다(Week 90 누락).
  - 기존 FFI 픽스처 두 개(`ffi_sqlite_pinning.avo`, `warn_ffi_missing_defer.avo`)가 `unsigned char *` 매개변수에 불변 리스트를 넘겨 D4 규칙에 맞게 `let mut`과 `mut [u8]`로 고쳤다. MIR 스냅샷에는 호출 전 `make_unique`가 추가됐다.
- **대상:** `avocet-ffi` 헤더 스캐너·조회, `avocet-hir` FFI 호출 검사와 C 구조체 타입, `avocet-codegen-cranelift` `jit_ffi`·`jit_c_abi`·리스트 하강·네이티브 CFG, `avocet-rt` 리스트와 변환 함수, `avocet-cli`, 명세
- **완료 기준·검증:** gcc로 만든 테스트 C 라이브러리(`tests/ffi_data`)로 리스트 읽기·쓰기 반영·빈 리스트·CoW·고정 후 갱신과 구조체 8종(정수·부동소수점·혼합·32바이트·1바이트 쌍·중첩·패딩·포인터 필드)의 인자·반환 왕복, 정수·부동소수점 인자와 섞이거나 레지스터가 부족해 스택에 놓이는 구조체 인자를 확인했다. Windows x64(JIT `test`, `run`, Debug·Release `build`), WSL Ubuntu의 System V x86-64(같은 네 경로), qemu의 AArch64(교차 빌드한 CLI의 JIT `test`와 `build --target aarch64-unknown-linux-gnu` 실행 파일)에서 출력이 모두 같았다. C 컴파일러의 `sizeof`·`_Alignof`·`offsetof` 탐침과 헤더 투영 레이아웃이 일치하고, 원소 타입 불일치·불변 리스트·중복 `mut`·비트필드·배열·공용체 진단을 AI-JSON으로 고정했다.
- **남은 제한:**
  - LLVM Release는 C에 리스트나 구조체를 넘기는 프로그램을 Cranelift로 폴백한다. LLVM 하강은 Week 93에서 한다.
  - 세 ABI의 CI 실행은 Week 94로 넘긴다. 이 주차에는 Windows와 WSL, qemu로 로컬에서 확인했다.
  - 콜백 인자로 리스트·구조체를 넘기는 것은 Week 92 범위다. 호출 중 재진입 변경의 CoW는 `ffi.pin`으로 C가 버퍼를 보관하는 경우로 검증했다.

### [0.1.1] — Week 92: C FFI 콜백 (D3, FFI-7, FFI-8, FFI-9)

- **주요 구현:**
  - 헤더 투영. 함수 포인터 매개변수와 `typedef R (*Name)(...)`를 `CType::Fn`으로 읽는다. API의 사용자 데이터는 콜백 바로 뒤, 없으면 바로 앞의 `void *`이고 인자에서 감춘다. 콜백 쪽 사용자 데이터는 첫 `void *` 매개변수, 아니면 마지막 매개변수이며, 둘 다 `void *`이면 `E4001`로 `ffi.callback(f, user_data: N)`을 요구한다. 이를 위해 `user_data:` 형태의 이름 붙인 인자를 파서에 추가했고, 다른 곳의 이름 붙인 인자는 `E4003`이다.
  - 동기 콜백 일반화(FFI-7). C 정수(`uint64_t` 제외), `bool`, `float`, `double`, 포인터(`ffi.Ptr<T>?`)를 쓰는 콜백 시그니처마다 동기·보관 트램펄린과 인자 재생 함수를 생성한다. 기존 `fn(i64) -> i64` 전용 브리지(`avocet_invoke_i64_callback`)는 이 규칙으로 대체해 삭제했다.
  - 보관 콜백(FFI-8). `ffi.callback(f)`가 `ffi.Callback<F>`를 반환하고, 런타임 표(`avocet-rt` `callback`)가 함수 값을 소유한다. C에는 슬롯·세대 핸들을 넘기고, 해제한 핸들의 호출은 새 런타임 trap `E3022`(`callback_released`)로 끝낸다. `defer cb.release()`가 없으면 `W6030`이다.
  - 스레드 정책(D3). 보관 콜백은 만든 스레드에서만 실행한다. 다른 스레드의 호출은 인자를 복사해 큐에 넣고 `ffi.poll_callbacks()`가 순서대로 실행하며, 반환값이 필요한 호출은 결과가 나올 때까지 C 스레드를 막는다. 콜백 안의 trap은 C 프레임을 되감지 않는다.
  - 네이티브 경로의 C 호출. 함수 값은 네이티브 소유권 경로에서만 만들어지므로 스칼라·포인터·리스트(`mut` 포함)·함수 값·콜백 인자의 C 호출, `ffi.callback`, `ffi.poll_callbacks`, `release`, `ffi.c_str_view`, `View.to_owned()`를 네이티브 경로에서 생성한다. 리스트 인자는 단독 소유로 만든 뒤 고정한다. 작업 공간 `check`도 C 호출 계획을 세워 같은 판정을 한다. 이 과정에서 드러난 크기 지정 정수 원소(`bytes[0]`)의 네이티브 문자열 보간을 지원했다.
  - 진단·조회(FFI-9). 가변 인자 함수 호출과 C++ 선언(`namespace`, `extern "C++"`, 템플릿, 참조 매개변수) 호출을 `check`에서 `E4001`로 진단한다. 헤더 스캐너는 C++ 선언을 따로 기록한다. `avocet_query_symbol`은 리스트·구조체·콜백 투영을 보여 주고, 가변 인자 함수에 `unsupported` 사유를, C++ 선언에 `cpp_function`을 반환한다.
  - 수용 예제. `docs/examples/elm`에 `device` 패키지(C 소스, 헤더, `[native]`)를 추가했다. 장치 스레드가 키를 누르고 보관 콜백에 키의 의미를 물으며, 예제는 받은 메시지 코드를 `mut [i32]`로 받아 모델을 갱신한다. 예제 실행 테스트는 C 컴파일러가 필요해 Week 88 테스트에서 Week 92 테스트로 옮겼다.
- **대상:** `avocet-ffi` 헤더 스캐너·조회, `avocet-parser`, `avocet-hir` FFI 검사, `avocet-mir` FFI 안전 검사, `avocet-codegen-cranelift` `jit_ffi`·네이티브 소유권 경로, `avocet-rt` 콜백 표, `avocet-diag`, 명세·EBNF, 수용 예제
- **완료 기준·검증:** gcc로 만든 테스트 C 라이브러리(`tests/ffi_callbacks`)로 동기 콜백 6종(함수, 리스트를 캡처한 람다, 문자열 포인터 매개변수, 명시적 사용자 데이터 위치, 기존 `fn(i64) -> i64` 형태, `u8`·`i16` 매개변수)과 보관 콜백을 확인했다. 다른 스레드에서 보낸 세 호출이 등록 스레드에서 순서대로 실행되고, 다른 스레드의 값 반환 호출이 `poll_callbacks`까지 기다린다. 리스트·문자열을 캡처한 보관 콜백이 엄격 할당 감사를 통과하고, 해제를 빠뜨리면 감사가 실패한다. 해제 후 호출은 `test`에서 `E3022` 진단, `run`과 빌드한 실행 파일에서 종료 코드 101로 끝난다. 수용 예제는 `check`, `test`(엄격 감사), `run`, Debug·Release `build`에서 같은 출력(`after device: total = 11`)을 낸다. 진단 픽스처로 사용자 데이터 없음, 위치 모호, 잘못된 위치, `size_t` 매개변수, 가변 인자, C++ 참조·네임스페이스, `W6030`, 이름 붙인 인자 오용을 고정했다.
- **남은 제한:**
  - 콜백은 구조체 값과 `uint64_t`·`size_t`를 받거나 반환할 수 없다. 콜백 대상 함수는 네이티브 경로로 컴파일할 수 있어야 한다.
  - LLVM Release는 콜백을 쓰는 프로그램을 Cranelift로 폴백한다. LLVM 하강은 Week 93 범위다.
  - 만든 스레드가 큐를 비우지 않고 값 반환 콜백을 호출한 C 스레드를 기다리면 교착 상태가 된다. 명세에 기록했고 런타임이 감지하지는 않는다.

### [0.1.1] — Week 93: LLVM 값 타입과 연산 (LLVM-1, LLVM-2 일부)

- **주요 구현:**
  - 함수 단위 혼합 빌드. LLVM이 하강할 수 있는 함수는 `@avocet_native_<이름>` 본문과 Cranelift 워드 ABI 어댑터(`avocet_fn_<id>_<이름>`)로 내보내고, Cranelift 함수 호출은 선언과 심으로 연결한다. Cranelift는 LLVM 심볼을 가져오고 나머지 함수·진입점·trap 표를 내보내며, 두 오브젝트를 한 실행 파일로 링크한다. 지원 판정은 호출 관계를 따라 고정점까지 반복한다. 두 백엔드가 같은 MIR(단형화, 크기 지정 정수 확장과 범위 검사, 상수 인라인)을 보도록 `prepare_native_mir`를 공유한다. 빌드는 Cranelift에 남긴 함수와 사유를 경고하고 요약에 `llvm-fns=k/n`을 출력한다. 하강할 함수가 없으면 이전처럼 전체를 Cranelift로 빌드한다.
  - LLVM-1 값 타입. 크기 지정 정수, `f32`·`f64`, `T?`, `Result<T, E>`, 비어 있지 않은 튜플(성분은 스칼라·`str`·`[i64]`)을 받는다. 옵션·`Result`는 Cranelift와 같은 태그 상자를 쓰고, 해제는 배치별 소멸자(`avocet.dtor.N`)와 `avocet_drop_with_dtor`로 한다. `mut` 매개변수는 모든 지원 타입에서 Cranelift와 같은 8바이트 슬롯 주소로 전달하고, `mut [i64]`는 리스트 포인터를 넘긴다. 백엔드 경계를 넘는 `mut` 호출도 쓰기를 보존한다.
  - LLVM-2 연산. 문자열 보간, 문자열 메서드(`len`, `contains`, `trim`, `replace`, `slice`, `pad_left` 등)와 비교, 형 변환(범위 검사 포함), 0 검사가 있는 `/`·`%`, 계약 조건(`requires`·`ensures`·`assert`), `Some`·`Ok`·`Err` 생성과 `?`, 튜플 생성, 스택 `[i64]` 리스트, 모든 부동소수점 비교를 하강한다. 정수 넘침과 0 나누기는 Cranelift와 같은 `E3021`·`E3020` 메시지로 끝난다.
  - 혼합 빌드에서 드러난 네이티브 Release 하강 결함을 고쳤다. FBIP 재사용이 일부 필드만 쓸 때 다른 오프셋에 쓰던 문제, 공유 리스트에 `push`할 때 복사하지 않던 문제, 함수 반환 타입을 단형화 전 시그니처에서 읽던 문제다.
- **대상:** `avocet-codegen-mlir` 네이티브 하강(`lower`, `llvm_lower`, `native_release`, `scf_memref_lower`), `avocet-codegen-cranelift` AOT 오브젝트·링커, `avocet-cli` 빌드 드라이버, 명세
- **완료 기준·검증:**
  - 새 기능 픽스처(`tests/llvm_values`: 스칼라, `mut`, 옵션, `Result`·튜플, 문자열·계약) 5개가 모든 함수를 LLVM으로 빌드하고(폴백 0건) Debug와 같은 출력을 낸다. `E3020`·`E3021`·`requires` 위반이 Debug와 같은 메시지로 종료 코드 101을 내고, 혼합 빌드의 양방향 `mut` 호출이 Debug와 같다([테스트](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)).
  - `tests/ui/pass`에서 `main`이 있는 단일 파일 픽스처 41개 중 38개가 LLVM 함수를 포함해 빌드되고(Week 85 기록 1개), 전체 함수 317개 중 154개(48.6%)가 LLVM으로 컴파일된다. 38개 모두 출력과 종료 코드가 Debug와 같다. 전체 폴백은 `record_enum_fields`(레코드·enum), `remediation_r4_async_poll`(비동기), `std_env_io`(`[str]`, `std.fs`)다.
  - Cranelift에 남은 함수의 사유: `[i64]` 외 리스트 36, 레코드·enum 연산 34와 타입 22, 함수 값 23, 메서드 13, `std.arena` 8, 비동기 7, `Cranelift 함수에 mut 힙 값 전달` 3, 맵 2, 기타 표준 라이브러리 호출(`std.time.ms`, `std.io.eprint`, `std.fs.temp_dir`) 4.
  - Week 80·82 보류 그래프 픽스처: `tests/wasm/week81-multiword-id.avo`는 1/3 함수가 LLVM이고(`Id`·`Pool`을 쓰는 2개는 Cranelift) 출력 `week81-id-ok`가 같다. `tests/benchmarks/cpu/arena_graph.avo`는 `std.arena` 때문에 전체 폴백하며 출력이 같다.
- **남은 제한:**
  - 레코드·enum과 제네릭 인스턴스, `[i64]` 외 리스트, 맵, 함수 값, 메서드, `Id<T>`·`Pool<T>`, Week 91 C ABI와 Week 92 콜백의 LLVM 하강은 Week 94로 넘겼다. 작업 공간은 여전히 전체 폴백한다.
  - LLVM 함수의 trap은 원본 위치 없이 같은 메시지를 내며 trap 번호가 Cranelift와 다르다. 문자열 보간과 계약 조건은 `u64`와 형식 지정자를 하강하지 않는다. `--emit-obj`는 Cranelift를 쓴다.

### [0.1.1] — Week 94: 작업 공간 LLVM 빌드와 레코드·enum·리스트 (LLVM-1·2 일부, LLVM-3, LLVM-4 일부)

- **주요 구현:**
  - LLVM-3 작업 공간 혼합 링크. 작업 공간 Release는 모듈마다 LLVM 오브젝트를 만들고, LLVM 함수와 메서드를 Cranelift 모듈 ABI 심볼(`avocet_mod_<모듈>_fn_<이름>`, `avocet_mod_<모듈>_impl_…`)로 내보낸다. 다른 모듈의 함수·메서드 호출은 시그니처만 가진 외부 선언으로 하강해 같은 심볼을 부른다. 소유권 규약을 지키기 위해 소유 힙 인자를 받는 공개 함수·메서드는 Cranelift 호출자가 참조를 더하는 `native_exports`에 있을 때만 LLVM으로 만든다. Cranelift는 LLVM 심볼을 가져오고 나머지 모듈 오브젝트를 만들며, 모든 오브젝트를 한 실행 파일로 링크한다. 경고는 함수를 `모듈.함수`로 표시하고 `--emit-llvm-ir`는 모듈별 IR을 이어 쓴다.
  - LLVM-1 값 타입. 레코드·enum·옵션·`Result` 상자와 `[str]`·`[f64]`·상자 리스트를 받는다. 해제는 배치 문자열(`lower::release_layout`)에서 Cranelift와 같은 지연 해제 스캐너(`avocet.scan.N`)와 variant별 크기 함수(`avocet.sizer.N`)를 만들어 `avocet_drop_deferred`로 한다. 재귀 enum은 역참조로 같은 스캐너를 다시 쓴다. 메서드도 ABI 항목을 받아 LLVM으로 만든다.
  - LLVM-2 연산. 튜플 variant와 단위 variant 생성(`avocet_tagged_alloc`, 힙 페이로드 `dup`), 한 필드가 한 워드인 레코드의 copy-on-write(`avocet_cow_record`), 스택 레코드(정적 헤더), 스칼라 필드 쓰기, 한 워드 원소 리스트의 리터럴·스택 리터럴·원소 읽기·길이를 하강한다.
  - 혼합 빌드에서 드러난 네이티브 Release 하강 결함을 고쳤다. 다른 모듈 레코드의 필드 오프셋을 몰라 0으로 읽던 문제(이제 오프셋이 없으면 LLVM으로 만들지 않는다), 리터럴의 필드 순서가 선언과 다를 때 다른 오프셋에 쓰던 문제, 아직 대입되지 않은 지역 슬롯을 해제하던 문제(슬롯을 null로 시작), 반복문 안의 리스트 임시 `alloca`가 스택을 늘리던 문제다.
  - CI의 세 플랫폼 `check-and-test` 작업에 LLVM을 설치하고 Week 90~94 테스트를 `AVOCET_TEST_REQUIRE_NATIVE=1`, `AVOCET_TEST_REQUIRE_LLVM=1`로 실행하는 단계를 추가했다.
- **대상:** `avocet-codegen-mlir` 네이티브 하강(`lower`, `llvm_lower`, `native_release`), `avocet-codegen-cranelift` AOT 오브젝트·링커, `avocet-cli` 빌드 드라이버, `tests/llvm_values/records_enums.avo`, CI, 명세
- **완료 기준·검증:**
  - [작업 공간 탐침](../../../tests/workspaces/remediation_r2_modules/app/src/main.avo)이 8/8 함수를 LLVM으로 빌드하고 Debug와 같은 `15890000`을 출력한다. 레코드·enum 픽스처는 7/7 함수가 LLVM이고 Debug와 출력이 같다([테스트](../../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs)). 이 두 테스트와 Week 93 테스트, 모듈 테스트가 Windows와 WSL(Linux, clang 21)에서 `AVOCET_TEST_REQUIRE_LLVM=1`로 통과한다. Windows x86_64에서 `cargo nextest run --workspace` 493/493 통과.
  - `tests/ui/pass`에서 `main`이 있는 단일 파일 픽스처 41개 중 39개가 LLVM 함수를 포함해 빌드되고, 전체 함수 322개 중 221개(68.6%, Week 93은 154개)가 LLVM으로 컴파일된다. 39개 모두 출력과 종료 코드가 Debug와 같다. 전체 폴백은 `remediation_r4_async_poll`(비동기)과 `std_env_io`(`std.env.args`, `std.io.eprint`)다.
  - 실행 파일에는 엄격 할당 감사가 없으므로 누수는 반복 실행의 최대 작업 집합으로 확인했다. enum 생성·레코드 copy-on-write·스택 레코드를 3백만 회 반복한 프로그램과 `remediation_r2_nested`(백만 회)가 Release와 Debug 모두 약 5 MB에 머문다.
  - [Elm 수용 예제](../../../examples/elm)의 Release는 22개 함수 중 12개가 LLVM이고 출력이 Debug와 같다. 나머지는 함수 값, 제네릭 enum·레코드 인스턴스(`Node<Msg>`, `App<Model, Msg>`), 형 변환, 메모리 참조 길이 때문에 Cranelift에 남는다.
  - Cranelift에 남은 함수의 주요 사유: 힙 값 필드 쓰기 12, 계약 불변식 5, 리스트 copy-on-write 5, 형 변환 4, 비동기 4, 함수 값, 제네릭 enum 생성(`Node.Button` 등), 맵, 중첩 리스트, `std.arena`.
- **남은 제한:**
  - 제네릭 enum·레코드 인스턴스와 그 메서드, 함수 값, 맵, 중첩 리스트, `Id<T>`·`Pool<T>`, 힙 값 필드 쓰기, Week 91 C ABI와 Week 92 콜백의 LLVM 하강은 새 Week 95로 넘겼다. 배포 주차는 Week 96이 된다.
  - 여러 impl에 같은 이름의 메서드가 있거나 매개변수 모드가 다른 메서드는 Cranelift에 남는다. 구조체 variant 생성과 좁은 필드가 있는 레코드의 copy-on-write는 하강하지 않는다.
  - CI 단계는 로컬에서 Windows와 Linux(WSL)로만 확인했다. macOS 러너의 Homebrew LLVM과 Windows 러너의 `gcc`로 통과하는지는 CI 실행으로 확인해야 한다.

### [0.1.1] — Week 95: 함수 값·제네릭 enum·좁은 리스트와 C 호출·콜백의 LLVM 하강 (LLVM-1·2 일부, LLVM-4)

- **주요 구현:**
  - LLVM-1 함수 값. `value.__closure$f(…)`는 캡처를 워드와 `ValueKind`로 저장하는 `avocet_closure_new`로, 힙 캡처는 `dup`하고 해제 배치(`c`, 리스트는 `C`)의 해제 함수를 등록한다. 클로저 진입점은 대상 함수마다 만드는 어댑터(`avocet.closure.<함수>`)이며 Cranelift 클로저 ABI(클로저 워드 + 워드 인자)를 따른다. `value.__invoke`는 `avocet_closure_entry`로 간접 호출한다.
  - LLVM-1 제네릭 enum 인스턴스. variant 생성은 기대 타입의 타입 인자로 페이로드 타입을 치환하고, 자기 자신의 리스트를 담는 재귀(`Column([Node<M>])`)를 허용한다. 단위 variant는 타입 인자와 무관하게 태그만 담는다.
  - LLVM-1 좁은 스칼라 리스트. `[i8]`~`[i32]`·`[u8]`~`[u32]`·`[f32]`·`[bool]`의 스택 리터럴(원소 크기 stride), 원소 읽기, push(`avocet_list_push`), 해제(`avocet_list_drop`)를 하강한다. 네이티브 MIR은 좁은 정수 바인딩을 `i64`로 넓히므로 원소 읽기에서 원소 타입의 부호대로 확장하고, 넓히는 `avocet.cast`는 `signed` 속성으로 `sext`/`zext`를 고른다.
  - LLVM-2 연산. 박스 원소 리스트의 copy-on-write(`avocet_cow_list`)와 push, 네이티브 원소 쓰기의 범위 밖 인덱스 무시(Cranelift의 `avocet_list_set`과 같다. 증명된 인덱스는 인라인 저장 유지)를 하강한다.
  - C 호출과 콜백. `avocet.c_call`은 C 시그니처를 받아 스칼라를 C 타입으로 바꾸고(`signext`·`zeroext` 포함), 리스트를 고정한 채 원소 버퍼를 넘기며, 함수 값은 동기 트램펄린과 클로저, `ffi.Callback`은 보관 트램펄린과 핸들, `none`은 null로 넘긴다. 트램펄린과 replay 함수는 콜백 C 타입마다 LLVM으로 만든다. `ffi.callback`·`ffi.poll_callbacks`·`cb.release()`도 런타임 호출로 하강한다.
  - LLVM-4 요약. 빌드 요약에 LLVM이 전부 컴파일한 모듈 수 `llvm-modules=i/m`을 추가했다. 폴백 목록은 Week 95 테스트가 콜백 픽스처별로 고정한다.
  - CI의 LLVM 필수 단계에 Week 95 테스트를 추가했다.
- **대상:** `avocet-codegen-mlir` 네이티브 하강(`lower`, `llvm_lower`, `native_release`, `scf_memref_lower`), `avocet-cli` 빌드 요약, `tests/llvm_values/closures_lists.avo`, CI, 명세
- **완료 기준·검증:**
  - [Elm 수용 예제](../../../examples/elm)의 Release가 3/3 모듈, 22/22 함수를 LLVM으로 빌드하고 출력이 Debug와 같다(Week 94는 12/22). [픽스처](../../../tests/llvm_values/closures_lists.avo)는 15/15 함수가 LLVM이고 Debug와 출력이 같다. 콜백 픽스처는 `sync` 7/9, `retained` 6/6, `released` 3/3 함수가 LLVM이고, 해제 후 호출은 `E3022`로 끝난다([테스트](../../../crates/avocet-cli/tests/llvm_closures_and_c_calls_e2e.rs)).
  - Week 91~95 테스트가 WSL(Linux, clang 21)에서 `AVOCET_TEST_REQUIRE_NATIVE=1`, `AVOCET_TEST_REQUIRE_LLVM=1`로 통과한다.
  - Windows x86_64에서 `cargo nextest run --workspace` 496/496 통과. `cargo clippy --workspace --all-targets --all-features`와 `cargo fmt --check`가 깨끗하다.
  - `tests/ui/pass`에서 `main`이 있는 단일 파일 픽스처 41개 중 39개가 LLVM 함수를 포함해 빌드되고, 전체 함수 322개 중 260개(80.7%, Week 94는 221개)가 LLVM으로 컴파일된다. 39개 모두 출력과 종료 코드가 Debug와 같다. 전체 폴백은 Week 94와 같은 `remediation_r4_async_poll`(비동기)과 `std_env_io`다.
  - 혼합 빌드로 새로 드러난 차이를 고쳤다. LLVM 원소 쓰기가 범위 밖 인덱스에서 트랩하던 문제(Cranelift는 무시한다)와 좁은 원소 리스트를 일반 `avocet_drop`으로 해제해 버퍼가 새던 문제(3백만 회 반복 95 MB)다. `simd_benchmarks_e2e`는 SIMD 커널만 Cranelift에 남는 혼합 빌드를 허용하도록 고쳤다.
  - 누수는 반복 실행의 최대 작업 집합으로 확인했다. 클로저·제네릭 enum·좁은 리스트 push·함수 값 리스트를 3백만 회 반복한 프로그램이 Debug 5.2 MB, Release 5.7 MB에 머문다. 동기 콜백과 C 리스트 전달을 백만 회 반복해도 두 빌드 모두 5.9 MB다.
- **남은 제한:**
  - 구조체 값 전달과 `ffi.Ptr`·`ffi.View`·`ffi.PinGuard` 값은 Cranelift에 남는다. 사용자 결정에 따라 공통 값 배치 위의 백엔드 독립 C ABI 분류 계층으로 새 Week 96에서 다루며, 세 ABI 구현과 CI 검증 전까지 Cranelift 폴백을 유지한다. 맵, 중첩 리스트, `Id<T>`·`Pool<T>`, 힙 값 필드 쓰기, 계약 불변식, 제네릭 레코드 메서드도 Week 96으로 넘겼다. 배포 주차는 Week 97이 된다.
  - LLVM 함수의 `ffi.callback`은 해제 후 호출 트랩에 소스 위치를 담지 않는다(`trap_id=0`).
  - 보관 콜백을 만들 때마다 런타임의 트랩 표(`callback.rs`의 `traps`)에 항목이 남아 해제 후에도 줄지 않는다. Debug와 Release 모두 백만 회 생성에 약 58 MB로, Week 92부터 있던 런타임 동작이다.
  - CI는 이번 주차에 실행하지 않았다. 세 플랫폼 통과는 Week 96에서 확인한다.

### [0.1.1] — Week 96: 공통 C ABI 분류 계층과 구조체 값·`ffi.Ptr`의 LLVM 하강 (FFI-6, LLVM-2 일부)

- **주요 구현:**
  - 공통 C ABI 분류 계층. 사용자 결정에 따라 독립 크레이트 `avocet-abi`를 새로 만들었다. HIR·FFI·백엔드에 의존하지 않는 레이아웃 기술자(`ValueLayout`: 스칼라, 또는 오프셋별 멤버를 가진 집합체)와 분류 인터페이스 `classify(target, params, ret) -> CallPlan`을 정의한다. 결과는 인자마다 `Direct`·`Expand { pad, pieces }`·`Indirect`·`Memory`, 반환값은 `Void`·`Direct`·`Expand`·`Indirect`다. Windows x64, System V AMD64, AArch64 AAPCS64 규칙은 Week 91의 Cranelift 구현을 옮긴 것이며 이 크레이트에만 있다.
  - `avocet-ffi`의 `cabi` 모듈이 C 타입과 `c_layout` 구조체를 레이아웃 기술자로 바꾸고, `plan_c_call`이 분류 결과와 각 구조체의 C 오프셋(`CRecord`)을 함께 돌려준다.
  - Cranelift의 `jit_c_abi`는 공통 분류 결과를 Cranelift 타입과 `StructReturn`·`StructArgument` 인자로 바꾸는 어댑터만 남겼다. C 스칼라 타입 대응도 공통 함수(`c_scalar`)를 쓴다.
  - LLVM 하강. `avocet.c_call`이 구조체 정의와 Avocet 레코드 배치(필드 오프셋·크기)를 속성으로 받고, `llvm_lower`가 대상 triple로 `plan_c_call`을 호출해 그 결과만 IR로 내린다. 진입 블록의 버퍼에 필드를 복사하고, 조각은 스칼라 인자로, `Memory`는 `byval`, 큰 반환값은 `sret`, 레지스터 반환은 리터럴 구조체로 받아 새 레코드 박스로 옮긴다.
  - `ffi.Ptr<T>`와 `ffi.Ptr<T>?` 값(`none`은 null)과 C 레코드 값을 네이티브 Release가 다루는 워드로 허용하고, 포인터 반환과 `ffi.Ptr` 인자를 하강한다.
  - 혼합 빌드로 드러난 Week 94 결함을 고쳤다. LLVM 레코드 생성·필드 쓰기가 값의 폭(`i64`·`f64`)으로 좁은 필드를 써서 다음 필드를 덮어쓰고 `f32` 필드가 깨졌으며, 좁은 필드 읽기가 좁은 폭으로 남아 `u8`·`u32` 산술이 거짓 오버플로(`E3021`)를 냈다. 필드 값을 필드 타입으로 바꿔 쓰고, 읽을 때 필드의 부호대로 `i64`로 넓힌다. 좁은 정수 필드의 문자열 보간과 `f32`↔`f64` 변환도 하강한다.
  - CI의 LLVM 필수 단계에 Week 96 테스트를 추가했다.
- **대상:** 새 `avocet-abi`, `avocet-ffi`(`cabi`), `avocet-codegen-cranelift`(`jit_c_abi`, `jit_ffi`), `avocet-codegen-mlir`(`lower`, `llvm_lower`, `native_release`), `tests/llvm_values/narrow_records.avo`, CI, 명세
- **완료 기준·검증:**
  - [`tests/ffi_data` 구조체 픽스처](../../../tests/ffi_data/structs.avo)가 세 ABI에서 10/10 함수, 1/1 모듈을 LLVM으로 빌드하고 Debug와 출력이 같다. Windows x64는 Windows에서, System V AMD64는 WSL(Linux, clang 21)에서 실행했다. AArch64는 WSL에서 avocet과 런타임을 `aarch64-unknown-linux-gnu`로 교차 빌드한 뒤 `qemu-aarch64`에서 avocet을 실행해 빌드하고(`AVOCET_CC=aarch64-linux-gnu-gcc`) 결과를 `qemu-aarch64`로 실행했다([테스트](../../../crates/avocet-cli/tests/llvm_c_structs_e2e.rs)).
  - 두 백엔드가 같은 분류 결과를 쓰는지 단위 테스트로 확인한다. Cranelift(`jit_c_abi::tests::lowers_the_shared_classification`)는 세 ABI에서 공통 결과의 조각·패딩·포인터를 그대로 유지하는지, LLVM(`llvm_lower::c_abi_tests`)은 같은 결과에서 세 ABI의 선언 타입이 나오는지 검사한다. 규칙 자체는 `avocet-abi` 단위 테스트 6개가 검사한다.
  - [Elm 수용 예제](../../../examples/elm)의 Release가 Windows, WSL(Linux x86_64), AArch64(qemu)에서 3/3 모듈, 22/22 함수를 LLVM으로 빌드하고 Debug와 출력이 같다.
  - 콜백 픽스처 `sync`는 8/9 함수가 LLVM이다(Week 95는 7/9). `ffi.Ptr` 매개변수 함수가 LLVM으로 옮겨 가고 `ffi.View`를 쓰는 `print_word`만 남는다. Week 95 테스트의 폴백 목록을 이에 맞췄다.
  - Windows x86_64에서 `cargo nextest run --workspace` 505/505 통과. Week 90~96 테스트가 WSL에서 `AVOCET_TEST_REQUIRE_NATIVE=1`, `AVOCET_TEST_REQUIRE_LLVM=1`로 통과한다. `cargo clippy --workspace --all-targets --all-features`와 `cargo fmt --check`가 깨끗하다.
  - `tests/ui/pass`의 실행 픽스처 41개 중 39개가 LLVM 함수를 포함해 빌드되고, 함수 322개 중 260개가 LLVM이다(Week 95와 같다. 이 픽스처들에는 C 구조체 호출이 없다). 41개 모두 출력과 종료 코드가 Debug와 같다.
  - C 구조체 호출을 백만 회, 3백만 회 반복하면 Debug와 Release의 최대 RSS가 모두 241 MB, 710 MB로 같다. 아래 남은 제한의 기존 누수이며 LLVM 하강이 더한 것은 없다.
- **남은 제한:**
  - C 구조체 레코드(`c:<header>.<Name>`)는 참조 카운트 대상이 아니어서 구조체 리터럴과 C가 돌려준 구조체의 박스를 해제하지 않는다. 호출당 약 235바이트가 남으며 Week 91부터 Cranelift에도 있던 동작이다. 새 Week 97에서 고친다.
  - `ffi.View`·`ffi.PinGuard` 값과 `ffi.Ptr` 옵션의 `??`는 Cranelift에 남는다. Week 95에서 넘긴 LLVM-1·2 범위(맵, 중첩 리스트, `Id<T>`·`Pool<T>`, 힙 값 필드 쓰기, 계약 불변식, 구조체 variant, 제네릭 레코드 메서드)는 사용자가 정한 순서(C ABI 먼저)에 따라 새 Week 97로 넘겼다. 배포 주차는 Week 98이 된다.
  - LLVM Release는 `--target`으로 지정한 교차 타깃에서 여전히 Cranelift를 쓴다. AArch64 검증은 위처럼 AArch64 avocet을 qemu에서 실행해 호스트 빌드로 했다.
  - 사용자 결정에 따라 CI는 실행하지 않았고 Cranelift 폴백도 유지한다. 세 플랫폼 CI 통과를 확인한 뒤 폴백을 제거한다.

### [0.1.1] — Week 97: LLVM 나머지 하강과 C 구조체 레코드 해제 (LLVM-1·2, FFI-6)

- **주요 구현:**
  - C 구조체 레코드 해제. `c_layout` 구조체 레코드(`c:<header>.<Name>`)를 참조 카운트 대상으로 바꿔 구조체 리터럴과 C가 돌려준 구조체를 해제한다. 값으로 전달하는 구조체는 C로 복사할 뿐 고정하지 않는다. Cranelift 소유권 경로가 좁은 정수 필드가 있는 레코드와 구조체를 주고받는 C 호출을 받고, 트리 번역기와 값 변환 함수를 공유한다.
  - LLVM-2 힙 값 쓰기. 힙 필드와 리스트 원소에 대입할 때 밀려난 값을 해제하고, `make_unique`가 돌려준 값은 해제 없이 다시 쓴다. 레코드·튜플의 copy-on-write는 워드 배치로, 힙 필드 없는 레코드는 크기로(`avocet_cow_bytes`) 복사한다. 좁은 정수 필드는 필드 폭으로 쓰고 복합 대입은 범위를 검사한다.
  - LLVM-1 계약 불변식(제네릭 레코드 포함, `E3014`), 제네릭 타입 인스턴스와 트레이트 구현의 메서드, 구조체 variant와 함수 값을 담는 enum variant 생성.
  - LLVM-1 맵과 중첩 리스트. 맵 리터럴(`avocet_map_new`, Cranelift의 `value_kind`와 같은 슬롯 종류), `m.len`, 원소 쓰기와 copy-on-write(새 `avocet_cow_map`), 해제 배치 `H`를 하강한다. 중첩 리스트 리터럴과 문자열·워드 리스트의 리스트 해제(`N`·`M`)도 하강한다.
  - LLVM-1 `std.arena`. `Pool.new`·`with_capacity`와 `insert`·`get`·`set`·`remove`·`contains`·`len`·`is_empty`·`clear`를 Cranelift의 ArenaOp와 같은 의미로 하강하고, 풀은 해제 배치 `P`로 해제한다. `Id<T>`는 16바이트 슬롯·필드·리스트 원소의 `i128`이고, `id.index`·`id.generation`, `Id<T>?`의 `Some`·`??`·`== none`을 하강한다. Cranelift 경계에서는 Cranelift의 `i128` ABI(Windows x64는 `{ i64, i64 }`, 그 밖은 `i128`)로 어댑터·shim·함수 값을 맞춘다.
  - FFI 값. `ffi.c_str_view`, `View.len`·`to_owned`, `ffi.Ptr?`의 `??`, `ffi.pin`과 `PinGuard.release()`, `u64(...)` 변환과 `u64` C 인자를 하강한다.
  - 구조체 값 전달의 Cranelift 폴백 제거. 세 플랫폼 CI 통과를 확인한 뒤, 호스트 C ABI가 `avocet-abi`에 없을 때 함수를 Cranelift에 남기던 검사를 없앴다. LLVM은 대상 triple의 분류 결과로 구조체를 넘긴다.
  - CI의 LLVM 필수 단계에 Week 97 테스트를 추가했다(Weeks 90-97). Week 90~97 e2e 바이너리에 링크가 많은 다른 테스트와 같은 60초×3 시간 예산을 주었다.
- **대상:** `avocet-codegen-mlir`(`lower`, `llvm_lower`, `native_release`), `avocet-codegen-cranelift`(`jit`, `jit_ffi`, `jit_ownership`), `avocet-mir`, `avocet-rt`(`avocet_cow_map`), `tests/llvm_values`, `tests/ui/pass/record_field_widths.avo`, CI, `.config/nextest.toml`
- **완료 기준·검증:**
  - `tests/ui/pass`의 `main`이 있는 단일 파일 픽스처 42개 중 40개가 LLVM 함수를 포함해 빌드되고, 함수 325개 중 307개(94.5%, Week 96은 322개 중 260개)가 LLVM이다. 42개 모두 출력과 종료 코드가 Debug와 같다.
  - 남은 폴백 18개는 8개 픽스처의 비동기 함수(`remediation_r4_async_poll`, `remediation_r4_threads`), `str`의 `chars`·`split`·`lines`와 슬라이스, `std.path`·`time`·`fs`·`env`·`io`, 동적 값 메서드(`value.__fmt` 등)이며, [Week 97 테스트](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)가 함수와 원인을 고정한다. 넘긴 항목(`remediation_r2_arena` 7/7, `mvs` 20/20, `function_values_abi` 58/58, `function_values_storage` 12/12, 제네릭 구조체 6/6, `ffi_data` 리스트 9/9, 콜백 `sync` 9/9)의 폴백은 0건이다.
  - 같은 테스트가 풀·맵·중첩 리스트 픽스처의 Debug·Release 출력 일치와, Cranelift 함수와 LLVM 함수 사이에서 `Id<T>`·`Id<T>?`를 레지스터·스택·반환값·함수 값으로 주고받는 [프로그램](../../../tests/llvm_values/id_boundary.avo)을 검사한다. Windows x64와 Linux x86_64(WSL)에서 로컬로, macOS arm64는 CI로 확인했다.
  - C 구조체 호출을 백만 회 반복한 최대 RSS가 Week 96의 241 MB에서 약 7.6 MB로 줄었다. 힙 필드·리스트 원소 교체·중첩 리스트·맵(10만·100만 회)과 풀 생성·삭제 반복(10만·100만 회)은 Debug·Release 모두 약 8~9.5 MB에 머문다(WSL).
  - 세 플랫폼 CI(Windows, Ubuntu, macOS와 ASAN·LSAN, TSAN, MLIR, 교차 컴파일, 공개 예제, PostgreSQL)가 폴백 제거 전후 모두 통과했다. Windows x86_64에서 `cargo nextest run --workspace` 511/511 통과, `cargo clippy --workspace --all-targets --all-features`와 `cargo fmt --check`가 깨끗하다.
  - 혼합 빌드로 드러난 기존 결함을 고쳤다. `f32` 필드에 반올림하지 않은 리터럴을 쓰거나 좁은 필드의 복합 대입이 이웃 필드를 덮어쓰던 문제, `Id<T>?` 필드의 `none`이 8바이트만 써서 상위 워드가 남던 문제, Cranelift가 `Id<T>?` 매개변수에 `none`을 넘길 때 검증에 실패하던 문제다. 첫 CI에서 `[Id<T>]` 리스트 버퍼와 재사용한 레코드의 힙 필드를 LLVM이 해제하지 않던 누수(ASAN 탐침 22 MB)를 찾아 고쳤다. 풀에서 꺼낸 값을 읽는 동안 FBIP가 그 레코드를 재사용하던 use-after-free(Linux에서 Debug·Release 모두 중단)도 고쳤다.
- **남은 제한:**
  - 위의 18개 함수는 Cranelift에 남는다. 비동기 함수의 LLVM 하강과 `str` 반복·분할, `std` 시스템 모듈은 0.1.1 범위 밖이다.
  - CI의 Week 97 검증은 별도 브랜치에 CI 트리거를 더해 실행했다. CI는 `main` push와 PR에서만 실행된다.

### [0.1.1] — Week 98: `v0.1.1` 통합과 배포

- **주요 구현:**
  - 다른 모듈 enum의 구조체 variant. 자기 enum을 선언한 모듈에서 다른 모듈 enum의 구조체 variant를 만들거나 매칭하면 Cranelift가 그 모듈의 `EnumId`로 필드 위치를 찾아 필드를 버리던 결함을 고쳤다. enum은 이름으로 먼저 찾고, 필드를 찾지 못하면 조용히 넘어가지 않고 오류를 낸다. [재현 예제](../../../tests/enum/main.avo)를 `remediation_r3_modules_e2e`가 `run`·Debug·Release로 검사한다.
  - 영문·한국어 압축 명세를 `v0.4.15`로 올렸다. 0.1.1에서 추가한 함수 값, 제네릭 추론, `[native]`, C FFI 절을 담는다.
  - `CHANGELOG.md`의 `[0.1.1]` 절에 배포 날짜를 적고 [릴리스 게이트 보고서](../../reports/release-validation/v0.1.1-release-gate.md)를 남겼다.
- **대상:** `avocet-codegen-cranelift`(`jit`), `tests/enum`, `docs/spec`, `docs/reports`, `CHANGELOG.md`, `README.md`
- **완료 기준·검증:**
  - 릴리스 게이트 7개를 모두 통과했다. 항목별 근거는 [보고서](../../reports/release-validation/v0.1.1-release-gate.md)에 있다.
  - 0.1.0 회귀 비교. 0.1.0의 `tests/ui/pass` 195개 파일의 `check` 결과와 실행 픽스처 35개의 Debug·Release 출력·종료 코드가 0.1.0 릴리스 바이너리와 같다. 현재 실행 픽스처 42개 중 다른 4개는 새 기능 픽스처 3개와 0.1.0이 중단하던 `implicit_optional`(P13)이다.
  - CPU 벤치마크를 0.1.0, 0.1.1 Cranelift, 0.1.1 LLVM Release로 다시 측정했다(LLVM-4). LLVM Release는 0.1.0 대비 `cow_loop` 59%, `tree_update` 54%, `sort_bench` 41%, `parser_scan` 33% 짧고, 세 실행 파일의 출력이 같다.
  - 세 플랫폼 CI가 Week 98 변경을 포함한 `develop`에서 통과했다. Windows x86_64에서 `cargo nextest run --workspace` 513/513 통과, `cargo clippy --workspace --all-targets --all-features`와 `cargo fmt --check`가 깨끗하다.
- **남은 제한:**
  - 0.1.1 Cranelift Release의 `sort_bench`가 0.1.0보다 약 11% 느리다. Release의 기본 경로는 LLVM이며, 원인은 다음 릴리스에서 확인한다.
  - 개발 트리의 링커는 수정 시각이 최신인 `libavocet_rt`를 고르므로, 디버그 런타임이 더 최신이면 Release 실행 파일이 디버그 런타임과 링크된다. 벤치마크는 `AVOCET_RT_DIR`로 런타임을 지정해야 한다.

---

#### Week 54 검증과 CoW 측정

- [엄격 검사 회귀](../../../crates/avocet-cli/tests/language_ui_fixtures_and_native_values_e2e.rs)는 실행 가능한 픽스처와 목록에 기록한 예외를 대조한다. [작업 공간 탐침](../../../tests/workspaces/remediation_r2_modules/app/src/main.avo)은 모듈 간 인자와 수신자의 마지막 참조 이전을 검사한다. Debug·Release 및 ASAN 런타임으로 링크한 실행 파일의 출력은 `15890000`이었다.
- [CoW 탐침](../../../tests/benchmarks/cpu/cow_loop.avo)은 단독 소유 리스트 원소를 3천만 회 갱신한다. Windows x86_64, Core Ultra 9 285K, `4567004` 작업 트리에서 REL-5 적용 전후 Release 실행 파일을 번갈아 11회씩 실행했다. 루프 본문의 `make_unique`는 1개에서 0개로 줄었고 양쪽 출력은 `30000000`이었다. 실행 시간 중앙값은 304.46 ms와 313.05 ms였고 측정 범위가 겹쳤다. 이 결과로 실행 시간 개선을 확인할 수는 없었다.

---

#### Week 69 패키지 모듈

- 진입 파일과 `[package].exports`에 명시된 파일에서 시작해 같은 패키지의 `use`를 해석한다. 기존 진입 모듈은 패키지 이름으로 가져올 수 있고, 외부 패키지에서 가져올 수 있는 하위 모듈은 공개 목록으로 제한한다. [한국어 명세](../../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위)
- `use pricing.amounts`의 첫 이름이 의존 패키지와 일치하면 `pricing`의 공개 목록에서만 `amounts`를 해석한다. 로컬 `pricing/amounts.avo`가 있어도 비공개 모듈과 존재하지 않는 모듈은 각각의 이유를 진단한다. 의존 패키지 이름이 일치하지 않는 경우에는 로컬 파일을 가져올 수 있음을 검증한다.
- 앱과 라이브러리를 각각 여러 `.avo` 파일로 나눈 예제로 `check`, `run`, `test`, 네이티브 Debug·Release `build`를 검증한다. 진입 파일에서 참조하지 않는 공개 모듈도 외부에서 가져올 수 있고, 공개 목록을 생략한 기존 패키지의 진입 모듈을 계속 사용할 수 있어야 한다. LSP와 MCP에서도 같은 import 대상과 접근 결과를 확인한다.

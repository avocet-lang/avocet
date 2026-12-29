# 0.1.0 주간 일정 및 기록

## Objective

Week 1–84의 개발 범위와 결과를 제품 버전 `v0.1.0`의 주간 기록으로 통합한다. 각 주차의 완료 기준과 검증 상태는 아래 기록을 따르며, 미완료 판정은 그대로 보존한다.

원본 기록에서 사용하던 `0.0.<week>`는 내부 식별자였다. 이 문서에서는 제품 버전과 맞춰 `0.1.0-w<week>`로 표기한다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [v0.1.0 릴리스 범위](releases/v0.1.0.md)
- [Week 83 RC 게이트](../reports/release-validation/v0.1.0-week83-rc-gate.md) · [Week 84 배포 준비](../reports/release-validation/v0.1.0-week84-rc-release-readiness.md)
- [공통 릴리스 기준](../quality/release-criteria.md)

## Tasks

### 0.1.0-w1 - Week 1: 기반 구축 & 핵심 프론트엔드

- **주요 구현:**
  - [x] Cargo Workspace·CI(`cargo-nextest`, `insta`, `sccache`) 셋업
  - [x] `avocet-diag`: AI-JSON v1.0 스키마, `Span`, `E1xxx` 정의
  - [x] `avocet-lexer`/`parser`: `fn`, `let`/`mut`, `if`, `return`, `requires`/`ensures`, `test`, `assert` 구현
- **대상:** `Cargo.toml`, `avocet-diag`, `avocet-lexer`, `avocet-parser`
- [x] **완료 기준·검증:** `bank_ok.avo` 등 20개 UI 테스트 파일 파싱 통과, 문법 오류 시 패닉 없이 `E1xxx` AI-JSON 출력

### 0.1.0-w2 - Week 2: 정적 분석 & MVS 배타적 접근

- **주요 구현:**
  - [x] `avocet-hir`: 심볼 테이블, 함수 경계 타입 검사, 지역 변수 타입 추론
  - [x] `avocet-mir`: 배타적 가변 접근(`E2041`)·불변 변수 수정(`E2042`) 검사
  - [x] `avocet-diag`: `E2041`/`E2042` AST 자동 수정 패치(`edits`) 생성
- **대상:** `avocet-hir`, `avocet-mir`, `avocet-diag`, `tests/ui`
- [x] **완료 기준·검증:** `transfer(acc, acc, 300)`에서 `primary`+`conflict` 스팬 및 `.clone()` 패치 정확 출력, 스냅샷 100% 통과

### 0.1.0-w3 - Week 3: Cranelift JIT 실행 & 계약 검증

- **주요 구현:**
  - [x] `avocet-codegen-cranelift`: 정수·불리언·조건문·함수 호출·`mut` 포인터 전달 JIT
  - [x] `requires`/`old(...)`/`ensures` 런타임 단언 코드 생성
  - [x] `avocet-cli`: `avocet check`, `avocet test` 명령 연결
- **대상:** `avocet-codegen-cranelift`, `avocet-cli`
- [x] **완료 기준·검증:** `avocet test bank_ok.avo` 50ms 이내 JIT 통과, 계약 위반 시 `E3012`/`E3013` AI-JSON 출력

### 0.1.0-w4 - Week 4: 내장 MCP 서버 & AI 루프 실증

- **주요 구현:**
  - [x] `salsa` 기반 메모리 내 가상 버퍼 검증 파이프라인 연결
  - [x] `avocet-mcp`: stdio 전송, `avocet_check`, `avocet_apply_patch`, `avocet_run_tests`, `avocet://spec/compact` (`include_str!`) 구현
  - [x] Cursor / Claude Code 연동 실전 바이브 코딩 검증
- **대상:** `avocet-mcp`, `avocet-cli`
- [x] **완료 기준·검증:** MCP 자가 치유 루프 2회 이내 완주, 가상 버퍼 검사 10ms 미만 달성

### 0.1.0-w5 - Week 5: Phase 0 프로토타입 회귀 대조 & 확장

- **주요 구현:**
  - [x] `tools/proto-py/avocet_proto.py` 배치 및 Rust 컴파일러 출력과 자동 회귀 비교 스크립트 작성
  - [x] `const` 컴파일 타임 상수, 부동소수(`f32`/`f64`), 명시적 형변환(`f64(x)`), 문자열 리터럴/보간 지원 추가
- **대상:** `tools/proto-py`, `avocet-lexer`, `avocet-parser`, `avocet-hir`
- [x] **완료 기준·검증:** Python 프로토타입 3대 데모 및 신규 상수·형변환 UI 테스트 40건 통과

### 0.1.0-w6 - Week 6: `v0.1.0-alpha.1` 안정화 및 배포

- **주요 구현:**
  - [x] 금지 패턴(`;`, `::`, `&&`, `\|\|`,`!`,`null`) 전용`E1xxx` 진단 및 패치 보강
  - [x] 크로스 플랫폼 CI 바이너리 패키징 및 `v0.1.0-alpha.1` 태그 발행
- **대상:** 전체 워크스페이스, `docs/spec`
- [x] **완료 기준·검증:** CI 그린, `v0.1.0-alpha.1` 바이너리·`avocet-spec.md`·릴리스 노트 배포 완료

### 0.1.0-w7 - Week 7: 구조체·불변식·열거형 프론트엔드

- **주요 구현:**
  - [x] `struct` 필드 기본값 및 `invariant` 절 파싱·AST/HIR 모델링
  - [x] `enum`(튜플형/구조체형 베리언트), `StructLit`, 필드 접근(`.`) 구현
- **대상:** `avocet-parser`, `avocet-hir`
- [x] **완료 기준·검증:** `Temperature`/`ConfigError` 스펙 예제 파싱 및 HIR 검증 통과

### 0.1.0-w8 - Week 8: 트레이트·구현·제네릭 & 모듈 경로

- **주요 구현:**
  - [x] `trait`, `impl [Path for] Type`, 제네릭 파라미터(`<T>`)·인자 파싱
  - [x] `use Path [as IDENT]` 모듈 임포트 및 `.` 경로 해석 체계 구축
- **대상:** `avocet-parser`, `avocet-hir`
- [x] **완료 기준·검증:** 멀티 파일 모듈 임포트 및 `Printable for Temperature` 해석 통과

### 0.1.0-w9 - Week 9: 컬렉션·Optional/Result·연산자

- **주요 구현:**
  - [x] `[T]` 리스트, `{K: V}` 맵, `(A, B)` 튜플, `T?` 축약 문법, 람다(`\|x\| ...`) 구현
  - [x] `?` 전파, `??` 기본값, `match` 표현식·패턴 가드(`if`) 파싱
- **대상:** `avocet-lexer`, `avocet-parser`, `avocet-hir`
- [x] **완료 기준·검증:** `load_config` 에러 전파 및 컬렉션 리터럴 예제 파싱·HIR 변환 통과

### 0.1.0-w10 - Week 10: 제어 흐름·`defer`·비동기 구문

- **주요 구현:**
  - [x] `while`, `for ... in ...`, `defer` 구문 및 `async fn`/`await` 구문 파싱
  - [x] 구문 오류 다중 복구(Error Recovery) 고도화 및 동기화 토큰 테이블 완성
- **대상:** `avocet-parser`, `avocet-diag`
- [x] **완료 기준·검증:** 깨진 `.avo` 파일 30종에서 패닉 0건, 다중 `E1xxx` 진단 스냅샷 통과

### 0.1.0-w11 - Week 11: 정규 포매터(`avocet fmt`) & 퍼징

- **주요 구현:**
  - [x] AST 기반 멱등 포매터(`avocet fmt`) 구현
  - [x] `proptest` 기반 렉서·파서 랜덤 입력 퍼징 테스트 CI 통합
- **대상:** `avocet-cli`, `avocet-parser`, `tests/ui`
- [x] **완료 기준·검증:** `fmt(fmt(src)) == fmt(src)` 100% 만족, 퍼징 10만 케이스 크래시 0건

### 0.1.0-w12 - Week 12: `v0.1.0-alpha.2` RFC 동결 및 배포

- **주요 구현:**
  - [x] RFC-0001~0005 및 EBNF 문법 1차 동결(Phase 1 종료 리뷰)
  - [x] `avocet-spec.md` 동기화 및 `v0.1.0-alpha.2` 릴리스 배포
- **대상:** `docs/rfcs`, `docs/spec`, 전체
- [x] **완료 기준·검증:** UI 테스트 100+건 통과, `v0.1.0-alpha.2` 태그 및 릴리스 아티팩트 배포

### 0.1.0-w13 - Week 13: 정적 타입 체커 코어

- **주요 구현:**
  - [x] 제약 기반 타입 추론(양방향 타입 검사), 암묵적 숫자 형변환 금지(`E4xxx`)
  - [x] `Option<T>`/`Result<T, E>`와 `?`/`??` 타입 규칙 검증
- **대상:** `avocet-hir`, `avocet-diag`
- [x] **완료 기준·검증:** 타입 불일치 시 정확한 기대/실제 타입과 변환 패치 AI-JSON 출력

### 0.1.0-w14 - Week 14: 제네릭·트레잇 해석 & `match` 완전성

- **주요 구현:**
  - [x] 제네릭 타입 인자 추론 및 트레잇 바운드 검사
  - [x] `enum`/패턴 `match` 완전성 검사(Exhaustiveness & Reachability)
- **대상:** `avocet-hir`, `avocet-diag`
- [x] **완료 기준·검증:** 누락된 `enum` 분기 자동 생성 패치(`safe_auto_apply`) 스냅샷 통과

### 0.1.0-w15 - Week 15: HIR → MIR 하강 & `defer`/계약 통합

- **주요 구현:**
  - [x] 제어 흐름 그래프(CFG) 기반 MIR 빌더 구축
  - [x] `defer` LIFO 해제 경로(정상 반환 및 `?` 조기 반환 포함) 및 `invariant` 삽입
- **대상:** `avocet-mir`
- [x] **완료 기준·검증:** 모든 분기에서 `defer` 및 `invariant` 검증 MIR 그래프 덤프 스냅샷 통과

### 0.1.0-w16 - Week 16: MVS 2급 참조 규칙 & Aliasing 고도화

- **주요 구현:**
  - [x] 구조체 필드·반환값에 참조 저장/탈출 원천 차단 검사
  - [x] 필드 단위·배열 인덱스 경로 기반 정밀 배타적 가변 접근(`E2041`) 확장
- **대상:** `avocet-mir`, `avocet-diag`
- [x] **완료 기준·검증:** 복합 구조체 Aliasing 테스트 25건 100% 정확 탐지

### 0.1.0-w17 - Week 17: `avocet-rt` 64비트 객체 헤더 & 힙 할당기

- **주요 구현:**
  - [x] 8바이트 단일 헤더(`ref_count` 60b, `kind` 2b, `flags` 2b) 레이아웃 구현
  - [x] 스레드 로컬 비원자적 RC(`kind=00`) 및 정적 상수(`kind=10`) 경로 구현
- **대상:** `runtime/avocet-rt`
- [x] **완료 기준·검증:** 단위 테스트에서 비원자적 `dup`/`drop` 및 헤더 비트 조작 100% 통과

### 0.1.0-w18 - Week 18: Perceus 정확 수명 분석 & 빌림 추론

- **주요 구현:**
  - [x] 마지막 사용 직후 `drop` 삽입(Exact Liveness) MIR 패스 구현
  - [x] 읽기 전용 매개변수 기본 빌림(Borrowing Inference) 및 탈출 지점 `dup` 삽입
- **대상:** `avocet-mir`
- [x] **완료 기준·검증:** 읽기 전용 함수 호출 시 생성되는 RC 명령 수 0건 확인

### 0.1.0-w19 - Week 19: Perceus 재사용 분석(FBIP) & RC 상쇄

- **주요 구현:**
  - [x] `drop_reuse(old)` + `alloc_at(token, T)` 매칭 및 제자리 덮어쓰기(Fast Path) / CoW(Slow Path) 생성
  - [x] 연속 `dup`/`drop` 소거(RC Elision) 패스 구현
- **대상:** `avocet-mir`
- [x] **완료 기준·검증:** `increment_head(Node)` 예제에서 `rc==1` 시 `malloc`/`free` 0회 검증

### 0.1.0-w20 - Week 20: 탈출 분석(스택 승격) & 지연 해제

- **주요 구현:**
  - [x] 비탈출 로컬 구조체·소형 배열 스택 승격(Escape Analysis) 패스
  - [x] `avocet-rt` 스레드 로컬 프리리스트 기반 지연 해제(Deferred Drop) 구현
- **대상:** `avocet-mir`, `runtime/avocet-rt`
- [x] **완료 기준·검증:** 깊이 100만 연결 리스트 해제 시 스택 오버플로 0건, 스택 승격 시 RC 0건

### 0.1.0-w21 - Week 21: Cranelift 백엔드 Perceus·컬렉션 연동

- **주요 구현:**
  - [x] Cranelift 코드 생성기에 구조체·열거형·슬라이스·문자열·`avocet-rt` 호출 연결
  - [x] 제네릭 단형화 파이프라인 연동
- **대상:** `avocet-codegen-cranelift`, `runtime/avocet-rt`
- [x] **완료 기준·검증:** 복합 예제(`Temperature`, `Node` FBIP, `load_config`) 네이티브 실행 통과

### 0.1.0-w22 - Week 22: `v0.1.0-alpha.3` 메모리 안정화 및 배포

- **주요 구현:**
  - [x] ASAN/LSAN 기반 메모리 누수·UAF 전수 감사
  - [x] Perceus 성능 프로파일링 리포트 작성 및 `v0.1.0-alpha.3` 배포
- **대상:** `avocet-mir`, `avocet-rt`, `tests`
- [x] **완료 기준·검증:** 메모리 누수 0건, UI 테스트 200+건 통과, `v0.1.0-alpha.3` 태그 발행

### 0.1.0-w23 - Week 23: Cranelift AOT 오브젝트 & 링커 통합

- **주요 구현:**
  - [x] `cranelift-object` 기반 `.o` 오브젝트 생성 및 `avocet-rt` 정적 링크
  - [x] `avocet build` / `avocet run` 독립 네이티브 바이너리 출력
- **대상:** `avocet-codegen-cranelift`, `avocet-cli`
- [x] **완료 기준·검증:** Linux/macOS/Windows에서 독립 실행 파일 생성 및 실행 통과

### 0.1.0-w24 - Week 24: 증분 컴파일 캐시(`salsa`) 최적화

- **주요 구현:**
  - [x] 파일/모듈 단위 `salsa` 쿼리 세분화 및 변경 함수 단위 재컴파일
  - [x] 1만 줄 합성 프로젝트 증분 빌드 벤치마크 구축
- **대상:** `avocet-hir`, `avocet-mir`, `tests/benchmarks`
- [x] **완료 기준·검증:** 1만 줄 기준 단일 함수 수정 증분 빌드 100ms 미만 달성

### 0.1.0-w25 - Week 25: `async`/`await` 상태 머신 & `task.scope`

- **주요 구현:**
  - [x] `async fn` 코루틴 상태 머신 하강 및 `task.scope` 구조적 동시성 스케줄러 구현
  - [x] 스코프 탈출 고아 태스크 컴파일 타임 차단 및 취소 전파
- **대상:** `avocet-mir`, `runtime/avocet-rt`
- [x] **완료 기준·검증:** `fetch_pair`·`timeout` 병렬 테스트 및 취소 시 `defer` 정리 통과

### 0.1.0-w26 - Week 26: 멀티스레드 원자적 RC 자동 승격

- **주요 구현:**
  - [x] `s.spawn` 경계 통과 객체 트리의 헤더 `kind` 비트 `00 → 01`(원자적) 승격 함수 생성
  - [x] `std.arena.Pool<T>` / `Id<T>` 순환 자료구조 프로토타입 구현
- **대상:** `avocet-mir`, `runtime/avocet-rt`, `stdlib`
- [x] **완료 기준·검증:** TSAN 활성화 멀티스레드 스트레스 테스트 데이터 레이스 0건

### 0.1.0-w27 - Week 27: `avocet-codegen-mlir` 활성화 & `avocet` 다이얼렉트

- **주요 구현:**
  - [x] MLIR 텍스트 방출 및 외부 `mlir-opt` 검증 경로
  - [x] 전용 `avocet` MLIR 다이얼렉트(`avocet.dup`, `drop_reuse`, `alloc_at`, `assume`, `assert`) 정의
- **대상:** `avocet-codegen-mlir`, `Cargo.toml`
- [x] **완료 기준·검증:** MIR → `avocet` MLIR 텍스트 IR 방출 및 `mlir-opt` 검증 통과

### 0.1.0-w28 - Week 28: MLIR 계약 기반 최적화 & `scf`/`memref` 하강

- **주요 구현:**
  - [x] `avocet.assume` 범위 전파를 통한 배열 경계 검사 제거 패스
  - [x] `avocet` 다이얼렉트 → `scf` + `memref` + `arith` 점진적 하강
- **대상:** `avocet-codegen-mlir`
- [x] **완료 기준·검증:** 계약 조건이 있는 루프에서 경계 검사 분기 100% 제거 확인

### 0.1.0-w29 - Week 29: MLIR → LLVM IR & `noalias` 네이티브 방출

- **주요 구현:**
  - [x] MVS 규칙 기반 함수 매개변수 `noalias` 속성 자동 부여
  - [x] `memref`/`scf` → `llvm` 다이얼렉트 → LLVM `-O3` 오브젝트 방출(`avocet build --release`)
- **대상:** `avocet-codegen-mlir`, `avocet-cli`
- [x] **완료 기준·검증:** Release 모드 네이티브 바이너리 생성 및 전 기능 테스트 통과

### 0.1.0-w30 - Week 30: 패키지 매니저(`avocet pkg`) & 매니페스트 초안

- **주요 구현:**
  - [x] `Avocet.toml` 프로젝트 매니페스트 및 잠금 파일(`Avocet.lock`) 스키마 구현
  - [x] 로컬/Git 의존성 해석 및 워크스페이스 빌드 연결
- **대상:** `avocet-cli`
- [x] **완료 기준·검증:** 멀티 패키지 프로젝트 `avocet build` / `avocet test` 정상 동작

### 0.1.0-w31 - Week 31: Phase 2 성능 벤치마크 & 튜닝

- **주요 구현:**
  - [x] C(`-O3`)/Rust 대비 CPU 핵심 벤치마크(정렬, 트리 갱신, 수치 루프, 파싱) 측정
  - [x] 핫 루프 인라이닝·스택 승격·FBIP 비율 튜닝
- **대상:** `tests/benchmarks`, `avocet-mir`, `avocet-codegen-mlir`
- [x] **완료 기준·검증:** 핵심 CPU 벤치마크 C(`-O3`) 대비 90~100% 수준 달성

### 0.1.0-w32 - Week 32: `v0.1.0-beta.1` 안정화 및 배포

- **주요 구현:**
  - [x] Phase 2 종료 QA, 크로스 플랫폼 Release 빌드 패키징
  - [x] `v0.1.0-beta.1` 태그 발행 및 벤치마크 리포트 공개
- **대상:** 전체 워크스페이스
- [x] **완료 기준·검증:** 모든 Debug/Release 테스트 및 성능 KPI 통과, `v0.1.0-beta.1` 배포

### 0.1.0-w33 - Week 33: MCP 심볼 조회 & 컨텍스트 슬라이싱

- **주요 구현:**
  - [x] `avocet_query_symbol`(시그니처·계약·불변식·용례 반환) 구현
  - [x] `avocet_slice_context`(호출 그래프 기반 최소 의존성 토큰 예산 추출) 구현
- **대상:** `avocet-mcp`, `avocet-hir`
- [x] **완료 기준·검증:** 대형 프로젝트에서 토큰 예산 내 의존성 추출 및 10ms 미만 응답

### 0.1.0-w34 - Week 34: MCP 리소스·가드레일 & Streamable HTTP

- **주요 구현:**
  - [x] `avocet://project/api-index`, `avocet://diagnostics/live` 리소스 구현
  - [x] 동일 오류 2회 반복 `escalation_recommended: true` 및 계약 약화 금지 `W9001` 구현
  - [x] 원격 에이전트용 Streamable HTTP 전송 추가
- **대상:** `avocet-mcp`, `avocet-diag`
- [x] **완료 기준·검증:** 가드레일 시나리오(반복 오류, `requires` 삭제 시도) 100% 차단 검증

### 0.1.0-w35 - Week 35: `avocet-lsp` 코어 구현

- **주요 구현:**
  - [x] `salsa` 캐시 공유 기반 진단, 호버(타입·계약), 정의 이동, 자동완성 구현
  - [x] AI-JSON 패치 기반 LSP Code Action(Quick Fix) 및 인라인 `test` CodeLens 연동
- **대상:** `avocet-lsp`, `avocet-cli`
- [x] **완료 기준·검증:** LSP 프로토콜 통합 테스트 스위트 100% 통과

### 0.1.0-w36 - Week 36: VS Code / Cursor IDE 확장 구축

- **주요 구현:**
  - [x] `.avo` TextMate 문법 하이라이팅, `avocet lsp`/`avocet mcp` 자동 연결 확장 제작
  - [x] AI 자가 치유율 벤치마크(30개 코딩 과제) 1차 측정
- **대상:** `tools/`, `tests/benchmarks`
- [x] **완료 기준·검증:** VS Code·Cursor에서 `.avo` 편집·진단·테스트 실행 정상 동작

### 0.1.0-w37 - Week 37: MLIR `linalg` → `affine` → `vector` SIMD

- **주요 구현:**
  - [x] `std.par` (`map`, `zip_map`, `reduce`) → `avocet.par_map` → `linalg.generic` 하강
  - [x] One-Shot Bufferization 및 `vector` 다이얼렉트(AVX-512, ARM NEON, RVV) 자동 벡터화
- **대상:** `avocet-codegen-mlir`, `stdlib`
- [x] **완료 기준·검증:** `scale_add` 등 수치 루프에서 수동 C SIMD 코드와 동등 처리량 달성

### 0.1.0-w38 - Week 38: WebAssembly (`wasm32-wasip2`) 백엔드

- **주요 구현:**
  - [x] 단일 스레드 비원자적 RC 고정 WASM 하강 경로 구축
  - [x] `pub struct`/`enum`/`fn` → WASI Component Model **WIT** 자동 생성
- **대상:** `avocet-codegen-mlir`, `avocet-cli`
- [x] **완료 기준·검증:** Avocet WASM 컴포넌트를 JS(Node) 및 Python(wasmtime) 호스트에서 무래퍼 호출 성공

### 0.1.0-w39 - Week 39: ARM64 & RISC-V 크로스 컴파일

- **주요 구현:**
  - [x] `--target=aarch64-*`, `--target=riscv64-*` 크로스 컴파일 매트릭스 구성
  - [x] QEMU/ARM64 러너 기반 CI 테스트 자동화
- **대상:** `avocet-codegen-mlir`, `runtime/avocet-rt`
- [x] **완료 기준·검증:** x86_64, ARM64, RISC-V, WASM 4개 타깃 교차 테스트 통과

### 0.1.0-w40 - Week 40: `v0.1.0-beta.2` 안정화 및 배포

- **주요 구현:**
  - [x] MCP/LSP 지연 시간·메모리 점유율 회귀 점검
  - [x] `v0.1.0-beta.2` 릴리스 및 VS Code 확장 프리뷰 배포
- **대상:** 전체 워크스페이스
- [x] **완료 기준·검증:** MCP <10ms, 4대 타깃 CI 통과, `v0.1.0-beta.2` 배포 완료

### 0.1.0-w41 - Week 41: 메모리 Pinning 4대 규칙 & FFI 진단

- **주요 구현:**
  - [x] `flags.pinned = 1` 스코프 자동 Pinning, 재진입 콜백 시 강제 CoW, `ffi.PinGuard<T>` 구현
  - [x] `ffi.View<T>` 탈출 금지(`E6010`), C 포인터 Null 미검증(`E6022`), `defer` 누락(`W6030`) 진단 및 패치
- **대상:** `avocet-mir`, `avocet-ffi`, `runtime/avocet-rt`
- [x] **완료 기준·검증:** Pinning 4대 규칙 및 `E6010`/`E6022`/`W6030` 스냅샷 테스트 100% 통과

### 0.1.0-w42 - Week 42: C FFI (`use c`) 헤더 직접 임포트

- **주요 구현:**
  - [x] `libclang` 기반 `.h` 헤더 파서 및 `c_layout` 구조체·함수 시그니처 AST 투영
  - [x] `ffi { ... }` 블록, 정적/스택 NUL 문자열 최적화, MCP `avocet_query_symbol("c:...")` 연동
- **대상:** `avocet-ffi`, `avocet-mcp`
- [x] **완료 기준·검증:** `use c "sqlite3.h"` 예제(버전 조회·쿼리 실행) 무래퍼 빌드·실행 통과

### 0.1.0-w43 - Week 43: Python FFI (`use py`) & PEP 3118

- **주요 구현:**
  - [x] `.pyi` 스텁 파서 및 CPython C-API(`PyObject_Vectorcall`) 프로세스 내 직결
  - [x] `AvocetPyBuffer` PEP 3118 제로 카피, `PyError` 자동 변환, GIL/Free-Threaded(3.13+) 대응
- **대상:** `avocet-ffi`, `avocet-mcp`, `runtime/avocet-rt`
- [x] **완료 기준·검증:** `normalize_with_python` NumPy 제로 카피 예제 및 `py:` 심볼 조회 통과

### 0.1.0-w44 - Week 44: GPU 커널 아웃라이닝 & 안전 서브셋

- **주요 구현:**
  - [x] MLIR `gpu.module` 아웃라이닝 및 커널 내 동적 힙 RC/문자열 금지 정적 검증(`E5010`)
  - [x] `gpu → nvvm → PTX/CUBIN` 및 `gpu → spirv` (Vulkan/WebGPU/MSL) 이중 코드 생성
- **대상:** `avocet-codegen-mlir`, `avocet-diag`
- [x] **완료 기준·검증:** `scale_add` 단일 코드에서 PTX·SPIR-V 바이너리 생성 및 `E5010` 스냅샷 통과

### 0.1.0-w45 - Week 45: `avocet-hal` Fat Binary & 드라이버 프로빙

- **주요 구현:**
  - [x] `.avocet_hal_manifest`, `.avocet_kern_ptx`/`.spv`/`.msl` 섹션 패키징
  - [x] `dlopen`/`LoadLibrary` 무의존 로딩, `HalBackendVTable` 8개 함수 인터페이스 구현
- **대상:** `runtime/avocet-hal`, `avocet-codegen-mlir`
- [x] **완료 기준·검증:** GPU 드라이버 미설치 CPU 서버에서 크래시 없이 CPU SIMD로 정상 실행

### 0.1.0-w46 - Week 46: `HalBuffer` 상태 머신 & 비용 기반 라우팅

- **주요 구현:**
  - [x] `HostOnly`/`DeviceOnly`/`Synced`/`Unified(UMA)` 상태 전이 및 VRAM 슬랩 풀(GPU FBIP) 구현
  - [x] 임계치(이산 64KB / UMA 16KB) 기반 자동 라우팅, OOM 시 CPU 폴백(`--strict-gpu` 지원)
- **대상:** `runtime/avocet-hal`
- [x] **완료 기준·검증:** CUDA·Vulkan·Metal·CPU 폴백 통합 시나리오 및 GPU FBIP 재사용 검증

### 0.1.0-w47 - Week 47: DLPack GPU 텐서 & HAL 관측 가능성

- **주요 구현:**
  - [x] `HalBuffer` ↔ PyTorch/JAX `DLManagedTensor` GPU 제로 카피 연동
  - [x] `AVOCET_HAL_TRACE=1` JSON 트레이스 및 MCP `avocet_profile_hal` 병목 진단 패치 구현
- **대상:** `avocet-ffi`, `runtime/avocet-hal`, `avocet-mcp`
- [x] **완료 기준·검증:** `run_torch_layer` DLPack 제로 카피 통과, D2H 핑퐁 자동 탐지 패치 확인

### 0.1.0-w48 - Week 48: `v0.1.0-beta.3` 안정화 및 배포

- **주요 구현:**
  - [x] Phase 3 전체(AI 툴체인·WASM·FFI·GPU HAL) 통합 회귀 검증
  - [x] `v0.1.0-beta.3` 릴리스 배포
- **대상:** 전체 워크스페이스
- [x] **완료 기준·검증:** C/Python FFI·Fat Binary E2E 통과, `v0.1.0-beta.3` 배포 완료

### 0.1.0-w49 - Week 49: `std.core`, `std.collections`, `std.arena`

- **주요 구현:**
  - [x] 기본 컬렉션 메서드(`map`/`filter`/`sort`), 문자열·포매팅 API 완성
  - [x] 세대 인덱스 아레나 `std.arena.Pool<T>` / `Id<T>` 정식 구현 및 그래프 벤치마크
- **대상:** `stdlib/std`
- [x] **완료 기준·검증:** 그래프·트리 아레나 테스트 통과 및 캐시 지역성 벤치마크 확보

### 0.1.0-w50 - Week 50: `std.fs`, `std.path`, `std.time`

- **주요 구현:**
  - [x] 동기 파일 I/O, 경로 조작, 고해상도 타이머·Duration 구현(비동기 I/O는 Week 56)
  - [x] 플랫폼별 호환성 테스트(WASI는 Week 62)
- **대상:** `stdlib/std`, `runtime/avocet-rt`
- [x] **완료 기준·검증:** Linux/macOS/Windows 파일·시간 표준 테스트 통과

### 0.1.0-w51 - Week 51: 보완 R3-1: 언어 기능 정확성

- **주요 구현:**
  - [x] 제네릭 enum 생성자·패턴 인스턴스화(LANG-6)
  - [x] 크기 지정 정수 연산의 선언 폭 절단 또는 trap(LANG-7, 리터럴 범위 검사는 완료)
  - [x] `let` 패턴(LANG-11), 구조체 리터럴의 명시적 제네릭 인자(LANG-12), 중첩 패턴 완전성 힌트(LANG-13)
  - [x] 튜플 원소 대입 `t.0 = v`(LANG-15, copy-on-write 포함)
- **대상:** `avocet-parser`, `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`
- [x] **완료 기준·검증:** `Maybe<T>` 예제 실행, `u8` 오버플로 trap 테스트, `let (a, b) = …`·`Box<str> { … }`·`t.0 = v` 회귀 테스트가 JIT·AOT에서 통과

### 0.1.0-w52 - Week 52: 보완 R3-2: 모듈과 테스트 격리

- **주요 구현:**
  - [x] 단일 파일 빌드의 형제 `.avo` 모듈 해석(LANG-5)
  - [x] 다른 모듈의 레코드 필드 조회·코드 생성(LANG-16)
  - [x] 테스트 단위 컴파일: 미지원 구문이 있는 테스트만 진단으로 실패(LANG-10)
  - [x] `Avocet.lock` 상대 경로(TOOL-3), MCP `c::` 표기(TOOL-5)
- **대상:** `avocet-cli`, `avocet-hir`, `avocet-codegen-cranelift`, `avocet-mcp`
- [x] **완료 기준·검증:** `tests/ui/modules/main_ok.avo` check·test 통과, 형제 모듈 호출과 모듈 간 필드 읽기 E2E, 한 테스트의 실패가 다른 테스트를 막지 않음

### 0.1.0-w53 - Week 53: 보완 MEM-8-1: 네이티브 Perceus 커버리지 확대

- **주요 구현:**
  - [x] 중첩·원소 필드 대입, 문자열 리터럴 필드 대입, 튜플·열거형 페이로드 갱신을 네이티브 경로로 생성(copy-on-write 포함)
  - [x] `while` 안 `match`의 옵셔널 사슬 순회, 레코드 기본값 `??`, 리스트의 리스트 `push`
  - [x] 옵셔널 레코드 필드를 담는 FBIP 재사용
- **대상:** `avocet-codegen-cranelift`, `avocet-mir`
- [x] **완료 기준·검증:** [값 독립성 픽스처](../../tests/ui/pass/mvs_value_independence.avo)가 엄격 검사 통과, 결과가 JIT·Debug·Release에서 동일

### 0.1.0-w54 - Week 54: 보완 MEM-8-2: 엄격 검사 전면화

- **주요 구현:**
  - [x] 힙 값을 다루는 본문이 트리 경로에 남지 않게 정리하고, 남는 형태는 `check` 진단으로 전환
  - [x] 모듈 간 FBIP 재사용(MEM-6 잔여, LANG-16 이후)
  - [x] 작업 공간 탐침의 ASAN 실행(CI-6)
  - [x] copy-on-write 검사 비용 측정, 루프 안 반복 검사 제거(REL-5)
- **대상:** `avocet-codegen-cranelift`, `avocet-mir`, CI
- [x] **완료 기준·검증:** `tests/ui/pass` 전체 엄격 검사 통과(예외 목록 0~소수), CI가 엄격 검사를 기본으로 실행, CoW 검사 비용 보고. Week 54 검증 및 측정

### 0.1.0-w55 - Week 55: 보완 R4-1: task 런타임과 async 코드 생성

- **주요 구현:**
  - [x] `avocet_task_spawn`/`await`/`join` C ABI와 스케줄러(스레드 풀 + 협력적 취소)(CONC-2)
  - [x] 코루틴 프레임·poll 코드 생성, `task.*` intrinsic 하강(CONC-1 1단계)
- **대상:** `runtime/avocet-rt`, `avocet-mir`, `avocet-codegen-cranelift`
- [x] **완료 기준·검증:** 네이티브 스칼라 `async fn` 호출과 `await`가 JIT·AOT에서 실행. [async 코드 생성 탐침](../../tests/ui/pass/remediation_r4_async_poll.avo) · [스케줄러 회귀 테스트](../../runtime/avocet-rt/tests/rt_task_scope_tests.rs)

### 0.1.0-w56 - Week 56: 보완 R4-2: 구조적 동시성 완성

- **주요 구현:**
  - [x] `task.scope` 취소와 `defer` 정리(CONC-1 완료)
  - [x] 원자적 RC 승격을 실제 `spawn`에서 실행하는 TSAN 스트레스(CONC-3)
  - [x] `std.fs` 비동기 I/O(CONC-4)
- **대상:** `runtime/avocet-rt`, `avocet-codegen-cranelift`, `stdlib/std`, CI
- [x] **완료 기준·검증:** [태스크 스코프 예제](../../examples/recipes/task-scope.avo) 실행, 취소 E2E 통과, `.avo` spawn 스트레스 TSAN 0건

### 0.1.0-w57 - Week 57: 보완 R5-1: LLVM Release 경로

- **주요 구현:**
  - [x] `.ll`에서 `print`, 런타임 호출, 리스트 copy-on-write를 하강하고 LLVM `-O3`로 컴파일·링크(REL-1)
  - [x] 도구 부재 또는 미지원 경로에서 경고 후 Cranelift 폴백
  - [x] MLIR 텍스트 방출과 외부 검증으로 구현 확정(REL-3, DOC-9)
- **대상:** `avocet-codegen-mlir`, `avocet-cli`
- [x] **완료 기준·검증:** [Debug·LLVM Release·폴백 출력 일치 E2E](../../crates/avocet-cli/tests/llvm_release_build_e2e.rs)

### 0.1.0-w58 - Week 58: 보완 R5-2: 성능 재측정

- **주요 구현:**
  - [x] 복잡한 `while`의 CFG에서 경계 검사 제거 확장(REL-4)
  - [x] LLVM·Perceus·CoW CPU 재측정과 SIMD 실행 경로 재검증(REL-2 측정, REL-5, DOC-2, DOC-7)
- **대상:** `avocet-codegen-mlir`, `tests/benchmarks`, `docs/reports`
- [x] **완료 기준·검증:** `sort_bench` 경계 검사 6/15 제거, [통합 성능 보고서](../reports/benchmarks/week58-cpu-and-simd-performance.md), 미달 3개는 [후속 프로젝트 RFC](../rfcs/0006-self-hosting-compiler.md)에서 재측정

### 0.1.0-w59 - Week 59: 맵·클로저 값과 콜백

- **주요 구현:**
  - [x] 맵 리터럴 `{K: V}`, 함수·클로저 값, 불변 스냅숏 캡처(LANG-9 2단계)
  - [x] 동기 C 콜백 재진입 CoW(FFI-2), 네이티브 `py.Object`의 Perceus 해제와 호출 소유권 규칙(FFI-4)
- **대상:** `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-ffi`, `docs/spec`
- [x] **완료 기준·검증:** [엄격 JIT·AOT 출력, C 콜백 및 CPython 종료자 검증](../../crates/avocet-cli/tests/memory_ffi_and_closure_snapshots_e2e.rs)

### 0.1.0-w60 - Week 60: `v0.1.0-beta.4` 안정화 및 배포

- **주요 구현:**
  - [x] 보완 항목 전체 통합 회귀(UI 전체 check/test 일치, 엄격 검사, 메모리 탐침, MVS 스위트, sanitizer)
  - [x] 릴리스 QA 결과와 Known limitations 기록, `v0.1.0-beta.4` 배포
- **대상:** 전체 워크스페이스
- [x] **완료 기준·검증:** 릴리스 게이트 전체 통과, `v0.1.0-beta.4` 태그 발행. [릴리스 검증 보고서](../reports/release-validation/v0.1.0-beta.4-release-validation.md)

### 0.1.0-w61 - Week 61: 보완 R6-1: WASI와 WASM 힙 런타임

- **주요 구현:**
  - [x] 코어 모듈의 WASI Preview 1 `fd_write` 연결
  - [x] 리스트·문자열·열거형 런타임과 리스트·풀 copy-on-write를 WASM으로 하강(WASM-1)
  - [x] CI의 Wasmtime 설치·검증 실패를 잡 실패로 처리(WASM-5)
- **대상:** `avocet-codegen-mlir`, `avocet-cli`, CI
- [x] **완료 기준·검증:** [힙 런타임 예제](../../tests/wasm/heap_runtime.avo)의 Wasmtime과 네이티브 Debug 출력 일치, 범위 밖 리스트 접근 trap, 메모리 증가 후 기존 바이트 보존

### 0.1.0-w62 - Week 62: 보완 R6-2: Component Model과 WASI fs/time

- **주요 구현:**
  - [x] canonical ABI lift/lower로 정식 컴포넌트 export, WIT 시그니처 일치(WASM-3)
  - [x] Preview 2 stdout 연결 및 `std.fs`/`std.path`/`std.time`의 WASI 구현(WASM-4)
- **대상:** `avocet-codegen-mlir`, `runtime/avocet-wasi`
- [x] **완료 기준·검증:** `std_fs_path_time` 5개 테스트를 Wasmtime에서 통과하고 Component API로 WIT 함수와 `wasi:cli/run` 호출. [CLI 테스트](../../crates/avocet-cli/tests/wasm_cli_e2e.rs)

### 0.1.0-w63 - Week 63: `std.json` & 직렬화 트레이트 (기존 Week 51)

- **주요 구현:**
  - [x] 컴파일 타임 타입 레이아웃으로 네이티브 `std.json.encode`/`decode<T>` 구현
  - [x] `Serialize`/`Deserialize` 마커 트레이트와 구조체 생성 불변식 검사 연결
- **대상:** `stdlib/std`, `avocet-hir`, `avocet-mir`, `avocet-rt`
- [x] **완료 기준·검증:** 엄격 할당 검사와 네이티브 계약·오류 테스트 통과. [JSON 파싱 벤치마크](../../tests/benchmarks/README.md#json-파싱-처리량-week-63)에서 약 20 MiB/s

### 0.1.0-w64 - Week 64: `std.net` & `std.http` (기존 Week 52)

- **주요 구현:**
  - [x] 네이티브 TCP/TLS 소켓, HTTP/1.1·HTTP/2 클라이언트 및 서버
  - [x] `task.scope` 병렬 요청, 네트워크 대기 취소, `std.json` 연동
- **대상:** `stdlib/std`, `avocet-hir`, `avocet-rt`
- [x] **완료 기준·검증:** [`fetch_dashboard`](../../examples/recipes/13-fetch-dashboard.avo) 병렬 요청과 TCP·TLS·HTTP/2 루프백, 엄격 할당 검사 통과

### 0.1.0-w65 - Week 65: `std.db` & 리소스 풀링 (기존 Week 53)

- **주요 구현:**
  - [x] SQLite·PostgreSQL C 드라이버, 연결 풀과 트랜잭션, 매개변수 바인딩 SQL과 `tx.insert`
  - [x] C 헤더 `#include` 재귀 해석(FFI-1)
- **대상:** `stdlib/std`, `avocet-ffi`, `avocet-rt`
- [x] **완료 기준·검증:** [`register_user`](../../examples/recipes/14-register-user.avo)와 [PostgreSQL 통합 테스트](../../tests/db/postgres.avo), 중첩 헤더 상수·타입 해석 통과

### 0.1.0-w66 - Week 66: `std.par` & `std.tensor` 완성 (기존 Week 54)

- **주요 구현:**
  - [x] [다차원 텐서](../../stdlib/std/tensor.md), 브로드캐스팅과 벡터·배치 행렬곱, CPU·CUDA DLPack
  - [x] 스칼라 비교·선택·형변환, CUDA 트리 합계, 연속 GPU 버퍼 재사용, [직접 방출과 MLIR 퓨전](../../crates/avocet-codegen-mlir/README.md#gpu-장치-코드-방출)
- **대상:** `stdlib/std`, `avocet-codegen-mlir`, `runtime/avocet-hal`, `avocet-ffi`
- [x] **완료 기준·검증:** [CPU SIMD·CUDA 행렬곱 벤치마크](../../tests/benchmarks/README.md#텐서-행렬곱-week-66), CUDA·Vulkan 연속 커널, CPU 전용 PyTorch DLPack 검증

### 0.1.0-w67 - Week 67: Python / Rust → Avocet 코드 변환기 (기존 Week 55)

- **주요 구현:**
  - [x] [Python/Rust 스칼라 함수의 Avocet 변환과 계약 추출](../../tools/transpile/README.md)
  - [x] 원본 실행 결과와 대조하는 MCP 검증 합성 데이터셋 생성기
- **대상:** `tools/`
- [x] **완료 기준·검증:** MCP 검사·테스트를 통과한 `.avo` 1,024개와 원본 실행 결과 비교 6,400건

### 0.1.0-w68 - Week 68: AI 자가 치유 종합 벤치마크 & 튜닝 (기존 Week 56)

- **주요 구현:**
  - [x] CLI·웹 API·그래프·C FFI·GPU 병렬 100개 과제의 [실시간 LLM 및 기록 재생 하네스](../../tests/benchmarks/self_healing/README.md), 수정 횟수 상한 제거(CI-3)
  - [x] 압축 명세 및 AI-JSON 패치 개선
- **대상:** `tests/benchmarks`, `avocet-diag`, `avocet-hir`, `docs/spec`
- [x] **완료 기준·검증:** [Qwen 2회 이내 90/100, 오프라인 재생 일치](../reports/benchmarks/week68-llm-self-healing-100-tasks.md)

### 0.1.0-w69 - Week 69: 패키지 모듈·레지스트리·문서 생성기(`avocet doc`) (기존 Week 57)

- **주요 구현:**
  - [x] 패키지 내부 다중 파일 모듈과 매니페스트 공개 목록
  - [x] `avocet pkg publish`/레지스트리 인덱스 프로토콜 구현
  - [x] 계약·불변식·인라인 예제를 자동 추출하는 `avocet doc` (`llms.txt` 출력 포함) 구현
  - [x] `stdlib/std` 선언 전용 `.avo` 소스(STD-1), CLI 증분 캐시 연결(TOOL-2), LSP 기능별 테스트(TOOL-4)
- **대상:** `avocet-pkg`, `avocet-hir`, `avocet-cli`, `avocet-lsp`, `avocet-mcp`, `stdlib/std`
- [x] **완료 기준·검증:** 패키지 모듈의 공개·비공개 및 이름 충돌 검증, Debug·Release 실행 결과 일치, 표준 라이브러리 전체 HTML + `llms.txt` 문서 자동 생성 확인, 두 번째 `build`가 캐시 사용

### 0.1.0-w70 - Week 70: 보안·메모리·퍼징 종합 감사 (기존 Week 58)

- **주요 구현:**
  - [x] 컴파일러 프론트엔드/MIR/FFI/HAL 전 계층 퍼징 및 메모리 안전성 감사
  - [x] 계약 위반·Aliasing·MVS copy-on-write·FFI Pinning 경계 취약점 점검
  - [x] FFI·GPU E2E를 의존성을 갖춘 CI 잡으로 실행하고 건너뛴 테스트 수 보고(CI-1), 교차 링크 필수화(CI-2), 프로토타입 대조 확장(CI-4), 스냅샷 게이트 문구 정리(CI-5), 쓰기 가능 PEP 3118 버퍼와 3.13t(FFI-3)
  - [x] Cranelift 업그레이드 또는 JIT 코드·데이터 배치 수정으로 ASAN에서 `ui_jit_tests`를 통과시키고, `aot_build_tests`를 ASAN 런타임으로 링크해 ASAN 잡에 다시 포함(CI-7)
- **대상:** 전체 워크스페이스, `tests`, CI
- [x] **완료 기준·검증:** Critical/High 버그 0건, ASAN/TSAN 전수 통과, 릴리스 QA에서 건너뛴 E2E 0건

### 0.1.0-w71 - Week 71: 동결 준비 · 오프라인 명세와 시작 안내

- **주요 구현:**
  - [x] MCP와 같은 내장 압축 명세를 출력하는 `avocet spec` 구현
  - [x] `avocet pkg init`부터 테스트·MCP 연결까지 [시작 안내](../guides/tutorials/10-diagnostics-and-builds.md#첫-패키지에서-테스트와-mcp-연결-확인) 정비 및 기존 확장의 설정 파일 보존 보완
  - [x] 공개 예제의 미지원 진단과 검증 가능한 AI-JSON 패치 정비
- **대상:** `avocet-cli`, `avocet-mcp`, `avocet-diag`, `tools/vscode-avocet`, `docs`
- [x] **완료 기준·검증:** 오프라인 명세가 MCP 본문과 바이트 단위로 일치, 새 패키지에서 인라인 테스트 및 MCP 연결 성공, 기존 설정 보존 및 진단 회귀 통과

### 0.1.0-w72 - Week 72: 동결 준비 · 공개 예제와 데모 타깃 검증

- **주요 구현:**
  - [x] 공개 튜토리얼·레시피를 문서가 약속한 타깃에서 자동 검사·빌드·실행하고 지원 경로의 `E4017` 해결
  - [x] HTTP·NumPy·GPU 데모의 기준 입력과 기대 결과를 고정하고 [타깃별 검증](milestone-0.1.md) 구현
- **대상:** `docs/examples`, `tests`, CI, 관련 백엔드
- [x] **완료 기준·검증:** 공개 지원 경로 `E4017` 0건, 필수 데모 조합 12개에서 백엔드·결과·반복 실행 확인, 건너뜀 0건. [검증 재현](../../examples/README.md#공개-예제와-데모-타깃-검증)

### 0.1.0-w73 - Week 73: 동결 준비 · shebang과 표준 입력

- **주요 구현:**
  - [x] 첫 줄 shebang과 `std.io.read_line()` 구현
  - [x] [동결 전 스크립팅 계약](milestone-0.1.md)에 따른 검증
- **대상:** 렉서·포매터, 런타임, CLI·LSP·MCP, `docs/spec`
- [x] **완료 기준·검증:** shebang 위치·포맷·진단 회귀 통과, Linux 네이티브 JIT·Debug·Release 및 Wasmtime에서 표준 입력 검증. [네이티브 회귀](../../crates/avocet-cli/tests/stdlib_stdin_e2e.rs) · [Wasmtime 회귀](../../crates/avocet-cli/tests/wasm_cli_e2e.rs)

### 0.1.0-w74 - Week 74: 동결 준비 · 서브프로세스 실행

- **주요 구현:**
  - [x] `std.process.run`의 인자 전달, 표준 스트림 처리, 타임아웃·취소 계약 확정 및 구현
  - [x] 서브프로세스와 표준 입력을 함께 사용하는 파이프라인 검증
- **대상:** `stdlib`, 런타임, CLI, `tests`, `docs/spec`
- [x] **완료 기준·검증:** Linux JIT·Debug·Release에서 실행 결과, 동시 출력 수집, 출력 상한, 종료·회수 검증 통과. WASI 미지원 진단 확인. macOS·Windows CI 결과 확인 대기

### 0.1.0-w75 - Week 75: 동결 준비 · 바이너리 전송·URL·MIME

- **주요 구현:**
  - [x] `std.fs` 바이너리 읽기·쓰기와 `std.http` 바이너리 요청·응답 및 헤더 처리
  - [x] 독립 `std.url` 파싱과 `std.mime`의 확장자 기반 타입 조회
- **대상:** `stdlib/std`, HIR·런타임·백엔드, CLI 테스트, `docs/spec`
- [x] **완료 기준·검증:** Linux JIT·Debug·Release(Cranelift 폴백)의 HTTP/1.1·HTTP/2 이미지 왕복이 원본과 바이트 단위로 일치. Wasmtime에서 바이너리 파일 I/O·URL·MIME 검증 및 HTTP 미지원 진단 확인. [네이티브 회귀](../../crates/avocet-cli/tests/stdlib_net_http_e2e.rs) · [WASI 회귀](../../crates/avocet-cli/tests/wasm_cli_e2e.rs)

### 0.1.0-w76 - Week 76: 동결 준비 · 문자열 리터럴·연결과 표준 출력

- **주요 구현:**
  - [x] 삼중 따옴표 멀티라인 문자열
  - [x] `str + str` 연결
  - [x] `print`·`println` 줄바꿈 계약과 기존 예제 이관
- **대상:** 렉서·파서·포매터, HIR·MIR·백엔드·런타임, CLI·LSP·MCP, `docs/spec`
- [x] **완료 기준·검증:** 멀티라인 포맷 왕복과 CLI·LSP·MCP 진단 위치 검증 통과. Linux JIT·Debug·Release(Cranelift 폴백)와 Wasmtime에서 문자열 연결과 표준 출력 바이트 일치. [문자열·출력 회귀](../../crates/avocet-cli/tests/wasm_cli_e2e.rs) · [진단 회귀](../../crates/avocet-cli/tests/cli_fmt_e2e.rs)

### 0.1.0-w77 - Week 77: 동결 준비 · 풀 ID 런타임 의미와 레이아웃 기반 설계

- **주요 구현:**
  - [x] u64 풀 토큰과 복사/COW 공유 정책을 런타임에 적용
  - [x] 8바이트 고정값 가정을 공통 Value Layout 개선 과제로 승격하고 `Memory Layout`, `Value Representation`, `ABI Lowering` 계약을 분리
  - [x] 모든 값 전달·저장 경로와 성능·소유권 수용 기준을 확정
- **대상:** HIR/MIR, `avocet-rt`, `docs/value-layout.md`, `docs/pool-spec.md`
- [x] **완료 기준·검증:** 풀 ID·복사/COW 런타임 의미와 공통 layout 단계별 계획을 확정. `cargo test -p avocet-rt` 통과. Cranelift 및 후속 백엔드의 다중 워드 회귀는 Week 79–82에서 완료하기 전까지 동결하지 않는다.

### 0.1.0-w78 - Week 78: 공통 Value Layout 기반

- **주요 구현:**
  - [x] 타입 크기·정렬·필드 오프셋·stride API 구현
  - [x] generic substitution, 옵션, 튜플, 중첩 레코드의 layout 검증
  - [x] 기존 64비트 스칼라와 레코드 배치 동일성 보장
- **대상:** `avocet-hir`, `avocet-mir`, layout 테스트
- [x] **완료 기준·검증:** HIR layout 테스트 4개 통과. 중첩 제네릭·옵션·튜플·stride의 결정적 결과와 64비트 word 레코드 크기·오프셋이 고정됨. [공통 설계](../design/memory/value-layout.md)

### 0.1.0-w79 - Week 79: Cranelift 다중 워드 값 전달 및 저장

- **주요 구현:**
  - [x] 두 워드 ID의 JIT/AOT 인자·반환·레코드·옵션·리스트 경로 검증
  - [x] 공통 layout 크기·오프셋·stride를 Cranelift 메모리 접근에 연결
  - [x] CoW·FBIP·Perceus 소유권과 packed ID 필드 추출 보정
- **대상:** Cranelift JIT/AOT, `avocet-rt`, CLI 회귀
- [x] **완료 기준·검증:** `std_arena_graph.avo`의 풀·트리·그래프 fixture가 JIT에서 strict allocation audit 포함 통과. `??` fallback 단락 평가로 불필요한 빈 자식 리스트 9개 생성을 제거하고, Optional `?` 반환 표현 및 32비트 ID 필드 추출을 수정. compact 레코드 필드 load/store와 payload 크기 일치. `cargo test -p avocet-mir`, `cargo test -p avocet-codegen-cranelift`, `cargo test -p avocet-cli --test std_core_arena_e2e` 통과. Debug/Release 네이티브 실행과 arena graph AOT 회귀 통과

### 0.1.0-w80 - Week 80: MLIR/LLVM 공통 레이아웃 이관

#### Tasks

- [x] MLIR 리스트 생성·조회·수정과 SIMD 버퍼에 공통 원소 크기·stride 적용
- [x] ID 함수 인자·반환 ABI를 `{ i64, i64 }` aggregate로 구현
- [x] record 오프셋과 리스트 바이트 저장을 공통 layout에 연결
#### Targets

MLIR, LLVM, AOT 회귀

#### Acceptance criteria and recorded outcome

- [x] LLVM IR regressions and `verify_llvm_ir` passed; MLIR and narrow-stride runtime regressions passed.
- [ ] LLVM object generation, execution, and comparison with Cranelift (LLVM tools unavailable).
#### Status

Blocked: LLVM object execution and the Cranelift comparison were not verified because LLVM tools were unavailable.

### 0.1.0-w81 - Week 81: WASM/WASI 다중 워드 값 이관

- **주요 구현:**
  - [x] WASM local/stack에 ID를 두 개의 `i64` lane으로 전달하고 linear memory 및 리스트에 공통 크기·stride 적용
  - [x] 레코드 저장과 narrow scalar 접근을 layout에 연결하고 loop-carried ID 두 lane을 보존
  - [x] Canonical ABI의 리스트 lift에 element stride를 전달하고 복사 주소 계산에 반영
  - [x] Optional ID를 두 워드 niche 표현으로 저장하고 boxed variant의 다중 워드 payload 크기·오프셋을 보존
- **대상:** MLIR WASM emitter, WASI 런타임, Wasmtime 회귀
- [x] **완료 기준·검증:** `cargo test -p avocet-codegen-mlir` 및 `cargo test -p avocet-cli --test wasm_cli_e2e` 통과. Node에서 Core WASM의 ID ABI·리스트 경로를 실행하고, Wasmtime CLI에서 중첩 레코드·옵션 ID·ID 리스트·사용자 함수 왕복 그래프 fixture를 구동해 네이티브 출력과 일치함을 확인

### 0.1.0-w82 - Week 82: 교차 백엔드 통합·성능·소유권 게이트

#### Tasks

- [x] 중첩 그래프·ID 리스트·Optional ID를 Cranelift JIT/AOT와 WASI Component에서 같은 fixture로 실행하고 결과 비교
- [x] strict allocation audit에서 발견한 16바이트 `StackListInit` 수명 불일치와 Optional ID `none` 상위 lane 미초기화를 수정
- [x] Record LLVM IR and layout checks, scalar performance results, and ID storage deltas.
- [ ] Measure graph peak-memory.
#### Targets

Cranelift, MLIR/LLVM, WASI, `tests`, `docs/reports/week82-value-layout-gate.md`

#### Acceptance criteria and recorded outcome

- [x] JIT strict audit, Debug/Release native runs, Wasmtime Component result matching, and Cranelift/MLIR/runtime regressions passed.
- [ ] LLVM object execution and cross-backend comparison.
- [ ] Graph peak-memory measurement. [Week 82 검증·측정 기록](../reports/release-validation/v0.1.0-week82-value-layout-backend-validation.md)
#### Status

Incomplete: LLVM object execution, cross-backend comparison, and graph peak-memory measurement remained.

### 0.1.0-w83 - Week 83: Feature Freeze & RC 후보 통합 테스트

#### Tasks

- [x] Week 71~76 및 Value Layout Week 77~82 완료 조건 재검증
- [x] RC 릴리스 게이트 실행 및 지원 타깃 확정
- [ ] 모든 게이트 통과 후에만 `v0.1.0` 공개 기능·API 동결 선언
#### Targets

전체 워크스페이스, CI, `docs/spec`

#### Acceptance criteria and recorded outcome

- [x] Linux WSL2 CI passed 425/425; Clippy and formatting passed; reported release spec, LLVM IR check, and JSON layout issues were fixed.
- [ ] LLVM execution and comparison, graph peak-memory, all required demo combinations, macOS/Windows CI, API coverage, and current prompt AI measurement. [Week 83 RC gate report](../reports/release-validation/v0.1.0-week83-rc-gate.md); [pool ID design](../design/memory/pool-and-handle.md); [common Value Layout](../design/memory/value-layout.md)
#### Status

Feature Freeze was not declared; LLVM execution, peak memory, demo targets, platform CI, API coverage, and AI evaluation remained.

### 0.1.0-w84 - Week 84: **`v0.1.0-rc.1` 릴리스 후보 배포** (기존 Week 60)

#### Tasks

- [ ] RC 릴리스 노트, 설치 스크립트(Homebrew/Cargo/WinGet), 공식 `avocet-spec.md` v1.0 초안 공개
- [ ] 외부 얼리어답터 피드백 수집 시작
#### Targets

전체 워크스페이스, `docs`

#### Acceptance criteria and recorded outcome

- [ ] Publish RC notes, Homebrew/Cargo/WinGet install scripts, the official `avocet-spec.md` v1.0 draft, and begin external feedback. [Week 84 release readiness](../reports/release-validation/v0.1.0-week84-rc-release-readiness.md)
- [ ] Publish the `v0.1.0-rc.1` tag and packages (blocked by Week 83 gates and GitHub access). [Week 84 배포 준비 점검](../reports/release-validation/v0.1.0-week84-rc-release-readiness.md)
#### Status

RC.1 was not released because Week 83 gates were incomplete and GitHub access was unavailable.

## Acceptance Criteria

- [x] Week 1–84 work, original exit criteria and recorded outcomes are preserved in this consolidated schedule.
- [x] The final `v0.1.0` release is documented in the [release record](releases/v0.1.0.md).
- [ ] Do not mark the Week 80–84 Feature Freeze and RC gates complete: unresolved conditions remain in the records and linked reports.

## Status

`v0.1.0` was released on 2026-12-14. The planned `v0.1.0-rc.1` was not issued; its gate status remains as recorded in Weeks 80–84.

# Avocet 프로젝트 문서 체계 개편안

Avocet은 `v0.1.0`까지의 빠른 프로토타입 개발 및 개념 검증 단계에서 벗어나, 설계의 완성도, 기능의 안정성, 성능 최적화에 집중하는 단계로 전환하고 있다. 이에 따라 문서 체계도 **개발 일정 중심에서 명세 및 설계 중심으로 전환**하는 것이 바람직하다.

현재 공개 GitHub 저장소의 README를 보면 개발 계획, 주간 마일스톤, 언어 명세, 아키텍처 RFC, 검증 보고서 등이 존재한다. 그러나 독립적인 현행 아키텍처 문서와 상세 설계 문서 체계가 명확하게 구분되어 있지 않으며, Pool 정체성 및 핸들 설계와 같은 기술 설계 문서도 기획 및 실행 계획으로 분류되어 있다. [GitHub](https://github.com/avocet-lang/avocet)

기존 문서를 최대한 활용하되, 다음과 같은 체계로 재구성할 것을 제안한다.

---

## 1. 문서 체계의 기본 원칙

문서는 작성 시점이나 개발 순서가 아니라 **문서의 목적과 책임**에 따라 분류한다.

| 문서 분류 | 핵심 질문 | 문서의 역할 |
|---|---|---|
| Specification | 무엇을 보장하는가? | 언어의 공식 규칙과 동작 계약 |
| Architecture | 시스템이 어떻게 구성되는가? | 전체 구조와 구성 요소 간의 관계 |
| Design | 기능을 어떻게 구현하는가? | 세부 설계, 알고리즘, 내부 데이터 구조 |
| RFC | 무엇을 변경할 것인가? | 신규 기능 및 설계 변경 제안 |
| ADR | 왜 그렇게 결정했는가? | 주요 기술적 의사결정 기록 |
| Roadmap | 무엇을 언제 개발하는가? | 개발 목표, 우선순위, 일정 |
| Guide | 어떻게 사용하는가? | 사용자 및 개발자 가이드 |
| Reference | 어떤 인터페이스를 제공하는가? | API, CLI, 진단 코드 등의 참조 정보 |
| Report | 무엇을 검증했는가? | 테스트, 성능, 품질 검증 결과 |
| Archive | 과거에는 어떻게 진행했는가? | 더 이상 유효하지 않은 역사적 문서 |

가장 중요한 원칙은 **마일스톤 문서가 기술 설계의 원본이 되어서는 안 된다는 것**이다.

---

## 2. 권장 `docs/` 디렉터리 구조

아래는 Avocet의 장기적인 발전을 고려한 목표 문서 구조이다. 모든 파일을 즉시 작성할 필요는 없으며, 기존 문서를 분류하고 필요한 문서를 점진적으로 추가하면 된다.

```text
docs/
├── README.md
├── documentation-policy.md
├── vision.md
│
├── spec/
│   ├── README.md
│   ├── avocet-spec.md
│   ├── avocet-spec.ko.md
│   ├── grammar-ebnf.md
│   │
│   ├── language/
│   │   ├── lexical-structure.md
│   │   ├── type-system.md
│   │   ├── value-semantics.md
│   │   ├── memory-model.md
│   │   ├── expressions.md
│   │   ├── control-flow.md
│   │   ├── functions.md
│   │   ├── generics.md
│   │   ├── traits.md
│   │   ├── closures.md
│   │   ├── modules.md
│   │   ├── error-handling.md
│   │   ├── contracts.md
│   │   ├── concurrency.md
│   │   └── interoperability.md
│   │
│   └── platform/
│       ├── execution-model.md
│       ├── target-semantics.md
│       └── compatibility.md
│
├── architecture/
│   ├── README.md
│   ├── system-overview.md
│   ├── compiler.md
│   ├── runtime.md
│   ├── memory-management.md
│   ├── heterogeneous-computing.md
│   ├── standard-library.md
│   ├── incremental-compilation.md
│   ├── ai-native-toolchain.md
│   └── dependency-graph.md
│
├── design/
│   ├── README.md
│   │
│   ├── frontend/
│   │   ├── lexer.md
│   │   ├── parser.md
│   │   ├── ast.md
│   │   ├── hir.md
│   │   ├── name-resolution.md
│   │   ├── type-inference.md
│   │   └── generics.md
│   │
│   ├── mir/
│   │   ├── mir.md
│   │   ├── control-flow-graph.md
│   │   ├── exclusive-access.md
│   │   ├── dataflow-analysis.md
│   │   └── optimization-pipeline.md
│   │
│   ├── memory/
│   │   ├── perceus.md
│   │   ├── fbip.md
│   │   ├── copy-on-write.md
│   │   ├── object-layout.md
│   │   ├── value-layout.md
│   │   ├── pool-and-handle.md
│   │   ├── stack-promotion.md
│   │   └── deferred-drop.md
│   │
│   ├── codegen/
│   │   ├── value-representation.md
│   │   ├── abi-lowering.md
│   │   ├── cranelift.md
│   │   ├── llvm.md
│   │   ├── mlir.md
│   │   ├── wasm.md
│   │   └── gpu.md
│   │
│   ├── runtime/
│   │   ├── allocator.md
│   │   ├── runtime-abi.md
│   │   ├── task-scheduler.md
│   │   ├── async-io.md
│   │   ├── hal.md
│   │   └── ffi.md
│   │
│   ├── stdlib/
│   │   ├── collections.md
│   │   ├── arena.md
│   │   ├── task.md
│   │   ├── network.md
│   │   ├── tensor.md
│   │   └── gui.md
│   │
│   └── tooling/
│       ├── cli.md
│       ├── diagnostics.md
│       ├── ai-json.md
│       ├── mcp.md
│       ├── lsp.md
│       ├── formatter.md
│       ├── package-manager.md
│       └── test-runner.md
│
├── rfcs/
│   ├── README.md
│   ├── 0001-memory-mvs-perceus.md
│   ├── 0002-ai-json-and-mcp.md
│   ├── 0003-backend-mlir-llvm.md
│   ├── 0004-zero-cost-ffi.md
│   └── 0005-avocet-hal-runtime.md
│
├── adr/
│   ├── README.md
│   ├── 0001-mutable-value-semantics.md
│   ├── 0002-perceus-memory-management.md
│   ├── 0003-dual-native-backend.md
│   └── 0004-pool-identity.md
│
├── roadmap/
│   ├── README.md
│   ├── roadmap.md
│   ├── milestone.md
│   ├── backlog.md
│   ├── technical-debt.md
│   └── releases/
│       ├── v0.1.0.md
│       ├── v0.2.0.md
│       └── v1.0.0.md
│
├── guides/
│   ├── README.md
│   ├── installation.md
│   ├── getting-started.md
│   ├── tutorial.md
│   ├── idiomatic-avocet.md
│   ├── ai-assisted-development.md
│   ├── migration-from-python.md
│   ├── migration-from-rust.md
│   └── contributing/
│       ├── development-setup.md
│       ├── coding-conventions.md
│       ├── testing.md
│       ├── benchmarking.md
│       └── release-process.md
│
├── reference/
│   ├── README.md
│   ├── cli.md
│   ├── diagnostics.md
│   ├── package-manifest.md
│   ├── mcp-protocol.md
│   ├── target-support.md
│   └── stdlib/
│       ├── collections.md
│       ├── arena.md
│       ├── fs.md
│       ├── net.md
│       ├── http.md
│       └── task.md
│
├── quality/
│   ├── README.md
│   ├── testing-strategy.md
│   ├── language-conformance.md
│   ├── memory-safety.md
│   ├── backend-parity.md
│   ├── performance-targets.md
│   └── release-criteria.md
│
├── reports/
│   ├── README.md
│   ├── benchmarks/
│   ├── memory-audits/
│   ├── release-validation/
│   └── investigations/
│
├── templates/
│   ├── specification.md
│   ├── architecture.md
│   ├── design.md
│   ├── rfc.md
│   ├── adr.md
│   ├── milestone.md
│   └── report.md
│
└── archive/
    ├── initial-proposal/
    ├── prototype/
    ├── legacy-milestones/
    └── historical-plans/
```

---

## 3. 핵심 문서 분류별 작성 기준

### 3.1 `spec/` — 공식 언어 명세

언어 사용자와 컴파일러 구현자가 준수해야 하는 공식적인 계약을 정의한다.

구현 방식이나 개발 일정과 무관하게 Avocet 프로그램이 어떻게 동작해야 하는지를 기술한다.

| 문서 | 주요 내용 |
|---|---|
| `type-system.md` | 타입 호환성, 타입 변환, 타입 추론 규칙 |
| `value-semantics.md` | 값 복사, 변경, 독립성, 배타적 접근의 의미 |
| `memory-model.md` | 객체 수명, 메모리 안전성, 참조 및 핸들의 유효성 |
| `concurrency.md` | 구조적 동시성, 데이터 레이스 방지, 태스크 동작 |
| `grammar-ebnf.md` | 공식 문법 |
| `target-semantics.md` | CPU, WASM, GPU 간 의미론적 일관성 및 허용되는 차이 |

예를 들어 MVS 명세에는 값을 복사한 후 한쪽을 변경해도 다른 값에 영향을 주지 않는다는 규칙을 기술한다. 이를 COW로 구현할지, 실제 메모리 복사로 구현할지는 명세의 관심사가 아니다.

명세에서는 가능하면 `MUST`, `MUST NOT`, `SHOULD`, `MAY` 등의 규범적 표현을 사용하여 해석의 모호성을 줄이는 것이 좋다.

기존 `avocet-spec.md`는 AI 에이전트와 MCP를 위한 **압축 명세**로 유지하되, 상세 명세와 독립적으로 변경되지 않도록 관리한다. 장기적으로는 상세 명세에서 압축 명세를 생성하거나 동기화를 검증하는 체계를 권장한다.

### 3.2 `architecture/` — 시스템 구조 설계

Avocet 전체 시스템의 구성 요소와 상호 관계를 정의한다.

```text
Avocet Source
      │
      ▼
 Lexer / Parser
      │
      ▼
     AST
      │
      ▼
     HIR
      │
      ▼
     MIR
      │
      ├── Ownership / Exclusive Access
      ├── Perceus / FBIP
      └── Optimization
      │
      ▼
 Common Lowering Contracts
      │
      ├── Cranelift
      ├── LLVM
      ├── WASM
      └── MLIR / GPU
      │
      ▼
 Runtime / HAL
```

위 구조는 목표 아키텍처를 설명하기 위한 개념도이며, 각 백엔드의 현재 구현 완료 상태를 나타내는 것은 아니다.

아키텍처 문서에는 구성 요소별 책임, 의존성 방향, 계층 간 인터페이스, 데이터 흐름, 공통 계약 및 확장 지점을 기술한다.

예를 들어 `architecture/memory-management.md`에서는 MVS, Perceus, FBIP, COW, Pool, 런타임 할당기가 전체 메모리 관리 체계에서 어떤 관계를 가지는지 설명한다. 각각의 구체적인 알고리즘은 `design/memory/`에서 다룬다.

### 3.3 `design/` — 상세 기능 및 구현 설계

Avocet의 내부 구현에 관한 기술적 진실 공급원(Single Source of Truth)이다.

현재 마일스톤에 혼재된 기술 설계 내용 중 상당 부분이 이 디렉터리로 이동해야 한다.

| 설계 영역 | 주요 책임 |
|---|---|
| `frontend/` | 파싱, 이름 해석, 타입 검사 |
| `mir/` | 중간 표현, 제어 흐름, 데이터 흐름 분석 |
| `memory/` | 참조 카운팅, 메모리 재사용, 객체 및 값 레이아웃 |
| `codegen/` | 백엔드별 코드 생성 및 ABI |
| `runtime/` | 메모리 할당, 태스크, I/O, FFI |
| `stdlib/` | 표준 라이브러리 내부 구현 |
| `tooling/` | CLI, MCP, LSP 등 개발 도구 구현 |

특히 Avocet의 멀티 백엔드 구조를 고려하면 다음 세 가지 설계는 반드시 독립적인 문서로 관리하는 것이 좋다.

| 문서 | 책임 |
|---|---|
| `value-layout.md` | 값의 메모리 크기, 정렬, 필드 오프셋 |
| `value-representation.md` | SSA 값, 레지스터, 포인터, 다중 워드 표현 |
| `abi-lowering.md` | 함수 인자, 반환값, 호출 규약, 백엔드별 변환 |

이 세 가지 계약을 분리하면 백엔드마다 값의 크기나 표현 방식을 독자적으로 가정하여 발생하는 문제를 줄일 수 있다.

상세 설계 문서는 소스 코드의 단순한 설명서가 아니라, **소스 코드가 반드시 준수해야 하는 내부 설계 계약**이어야 한다.

### 3.4 `rfcs/` — 설계 변경 제안

RFC(Request for Comments)는 아직 확정되지 않은 기능이나 주요 설계 변경을 검토하기 위한 문서이다.

기존 RFC 번호 체계는 유지한다.

| 상태 | 의미 |
|---|---|
| Draft | 초안 작성 중 |
| Proposed | 검토 요청 |
| Accepted | 제안 승인 |
| Rejected | 제안 거부 |
| Withdrawn | 제안 철회 |
| Superseded | 다른 RFC로 대체됨 |

RFC가 승인되면 그 결과를 `spec/`, `architecture/`, `design/`에 반영한다.

승인된 RFC는 당시의 제안과 논의 맥락을 보존하는 역사적 기록으로 유지하며, 이후 변경되는 현행 설계를 계속 RFC에 덧붙이는 방식은 피한다.

**RFC는 설계 변경의 과정이고, Design은 현재 유효한 설계이다.**

### 3.5 `adr/` — 기술적 의사결정 기록

ADR(Architecture Decision Record)은 중요한 기술적 선택의 이유를 기록한다.

Avocet에서 ADR로 관리할 만한 주제는 다음과 같다.

| 의사결정 | 기록할 내용 |
|---|---|
| MVS 채택 | 소유권 모델 및 참조 의미론과 비교한 선택 근거 |
| Perceus 채택 | GC, ARC 등 대안과의 비교 |
| Cranelift 및 LLVM 사용 | 컴파일 속도와 실행 성능의 절충 |
| Pool ID 표현 | 64비트 및 128비트 표현의 장단점 |
| 공통 Value Layout | 백엔드별 독립 레이아웃의 문제점 |
| WASI Preview 2 지원 | 타깃 선택과 호환성 고려 사항 |

RFC가 변경 제안을 위한 문서라면 ADR은 최종적으로 어떤 선택을 했고 왜 그렇게 했는지를 기록하는 문서이다.

ADR은 모든 사소한 결정에 작성하지 않고, 장기적인 영향이 있거나 변경 비용이 큰 결정에 한정한다.

### 3.6 `roadmap/` — 개발 계획 및 진행 관리

기존 `milestone.md`의 역할을 대폭 축소하고 명확하게 정의한다.

| 문서 | 역할 |
|---|---|
| `roadmap.md` | 장기 개발 방향 및 버전별 목표 |
| `milestone.md` | 현재 개발 단계의 목표 및 완료 조건 |
| `backlog.md` | 향후 개발할 기능 및 개선 항목 |
| `technical-debt.md` | 임시 구현, 구조적 문제, 리팩터링 대상 |
| `releases/vX.Y.Z.md` | 특정 버전의 개발 범위 및 릴리스 조건 |

마일스톤에는 다음 정보만 포함하도록 제한한다.

- 개발 목표 및 범위
- 관련 명세 및 설계 문서 링크
- 구현 작업 항목
- 완료 조건 및 검증 기준
- 진행 상태와 관련 Issue/PR

알고리즘, 데이터 구조, 상세 구현 방법, 장문의 버그 분석 등은 마일스톤에 직접 기록하지 않는다.

`v0.1.0` 이후에는 주차별 일정뿐 아니라 기능 완성도와 버전별 릴리스 조건을 중심으로 마일스톤을 구성하는 것이 바람직하다.

### 3.7 `quality/` — 품질 관리 기준

Avocet이 프로토타입 단계를 벗어나는 시점에서 특히 중요한 문서 영역이다.

| 문서 | 주요 내용 |
|---|---|
| `testing-strategy.md` | 단위, 통합, E2E, 회귀 테스트 전략 |
| `language-conformance.md` | 언어 명세 준수 여부 검증 |
| `memory-safety.md` | 메모리 누수, UAF, 이중 해제, 순환 참조 검증 |
| `backend-parity.md` | 백엔드 간 실행 결과 및 의미론 일치 검증 |
| `performance-targets.md` | 실행 성능, 컴파일 시간, 메모리 사용량 목표 |
| `release-criteria.md` | 릴리스 전 필수 통과 조건 |

`quality/`는 검증해야 하는 기준을 정의하고, `reports/`는 실제 검증 결과를 기록한다.

예를 들어 C `-O3` 대비 성능 목표는 `quality/performance-targets.md`에 정의하고, 특정 버전의 측정 결과는 `reports/benchmarks/`에 저장한다.

### 3.8 `guides/`와 `reference/` — 사용자 문서

두 디렉터리는 컴파일러 내부 개발자가 아닌 Avocet 언어 사용자를 주요 독자로 한다.

| 구분 | Guide | Reference |
|---|---|---|
| 목적 | 사용 방법 학습 | 정확한 정보 검색 |
| 구성 | 단계별 설명과 예제 | 체계적인 인터페이스 설명 |
| CLI | 프로젝트 빌드 방법 | 모든 명령 및 옵션 |
| 표준 라이브러리 | HTTP 서버 작성 방법 | `std.http` 함수별 API |
| 진단 | 오류를 해결하는 방법 | 오류 코드별 의미와 조건 |

동일한 `std.http`에 관한 내용도 문서의 목적에 따라 구분한다.

| 문서 | 내용 |
|---|---|
| `guides/` | HTTP 서버를 작성하는 방법 |
| `reference/stdlib/http.md` | 공개 API와 함수 시그니처 |
| `design/stdlib/network.md` | 네트워크 라이브러리의 내부 설계 |

---

## 4. 문서 간 관계 및 개발 흐름

신규 기능 개발이나 기존 설계 변경 시 다음 흐름을 적용한다.

```text
요구사항 및 문제 발견
        │
        ▼
      RFC ──────────────► ADR
   변경 제안 및 검토      의사결정 기록
        │
        ▼
 Specification
 언어 동작 계약 확정
        │
        ▼
 Architecture
 시스템 구조 변경
        │
        ▼
      Design
 상세 구현 설계 확정
        │
        ▼
     Milestone
 구현 범위 및 완료 조건
        │
        ▼
 Implementation
 코드 및 테스트 작성
        │
        ▼
      Quality
 품질 기준에 따른 검증
        │
        ▼
      Report
 검증 결과 기록
```

모든 변경이 이 전체 절차를 거칠 필요는 없다. 단순 버그 수정은 기존 명세 및 설계를 확인하고 코드와 회귀 테스트를 수정하는 것으로 충분하다.

반면 언어 의미론 변경, 메모리 관리 방식 변경, ABI 변경, 새로운 백엔드 도입 등은 RFC와 설계 검토를 거치도록 한다.

---

## 5. 실제 사례: FBIP 메모리 재사용

최근 Avocet에서 발생한 FBIP의 메서드 수신 객체(receiver) 사용 분석 누락 문제를 예로 들면, 관련 문서는 다음과 같이 구성할 수 있다.

| 문서 | 기록할 내용 |
|---|---|
| `spec/language/memory-model.md` | 살아 있는 값의 메모리를 조기에 해제하거나 재사용해서는 안 된다는 계약 |
| `architecture/memory-management.md` | Perceus와 FBIP의 역할 및 관계 |
| `design/memory/perceus.md` | 참조 카운팅 및 Drop 삽입 규칙 |
| `design/memory/fbip.md` | 메모리 재사용 조건, receiver 사용 분석, 재사용 안전성 |
| `roadmap/milestone.md` | FBIP 분석 오류 수정 및 회귀 테스트 완료 항목 |
| `quality/memory-safety.md` | Use-after-free 방지 및 검증 기준 |
| `reports/investigations/` | 버그의 재현 과정과 원인 분석 결과 |

이 경우 마일스톤에 버그의 상세 원인과 수정 알고리즘을 모두 작성할 필요가 없다. 현행 FBIP 설계 문서를 수정하고 마일스톤에는 작업 항목과 완료 조건만 남긴다.

---

## 6. 문서 작성 표준

### 6.1 공통 메타데이터

모든 주요 설계 문서의 상단에 YAML Front Matter를 적용하는 것을 권장한다.

```yaml
---
title: FBIP Memory Reuse
id: DESIGN-MEM-002
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: YYYY-MM-DD
related:
  - SPEC-MEM-001
  - ARCH-MEM-001
  - RFC-0001
---
```

문서의 상태와 실제 구현 상태를 구분하는 것이 중요하다.

| 문서 상태 (`status`) | 구현 상태 (`implementation`) |
|---|---|
| `draft` | `not-started` |
| `review` | `partial` |
| `active` | `complete` |
| `deprecated` | `verified` |
| `superseded` | `not-applicable` |

설계가 확정되었다고 해서 구현이 완료된 것은 아니며, 구현이 완료되었다고 해서 충분한 검증이 이루어진 것도 아니다.

문서 ID와 메타데이터를 활용하면 MCP 및 AI 에이전트가 관련 설계 문서를 탐색하고 변경의 영향 범위를 파악하기 쉬워진다.

### 6.2 상세 설계 문서 표준 목차

```markdown
# Feature Design

## 1. Overview

## 2. Goals and Non-goals

## 3. Requirements

## 4. Design Principles

## 5. Invariants

## 6. Data Structures

## 7. Algorithms

## 8. Interfaces and Contracts

## 9. Error Handling and Edge Cases

## 10. Backend-specific Considerations

## 11. Performance Considerations

## 12. Testing and Verification

## 13. Implementation Status

## 14. Known Limitations

## 15. Related Documents
```

Avocet의 경우 특히 `Invariants` 항목을 필수화하는 것을 권장한다.

메모리 안전성, 값 의미론, 객체 레이아웃, ABI 호환성 등의 문제는 구현 방법 자체보다 **구현 과정에서 절대로 위반해서는 안 되는 불변 조건**을 명확하게 정의하는 것이 중요하기 때문이다.

---

## 7. 마일스톤 문서 개편 예시

기존 Week 단위의 개발 이력을 유지하더라도 앞으로는 다음과 같이 간결하게 작성한다.

```markdown
# Milestone: Common Value Layout

## Objective

Establish a unified value layout contract across
all supported compiler backends.

## Related Documents

- [Value Layout](../../design/memory/value-layout.md)
- [Value Representation](../../design/codegen/value-representation.md)
- [ABI Lowering](../../design/codegen/abi-lowering.md)

## Tasks

- [ ] Implement the common layout calculator.
- [ ] Remove hard-coded value-size assumptions.
- [ ] Integrate layout metadata into Cranelift.
- [ ] Integrate layout metadata into LLVM.
- [ ] Integrate layout metadata into WASM.
- [ ] Add cross-backend regression tests.

## Acceptance Criteria

- [ ] All applicable backend parity tests pass.
- [ ] Struct field offsets follow the common layout contract.
- [ ] Multiword values are handled correctly.
- [ ] Memory safety regression tests pass.
- [ ] Related design documents match the implementation.

## Status

In Progress
```

이렇게 하면 설계가 변경되더라도 마일스톤에 있는 설계 내용을 다시 수정할 필요가 없으며, 동일한 설계 문서를 여러 마일스톤에서 참조할 수 있다.

---

## 8. AI-Native 프로젝트를 위한 문서 관리 정책

Avocet은 일반적인 프로그래밍 언어 프로젝트와 달리 AI 에이전트를 주요 개발 주체 및 언어 사용자로 고려하고 있으므로, 문서 체계 자체도 AI 친화적으로 설계할 필요가 있다.

`docs/documentation-policy.md`와 루트의 `AGENTS.md`에 다음 정책을 명시하는 것을 권장한다.

| 정책 | 내용 |
|---|---|
| Single Source of Truth | 동일한 규칙이나 설계를 여러 문서에 중복 정의하지 않는다. |
| Specification First | 언어 의미론을 변경할 때 공식 명세를 함께 수정한다. |
| Design First | 주요 구현 구조를 변경하기 전에 관련 설계를 검토한다. |
| Traceability | 명세, 설계, 소스 코드, 테스트 간 추적성을 확보한다. |
| No Implicit Changes | 명세 및 설계와 불일치하는 변경을 암묵적으로 수행하지 않는다. |
| Backend Consistency | 공통 의미론과 내부 계약을 모든 관련 백엔드에 적용한다. |
| Documentation as Code | 문서를 코드와 동일하게 버전 관리하고 검토한다. |
| Evidence-based Status | 테스트 및 검증 근거 없이 완료 상태로 변경하지 않는다. |
| No Design in Milestones | 마일스톤에 새로운 기술 설계를 직접 정의하지 않는다. |
| Conflict Resolution | 명세, 설계, 구현 간 불일치를 발견하면 명시적으로 보고한다. |

문서 변경도 코드 변경과 함께 CI에서 검증하도록 발전시킬 수 있다.

검증 대상으로는 Markdown 문법, 깨진 상대 경로, 중복 문서 ID, 메타데이터 유효성, 코드 예제 컴파일, 영문·한글 명세 동기화, 표준 라이브러리 API 문서와 실제 구현의 일치 여부 등이 있다.

---

## 9. 기존 문서 재구성 방안

현재 공개 저장소의 README에서 확인되는 주요 문서를 기준으로 다음과 같이 재분류할 것을 제안한다.

| 기존 문서 | 이동 또는 변경 방안 |
|---|---|
| `docs/development-plan.md` | `vision.md`, `roadmap/roadmap.md`, `archive/`로 분리 |
| `docs/milestone.md` | 기술 설계 추출 후 `roadmap/milestone.md`로 이동 |
| `docs/sprint-plan-4weeks.md` | `archive/historical-plans/`로 이동 |
| `docs/naming-review.md` | `archive/`로 이동하거나 ADR로 정리 |
| `docs/spec/avocet-spec.md` | 유지, 상세 명세와의 관계 명확화 |
| `docs/spec/avocet-spec.ko.md` | 유지, 영문 명세 동기화본으로 관리 |
| `docs/spec/grammar-ebnf.md` | 유지 |
| 기존 Pool 및 Handle 설계 문서 | `design/memory/pool-and-handle.md`로 통합 |
| 기존 메모리 관리 RFC | 원본 유지, 현행 설계를 `architecture/`, `design/`에 반영 |
| 기존 백엔드 RFC | 원본 유지, 현행 백엔드 구조 및 상세 설계 분리 |
| 기존 벤치마크 보고서 | `reports/benchmarks/`로 분류 |
| 기존 메모리 감사 보고서 | `reports/memory-audits/`로 분류 |
| 기존 릴리스 검증 보고서 | `reports/release-validation/`로 분류 |
| 초기 Aura 개발 계획서 PDF | `archive/initial-proposal/`로 이동 |

루트의 `README.md`, `AGENTS.md`, `CHANGELOG.md`는 현재 위치에 유지한다.

---

## 10. 문서 개편 추진 단계

| 단계 | 주요 작업 | 완료 조건 |
|---|---|---|
| Phase 1 | 기존 문서 전수 조사 | 문서별 목적, 유효성, 중복, 이동 대상 식별 |
| Phase 2 | 문서 정책 및 디렉터리 체계 수립 | 문서 분류 기준과 작성 템플릿 확정 |
| Phase 3 | 마일스톤 문서 정리 | 기술 설계와 개발 계획 완전 분리 |
| Phase 4 | 핵심 아키텍처 문서 작성 | 컴파일러, 런타임, 메모리 관리 구조 정립 |
| Phase 5 | 상세 설계 문서 통합 | 파편화된 설계 통합 및 중복 제거 |
| Phase 6 | 명세·설계·구현 정합성 검토 | 상충하는 규칙과 미구현 기능 식별 |
| Phase 7 | 품질 관리 체계 수립 | 테스트 전략, 성능 목표, 릴리스 기준 확정 |
| Phase 8 | 문서 관리 자동화 | CI 검증 및 AI 에이전트 문서 탐색 체계 구축 |

단순히 기존 문서의 파일 위치만 변경해서는 안 된다. 기존 설계 내용과 실제 구현이 일치하는지 검토하고, 서로 충돌하는 설계는 명시적으로 식별하여 해결해야 한다.

---

## 11. 최종 권장 방향

Avocet의 문서 체계에서 가장 핵심적인 디렉터리는 다음 다섯 가지이다.

| 핵심 디렉터리 | 정의 |
|---|---|
| **`spec/`** | Avocet이 보장하는 것 |
| **`architecture/`** | Avocet의 전체 시스템 구조 |
| **`design/`** | Avocet의 상세 구현 설계 |
| **`roadmap/`** | Avocet의 개발 계획 |
| **`quality/`** | Avocet의 완성도를 판단하는 기준 |

나머지 디렉터리는 이 다섯 가지 핵심 문서 체계를 지원하는 역할을 한다.

특히 `v0.1.0` 이후의 개발에서는 **Milestone-driven Development에서 Specification-driven 및 Design-driven Development로 전환**하는 것이 적절하다.

마일스톤을 완료하기 위해 기능을 구현하는 것이 아니라, 명세와 설계를 완성하고 이를 충족하는 구현을 검증한 결과로 마일스톤이 완료되어야 한다.

이번 제안은 공개 저장소의 README와 기존 Avocet 개발 논의를 기반으로 작성한 목표 구조이다. 현재 저장소의 모든 문서 본문을 전수 조사한 것은 아니므로, 실제 개편 시에는 기존 문서의 유효성과 중복 여부를 먼저 검토해야 한다. ADR 도입, 문서 ID 체계, YAML 메타데이터, `quality/`의 독립 구성 등은 장기적인 유지보수성과 AI 에이전트 활용을 고려하여 추가로 제안한 사항이다.

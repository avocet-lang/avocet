---
title: 시스템 전체 구조
id: ARCH-SYS-001
type: architecture
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-16
related: [ARCH-COMP-001, ARCH-RT-001, ARCH-AI-001, ADR-0003]
---

# 시스템 전체 구조

## 흐름

```text
.avo 소스 + Avocet.toml + C 헤더 / Python 스텁
        │
        ▼
 Lexer → Parser → AST
        │
        ▼
 HIR    이름 해석, 타입 검사와 추론, 트레이트, 계약
        │
        ▼
 MIR    배타적 접근 검사, 단형화, Perceus, FBIP, CoW, 탈출 분석
        │
        ▼
 공통 계약   Value Layout · 값 표현 · ABI 하강
        │
        ├── Cranelift       JIT(test), AOT(Debug, Release의 나머지 함수)
        ├── MLIR → LLVM     Release
        ├── MLIR → WASM     wasm32-wasip2
        └── MLIR → 장치 코드  PTX, SPIR-V, MSL
        │
        ▼
 링크   avocet-rt (+ avocet-hal, C 라이브러리)
```

`check`는 MIR 검사까지, `test`는 Cranelift JIT까지, `build`와 `run`은 링크까지 진행한다.

## 크레이트

| 크레이트 | 책임 | 내부 의존 |
| --- | --- | --- |
| `avocet-diag` | 진단 코드, 위치, AI-JSON, 패치 | 없음 |
| `avocet-abi` | 플랫폼 C 호출 규약의 집합체 분류 | 없음 |
| `avocet-pkg` | 매니페스트, 잠금 파일, 의존성 해석, `[native]` 병합 | 없음 |
| `avocet-lexer` | 토큰화 | diag |
| `avocet-parser` | 오류 복구 파서, AST, 포매터 | diag, lexer |
| `avocet-ffi` | C 헤더와 `.pyi` 투영, C 호출 계획 | abi |
| `avocet-hir` | 이름 해석, 타입, 계약, 공통 Value Layout | diag, ffi, lexer, parser, pkg |
| `avocet-mir` | CFG, 안전성 검사, 소유권과 최적화 패스 | diag, ffi, hir, parser (테스트: rt) |
| `avocet-codegen-cranelift` | JIT, AOT, 증분 캐시, 링커 호출 | hal, diag, ffi, hir, mir, parser, rt |
| `avocet-codegen-mlir` | MLIR 방언, LLVM, WASM, GPU 코드 | hal, diag, ffi, hir, mir, parser, rt |
| `avocet-mcp` | MCP 서버, 가상 버퍼 검사 | cranelift, diag, ffi, hal, hir, mir, parser, pkg |
| `avocet-lsp` | 언어 서버 | cranelift, diag, hir, mcp, mir, parser, pkg |
| `avocet-cli` | 명령줄과 전체 조립 | 대부분의 크레이트 |
| `avocet-rt` | 실행 파일에 링크되는 런타임 | ffi, hal |
| `avocet-hal` | GPU 드라이버 탐색과 디스패치 | 없음 |

`runtime/avocet-wasi`는 별도로 빌드해 저장소에 컴포넌트로 포함하는 WASI 시스템 런타임이다. 루트 워크스페이스 멤버가 아니다.

## 의존 규칙

- 프런트엔드는 백엔드를 알지 못한다. 타입의 크기와 배치는 `avocet-hir`의 공통 계산기에서 정하고 백엔드는 결과만 사용한다.
- C 호출 규약은 `avocet-abi` 한 곳에서 정한다. 백엔드는 분류 결과를 자기 IR로 옮긴다.
- 두 백엔드는 서로 의존하지 않는다. 섞어 링크할 때 필요한 심볼과 호출 규약은 [ABI 하강](../design/codegen/abi-lowering.md)에 정의한다.
- 컴파일러는 트리를 재귀로 순회한다. 파서가 트리의 높이를 8,192단계로 제한하고(`E1031`), `avocet` 명령과 MCP HTTP 서버는 그 높이에 필요한 스택을 가진 스레드(`avocet_diag::stack::with_compiler_stack`)에서 실행된다. 트리를 순회하는 스레드를 새로 만들면 같은 함수를 사용한다. 인라인 테스트는 별도의 8 MiB 스레드에서 실행한다.
- 진단은 `avocet-diag`의 코드로만 보고한다. CLI, LSP, MCP는 같은 결과를 다른 형식으로 전달한다.

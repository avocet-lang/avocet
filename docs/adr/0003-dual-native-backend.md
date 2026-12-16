---
title: Cranelift와 LLVM 이중 백엔드
id: ADR-0003
type: adr
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-16
related: [RFC-0003, ARCH-COMP-001, DESIGN-CG-003, DESIGN-CG-004]
---

# ADR-0003: Cranelift와 LLVM을 함께 사용한다

## Context

개발 중에는 밀리초 단위의 컴파일과 테스트가 필요하고, 배포할 때는 C에 가까운 실행 속도가 필요하다. 백엔드 하나로 두 요구를 만족하기 어렵다.

## Decision

같은 MIR에서 두 경로로 나눈다.

- `test`와 Debug는 Cranelift를 사용한다. Rust 라이브러리라서 외부 도구가 필요 없다.
- Release는 MLIR 표현을 거쳐 외부 LLVM 도구의 `-O3`를 사용한다. MLIR은 Rust 자료 구조와 텍스트 방출로 구현하고 MLIR 라이브러리에 링크하지 않는다.
- Release는 함수 단위로 두 백엔드를 섞는다. LLVM이 하강할 수 없는 함수만 Cranelift로 만든다.

## Alternatives

| 대안 | 채택하지 않은 이유 |
| --- | --- |
| LLVM만 사용 | 개발 중 컴파일이 느리고 모든 환경에 LLVM이 필요하다. |
| Cranelift만 사용 | 최적화 수준이 낮다. [0.1.1 측정](../reports/release-validation/v0.1.1-release-gate.md#성능)에서 `tree_update`와 `cow_loop`의 LLVM 실행 시간이 절반 이하였다. |
| 프로그램 전체를 한 백엔드로 | 함수 하나 때문에 전체가 Cranelift로 돌아갔다(0.1.0의 동작). |

## Consequences

- 두 백엔드의 결과가 같아야 한다. [공통 배치](0006-common-value-layout.md)와 [백엔드 일치 기준](../quality/backend-parity.md)이 필요하다.
- 섞어 링크하려면 함수 심볼과 호출 규약이 같아야 한다.
- LLVM 도구가 없으면 Release도 Cranelift로 빌드하고 경고한다. 이 자동 전환을 없앨지는 [백로그](../roadmap/backlog.md)에서 다룬다.

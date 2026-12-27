---
title: 컴파일러 구조
id: ARCH-COMP-001
type: architecture
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-16
related: [ARCH-SYS-001, DESIGN-MIR-001, DESIGN-CG-003, DESIGN-CG-004, DESIGN-CG-005, ADR-0003, RFC-0003]
---

# 컴파일러 구조

## 단계별 책임

| 단계 | 입력 → 출력 | 책임 |
| --- | --- | --- |
| 렉서, 파서 | 소스 → AST | 오류를 만나도 계속 분석해 진단을 모은다. 금지 구문을 `E101x`로 구분한다. |
| HIR | AST → 타입이 정해진 HIR | 이름 해석, 타입 추론, 트레이트 제약, 완전성 검사, 공개 시그니처의 비공개 타입(`E4028`), `await` 없는 비동기 호출(`E4029`), C·Python 심볼 투영 |
| MIR 하강 | HIR → CFG | 배타적 접근(`E2041`)과 불변성(`E2042`), FFI와 커널 안전성, 구조적 동시성 검사 |
| MIR 변환 | CFG → 소유권이 명시된 CFG | 단형화, `dup`/`drop` 삽입, 재사용, CoW, 스택 승격 |
| 코드 생성 | CFG → 오브젝트 | 공통 계약에 따라 타깃 코드로 하강 |
| 링크 | 오브젝트 → 실행 파일 | 런타임과 C 라이브러리 연결, `runtime-files` 복사 |

MIR 패스의 순서와 순서가 정해진 이유는 [최적화 파이프라인](../design/mir/optimization-pipeline.md)에 있다.

## 백엔드 선택

| 명령 | 백엔드 |
| --- | --- |
| `avocet test` | Cranelift JIT |
| `avocet build`, `avocet run` | Cranelift AOT |
| 위 명령에 `--release` | 하강할 수 있는 함수는 LLVM `-O3`, 나머지는 Cranelift. 두 오브젝트를 함께 링크한다. |
| `--emit-obj`, 네이티브 교차 타깃, LLVM 도구가 없는 환경 | Cranelift |
| `--target wasm32-wasip2` | MLIR을 거치는 자체 WASM 인코더 |
| `--fat`, `--strict-gpu` | 위 호스트 코드에 장치 코드를 추가 |

Release에서 Cranelift에 남은 함수는 이유와 함께 경고한다. 선택 규칙은 [LLVM Release](../design/codegen/llvm.md)에 있다.

## 모듈과 증분 컴파일

작업 공간은 모듈 단위로 컴파일한다. `salsa` 질의가 파일별 AST, 모듈 인터페이스, HIR, MIR을 기억한다. 모듈 인터페이스에는 함수 본문과 소스 위치가 없으므로, 본문만 바꾸면 이 모듈을 가져오는 다른 모듈은 다시 분석하지 않는다. Debug 빌드는 함수의 MIR 지문이 바뀐 것만 다시 생성한다. 측정 결과는 [증분 빌드 보고서](../reports/benchmarks/week24-incremental-build-10k-lines.md)에 있다.

다른 모듈의 제네릭 함수는 호출하는 쪽이 필요한 타입 인자를 요청하고, 정의한 모듈이 인스턴스를 만든다. [제네릭과 타입 추론](../design/frontend/generics-and-type-inference.md)

## 검사와 실행의 일치

`check`를 통과한 프로그램은 JIT, Debug, Release에서 코드 생성이나 링크에 실패하지 않아야 한다. 구현되지 않은 조합은 코드 생성 전에 `E4017`로 보고한다. 이 규칙은 [언어 명세 준수 기준](../quality/language-conformance.md)에서 검사한다.

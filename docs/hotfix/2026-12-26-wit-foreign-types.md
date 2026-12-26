# Hotfix: WASM 공개 함수가 다른 모듈의 타입을 쓰지 못함

상태: `draft` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

진입 모듈의 `pub fn`이 다른 모듈의 타입을 받거나 돌려주면 `wasm32-wasip2` 빌드와 `check`가 `WIT verify error: name 'out' is not defined`로 실패한다. 오류 위치는 파일의 첫 줄이고, 오류 한 건이 여러 `E4017`로 나뉘어 보인다.

### 기대 동작

그 타입을 WIT에 싣거나, 지원하지 않는 함수의 위치에 `E4017` 한 건을 보고한다.

### 재현

```avocet
// lib.avo
pub struct Out { pub n: i64 }

// main.avo
use lib
pub fn give(x: lib.Out) -> i64 { return x.n }
pub fn main() { println(1) }
```

`avocet check --target wasm32-wasip2 main.avo`가 실패한다. 네이티브는 정상이다. 다른 모듈의 함수 호출을 지원하기 전의 빌드도 같은 오류를 낸다. (Windows x86-64)

## 영향과 원인

- 영향받는 타깃: WASM.
- 원인: [`wit.rs`](../../crates/avocet-codegen-mlir/src/wit.rs)는 진입 모듈이 선언한 타입과 일부 표준 라이브러리 레코드만 WIT에 정의한다.

## 범위

### 포함

- 공개 시그니처에서 직접·간접으로 쓰는 다른 모듈의 레코드와 enum, 소스 위치가 있는 진단.

### 제외

- 여러 WIT 인터페이스나 컴포넌트로 나누는 링크.

## 관련 계약과 설계

- 설계: [WASM](../design/codegen/wasm.md). 다른 모듈 타입의 WIT 이름과 충돌 규칙은 설계에 없으므로 먼저 정한다.
- 관련: [WIT 공개 이름 충돌](completed/2026-12-26-wit-name-collisions.md)

## 수정 계획

1. [ ] 공개할 타입의 범위와 WIT 이름, 충돌 진단을 설계 문서에 정한다.
2. [ ] 구현하고 WIT와 실행 테스트를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램의 WASM `check`와 빌드 | 성공, WIT에 타입 정의 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: WIT 이름 충돌 검사와 canonical ABI 래퍼.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

# Hotfix: WASM 다른 모듈 함수 호출

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

`wasm32-wasip2` 빌드는 다른 모듈의 함수를 호출하는 프로그램을 거부한다. 빌드 오류는 `unsupported wasm32-wasip2 operations: builtin call to lib.n`처럼 내부 이름을 보이며 소스 위치가 없다. [타깃 지원](../../reference/target-support.md)에 이 제한이 없었다.

### 기대 동작

여러 모듈로 나눈 프로그램이 네이티브와 같은 결과를 낸다. 지원하기 전에는 호출 위치에 `E4017`을 보고한다.

### 재현

```avocet
// lib.avo
pub fn n() -> i64 { return 41 }

// main.avo
use lib
pub fn main() { println(lib.n()) }
```

`avocet run main.avo`는 `41`을 출력한다. `avocet build --target wasm32-wasip2 main.avo`는 위 오류로 실패한다. 제네릭 함수도 `builtin call to lib.pick$i64`로 실패한다. (Windows x86-64)

## 영향과 원인

- 영향받는 타깃: WASM. 다른 모듈의 상수는 지원한다.
- 원인 판단: CLI의 WASM 빌드는 진입 모듈의 MIR 하나만 하강하므로 다른 모듈의 함수 본문이 없다.
- 아직 지원하지 않는 기능이다. 소스 위치 없는 오류는 진단 결함이다.

## 범위

### 포함

- 단일 파일의 이웃 모듈과 워크스페이스 패키지의 함수·메서드·제네릭 인스턴스 호출, 레코드 전달, 호출 위치 진단.

### 제외

- 여러 컴포넌트로 나눈 링크와 WIT `import`.

## 관련 계약과 설계

- 설계: [WASM](../../design/codegen/wasm.md). 여러 모듈을 코어 모듈 하나로 링크하는 방식을 이 작업에서 정했다.

## 수정 계획

1. [x] 모듈 링크 방식, 심볼 이름과 WIT 공개 범위를 설계 문서에 정했다.
2. [x] [`wasm_link.rs`](../../../crates/avocet-codegen-mlir/src/wasm_link.rs)에 구현하고 네이티브 비교 테스트를 추가했다.
3. [x] 도달한 다른 모듈 본문의 미지원 기능을 그 모듈의 소스 위치에 `E4017`로 보고한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례와 조합 | `cargo nextest run -p avocet-cli --test wasm_cross_module_e2e` | 네이티브와 같은 출력, 트랩 코드, 진단 위치, WIT 공개 범위 | 8개 통과 |
| 관련 크레이트 | `cargo nextest run`(`avocet-hir`, `-mir`, `-codegen-cranelift`, `-codegen-mlir`, `-mcp`, `-lsp`) | 실패 0건 | 301개 통과, 4개 제외 |
| `mlir` 없는 빌드 | `cargo check -p avocet-cli --no-default-features` | 경고 0건 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 문제 0건 |

전체 회귀는 `tools/run-local-tests.py`로 따로 실행한다. 이 문서를 쓸 때는 실행 전이다. Linux와 macOS도 실행하지 않았다.

## 결과

이웃 파일과 워크스페이스 패키지의 함수, 메서드, 트레이트 구현, 제네릭 인스턴스를 WASM에서 호출할 수 있다. 조사하면서 찾은 다음 결함은 따로 등록했다.

- [같은 이름의 제네릭 메서드가 충돌함](../2026-12-26-generic-method-symbols.md)
- [WASM 공개 함수가 다른 모듈의 타입을 쓰지 못함](../2026-12-26-wit-foreign-types.md)

## 위험과 복구

- 회귀 가능성이 있는 영역: 위 범위의 하강 경로와 이를 공유하는 백엔드.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

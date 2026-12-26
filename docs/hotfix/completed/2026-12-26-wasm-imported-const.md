# Hotfix: WASM 다른 모듈 const

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

`wasm32-wasip2`는 다른 모듈의 `const`를 읽는 모든 프로그램을 `unsupported wasm32-wasip2 operations: avocet.const_ref`로 거부했다. 조사 중 같은 원인의 문제를 더 찾았다(모두 Windows x86-64에서 재현).

| 사례 | 네이티브 | WASM |
| --- | --- | --- |
| 본문, 필드·인자 기본값에서 `lib.N` | 정상 | 거부 |
| `const M: i64 = lib.N * 2`(모듈·지역 상수) | `E4017` | 거부 |
| `requires n < lib.N` | Debug 정상, LLVM Release 거부 | 거부 |
| `requires n < N`(같은 모듈) | LLVM Release 거부 | 거부 |
| `const U: u64`의 최댓값과 `U > 5`(같은 모듈) | `true` | `false` |
| `invariant v < D`(같은 모듈의 상수) | `E4017` | 검사하지 않음 |

### 기대 동작

상수를 어디에 쓰든, 어느 모듈이 정의했든 네 백엔드가 같은 값을 쓴다. 상수 초기화식의 산술 오류는 컴파일할 때 보고한다.

## 영향과 원인

- `ModuleExport`가 상수의 타입과 위치만 싣고 값은 싣지 않았다. 네이티브는 본문의 참조만 프로젝트 전체 MIR로 따로 풀었고, 진입 모듈의 MIR만 받는 WASM은 값을 알 수 없었다.
- WASM 하강은 상수 참조를 읽을 때 리터럴로 풀었지만, 피연산자의 부호를 정하는 코드는 `ConstRef`를 몰라 `u64`를 부호 있는 수로 비교했다.

## 범위

### 포함

- 다른 모듈 상수의 값 전달과 모든 백엔드의 사용 위치, 계약식과 `invariant`가 읽는 상수, WASM의 `u64` 상수 비교.

### 제외

조사하면서 찾은 다음 결함은 따로 등록했다.

- [WASM이 구조체 invariant를 검사하지 않음](2026-12-26-wasm-invariant-unchecked.md)
- [직접 import하지 않은 모듈의 레코드 invariant 검사 누락](../2026-12-26-transitive-record-invariant.md)
- [네이티브가 상수를 리스트 인덱스로 쓰는 코드를 거부함](2026-12-26-const-list-index.md)
- [WASM 다른 모듈 함수 호출](2026-12-26-wasm-cross-module-calls.md)

## 관련 계약과 설계

- 설계: [WASM](../../design/codegen/wasm.md), [증분 네이티브 선택](../../design/tooling/incremental-native-selection.md)
- 현재 범위: [타깃 지원](../../reference/target-support.md#언어-기능)
- 명세의 상수 규칙은 바뀌지 않아 고치지 않았다.

## 수정 계획

1. [x] 사례별로 네 백엔드의 현재 결과를 기록했다.
2. [x] `ModuleExport`가 계산된 리터럴을 싣고, HIR과 MIR이 `imported_consts`로 보관한다.
3. [x] Cranelift, LLVM, WASM이 이 목록을 쓰게 하고 네이티브의 별도 경로(`inline_imported_consts`, `project_consts`, `prepare_module_mir`)를 지웠다.
4. [x] `invariant`의 상수는 정의한 모듈의 값으로 미리 치환한다. WASM은 하강 전에 CFG의 상수를 리터럴로 바꾼다.
5. [x] 회귀 테스트와 문서를 갱신했다.

## 검증 및 완료 조건

Windows x86-64, Wasmtime CLI와 LLVM이 있는 환경에서 실행했다.

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본 사례 | `cargo nextest run -p avocet-cli --test imported_const_e2e` | JIT, Debug, Release, WASM 일치, 워크스페이스 패키지, 캐시 갱신, 컴파일 오류, `invariant` | 6개 통과 |
| 증분 검사 | `mcp_sibling_modules_tests`의 `a_changed_imported_constant_is_checked_again` | 값만 바뀌어도 가져온 모듈을 다시 검사 | 통과 |
| 관련 크레이트 | `cargo nextest run`(`avocet-hir`, `-mir`, `-codegen-cranelift`, `-codegen-mlir`, `-mcp`, `-lsp`) | 실패 0건 | 300개 통과, 4개 제외 |
| 관련 CLI E2E | WASM, 모듈·패키지, 캐시, Release, 정수, 계약 테스트 | 실패 0건 | 418개 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 문제 0건 |

전체 워크스페이스 회귀, Linux와 macOS는 실행하지 않았다.

## 결과

다른 모듈의 스칼라와 `str` 상수를 네 백엔드가 같은 값으로 쓴다. 다른 모듈의 상수로 만든 상수도 동작하고, 그 초기화식의 오버플로와 0으로 나누기는 `E3021`과 `E3020`으로 컴파일할 때 보고한다.

# Hotfix: WASM `build`의 하강 오류에 소스 위치가 없음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-27`

## 문제

### 현재 동작

`wasm32-wasip2`가 지원하지 않는 본문을 `check`는 `E4017`과 소스 위치로 알린다. `build`는 일부 오류만 같은 진단으로 바꾸고, 나머지는 함수 이름만 든 일반 텍스트로 출력한 뒤 종료 코드 2로 끝난다. `--error-format=ai-json`을 주어도 JSON 대신 이 텍스트가 나온다.

### 기대 동작

같은 소스에 대해 `build`와 `check`가 같은 코드, 위치, 출력 형식, 종료 코드로 거부한다.

### 재현

```avocet
// lib.avo
pub fn ok() -> i64 { return 1 }

pub fn bad(xs: [i64]) -> i64 {
    let ys = std.par.map(xs, |x| x * 2)
    return ys[0]
}
```

```avocet
// main.avo
use lib

pub fn main() { println(lib.ok() + lib.bad([1, 2])) }
```

```text
> avocet check --target wasm32-wasip2 main.avo
error[E4017]: Target 'wasm32-wasip2' cannot lower this module: bad: unsupported wasm32-wasip2 operations: avocet.closure, avocet.kernel_apply
  (lib.avo:3:8, 종료 코드 1)

> avocet build --target wasm32-wasip2 main.avo
error: WebAssembly (wasm32-wasip2) lowering failed: lib.bad: unsupported wasm32-wasip2 operations: avocet.closure, avocet.kernel_apply
  (위치 없음, 종료 코드 2)
```

본문에서 `std.db.sqlite`나 `await task.sleep_ms(1)`을 쓸 때와, 진입 모듈의 비공개 함수에서 `std.db.acquire`를 쓸 때도 같은 차이가 난다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: `wasm32-wasip2`로 빌드하는 사용자, `build`의 JSON 진단을 읽는 도구. 네이티브 타깃은 해당하지 않는다.
- 원인: `build`는 오류 문자열에 정해 둔 연산 이름(`avocet.closure_new`, `$closure$` 등)이 있을 때만 진단으로 바꾼다. 목록에 없는 오류는 그대로 출력한다.
- 근거: [`main.rs`](../../crates/avocet-cli/src/main.rs)의 `emit_wasm_artifacts`가 이 목록을 갖고 있다. 같은 파일의 `wasm_lowering_diagnostics`는 `check`에서 이미 위치를 찾아 변환한다.
- 명세상 제한인지 구현 결함인지: 연산을 지원하지 않는 것은 문서화된 제한이고, `build`와 `check`의 진단이 다른 것은 구현 결함이다.

## 범위

### 포함

- `build --target wasm32-wasip2`의 하강 오류를 진단으로 바꾸는 경로
- 일반 출력과 `--error-format=ai-json`, 종료 코드

### 제외

- `std.par`, `std.db`, `task` 등의 WASM 지원 추가
- 진단 코드의 추가나 변경
- 사용자 소스와 관계없는 도구·환경 오류(파일 쓰기 실패 등)의 형식

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [WASM 코드 생성](../design/codegen/wasm.md)
- 기존 회귀 테스트·사례:
  - [`wasm_cross_module_e2e.rs`](../../crates/avocet-cli/tests/wasm_cross_module_e2e.rs): `std.par` 커널의 위치를 `check`에서만 검사한다.
  - [`stdlib_db_e2e.rs`](../../crates/avocet-cli/tests/stdlib_db_e2e.rs): `build`의 현재 텍스트를 기대하는 단언이 있어 갱신이 필요할 수 있다.
  - [`wasm_function_values_e2e.rs`](../../crates/avocet-cli/tests/wasm_function_values_e2e.rs): 함수 값에서 `check`와 `build`의 일치를 검사한다.

## 수정 계획

1. [ ] `emit_wasm_component`가 돌려주는 오류를 소스 때문에 생긴 것과 도구·환경 때문에 생긴 것으로 나눈다.
2. [ ] 소스 때문에 생긴 오류는 문자열 목록으로 고르지 않고 모두 `check`와 같은 변환을 거치게 한다.
3. [ ] 위 재현 사례들에서 `check`와 `build`의 진단이 같은지 검사하는 테스트를 추가하고, 커널 사례의 `build` 검사를 되살린다.
4. [ ] WASM 설계 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 네 가지 입력의 `check`와 `build` | 코드, 위치, 종료 코드가 같음 | 미실행 |
| JSON 출력 | `build --error-format=ai-json` | 스키마에 맞는 `E4017` 진단 | 미실행 |
| 관련 회귀 | `wasm_cross_module_e2e`, `wasm_function_values_e2e`, `stdlib_db_e2e`, `wasm_cli_e2e`, `cli_check_target_e2e` | 모두 통과 | 미실행 |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 통과 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 도구·환경 오류를 소스 오류로 잘못 알리는 것, 같은 오류를 두 번 출력하는 것
- 실패 시 복구 또는 변경 되돌리기: `build`의 진단 변환만 되돌리면 된다. 생성되는 산출물에는 영향이 없다.
- 배포 순서나 호환성 제약(해당 시): 이 오류들의 종료 코드가 2에서 1로 바뀌므로 변경 기록에 적는다.

## 결과

등록만 했다. 구현과 검증은 수행하지 않았다.

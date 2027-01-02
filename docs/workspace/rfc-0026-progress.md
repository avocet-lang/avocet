# RFC-0026 구현 진행 상황

작성일: 2027-01-02 · 최종 갱신: 2027-01-02 · 상태: **완료 (`#444`~`#452` 9/9 완료, `hotfix` 브랜치 로컬 커밋 완료)**

> 모든 남은 작업(B1b Cranelift JIT·AOT, B2 LLVM·WASM, C 캐시 재검증, D 성능·SIMD·GPU 비교, E 3단계 `std.mime.from_extension` 이전, 문서 정리, 전체 워크스페이스 회귀)을 `#444`~`#452` 이슈로 분할해 완료했다. 상세 결과는 [최종 통합 검증 보고서](../reports/rfc-0026-final-windows-validation.md)를 참고한다.

[RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)의 남은 작업을 VS Code의 Codex 세션에 맡기고, Claude Code가 검토와 커밋을 맡아 진행했다. PC를 끄기 전의 상태와 이어서 할 일을 적는다. 규칙과 설계는 [설계 문서](../design/stdlib/declarations-and-bindings.md)와 [ADR-0037](../adr/0037-stdlib-avocet-bodies-and-call-site-locations.md)이 정한다.

## 요약

- **2단계는 끝나지 않았다.** 호출 위치를 함수에 전달하는 코드는 있지만, 오류 메시지에는 아직 쓰지 않는다.
- 이 문서까지의 변경은 `hotfix`에 커밋했고 푸시하지 않았다. 전체 회귀를 통과하지 않은 **중간 커밋**이다.
- 다음 작업은 [B1b](#다음-codex-지시문-b1b)다. 지시문은 아직 Codex에 보내지 않았다.

| 작업 | 상태 | 남은 일 |
| --- | --- | --- |
| A. WASM `std.par` | 구현됨 | 마지막 전체 회귀 |
| B1a. 호출 위치를 숨은 인자로 전달 | 구현됨 | 마지막 전체 회귀, `--dump-mir` 출력 확인 |
| B1b. Cranelift JIT·AOT의 위치 출력 | 시작 전 | 전부 |
| B2. LLVM·WASM의 위치 출력 | 시작 전 | 전부 |
| C. 캐시 무효화 | B1a 이전 코드에서 통과 | B가 끝난 뒤 다시 확인 |
| D. 성능과 SIMD·GPU 유지 | 기준 컴파일러의 GPU 실행만 확인 | 전후 비교 전부 |
| E. 3단계(기존 함수의 본문 이전) | 시작 전 | A–D를 검증한 뒤 시작 |

## 끝난 작업

### A. WASM `std.par`

WASM 타깃에서는 `map`, `zip_map`, `reduce`를 CFG를 만들기 전에 일반 MIR 반복문으로 바꾼다. 네이티브에서 커널로 표현할 수 없는 호출에 쓰던 `run_as_loop`([`par_kernel.rs`](../../crates/avocet-mir/src/par_kernel.rs))를 함께 쓰므로, 링커가 MIR 본문을 비워도 문제가 없다. 네이티브의 SIMD·GPU 경로는 바꾸지 않았다.

- 새 테스트: [`stdlib_par_wasm_e2e.rs`](../../crates/avocet-cli/tests/stdlib_par_wasm_e2e.rs) 6개. Codex가 Windows와 WSL에서 실행해 통과했다.
- 테스트에 없는 프로그램(구조체 메서드, 중첩 호출, `bool`·`u8` 커널)도 JIT, Debug, Release, WASM의 출력이 같았다. 0으로 나누는 트랩은 네 곳 모두 같은 줄·열을 가리켰다.
- 근거: [WASM 검증 보고서](../reports/rfc-0026-wasm-par-validation.md)

### B1a. 호출 위치 전달

새 공통 MIR 패스 [`call_site.rs`](../../crates/avocet-mir/src/call_site.rs)가 위치가 필요한 `std` 본문 함수에 숨은 `u32` 매개변수 `$call_site`를 추가한다.

- 대상은 계약, 트랩할 수 있는 연산, 대상 함수의 호출을 따라 계산한다. 함수 이름 목록은 쓰지 않는다.
- 사용자 호출은 상수를, `std` 안의 중첩 호출은 받은 값을 넘긴다. 함수 값은 래퍼가 위치를 넘기고, 비동기 함수는 프레임에 보존한다.
- 식별자는 상위 12비트가 모듈 번호, 하위 20비트가 모듈 안 번호다. 0은 알 수 없는 위치다.
- 정의와 호출의 인자 수가 다르면 코드 생성 전에 내부 오류로 막는다(`verify_project`).

Codex는 이 작업의 마지막 확인 중 사용 한도로 끊겼다. 그 뒤 현재 트리에서 `cargo check --workspace --all-targets`와 [아래 E2E](#검증-상태)가 통과했다.

### 그 밖의 변경

- JIT 테스트 실행기가 다른 모듈의 호출 위치를 버리던 문제를 고쳤다([`runtime.rs`](../../crates/avocet-codegen-cranelift/src/runtime.rs)).
- 배포 패키지만으로 `std` 본문을 실행하는 스모크 검사를 추가했다([보고서](../reports/rfc-0026-stage-2-package-smoke-windows.md)).
- 본문이 다른 컴파일러 두 개로 캐시를 검사하는 [도구](../../tools/verify-stdlib-body-cache.py)를 추가했다([보고서](../reports/rfc-0026-cache-and-gpu-baseline-windows.md)).
- `docs/rfcs/README.md`의 GitHub 이슈 이관 기록은 RFC-0026 구현과 별개인 변경이다.

## 검증 상태

현재 트리에서 `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`로 실행해 모두 통과했다: `stdlib_bodies_e2e`, `stdlib_par_wasm_e2e`, `stdlib_contracts_e2e`, `stdlib_declarations_e2e`, `wasm_cross_module_e2e`, `wasm_build_diagnostics_e2e`, `stdlib_db_e2e`, `language_function_value_storage_e2e`.

**전체 회귀는 현재 트리에서 실행하지 않았다.** 작업 A 직후 Codex가 샌드박스 안에서 실행한 결과는 2,056개 통과, 34개 실패, 21개 건너뜀이었다.

| 실패 | 건수 | 확인 결과 |
| --- | --- | --- |
| `wasm_cli_e2e` | 29 | 샌드박스 밖에서 113개 모두 통과. 샌드박스 안에서 실패한 원인은 모름 |
| `avocet-pkg`의 HTTPS 인증서 테스트 | 1 | 샌드박스에서 인증서를 쓸 수 없었다(`SEC_E_NO_CREDENTIALS`). 밖에서는 통과 |
| `memory_assert_operand_e2e` | 1 | 다시 실행하니 통과. 처음 실패한 원인은 모름 |
| `wasm_build_diagnostics_e2e` | 1 | 작업 A 때문에 생김. 수정함 |
| `stdlib_db_e2e` | 1 | `f58e0d86`에서도 실패. 진단을 묶은 `392f41d6`에 맞춰 기대값을 수정함 |
| LSP 표준 라이브러리 선언 테스트 | 1 | `f58e0d86`에서도 실패. 본문 허용에 맞춰 수정함. Codex가 통과로 보고 |

## 남은 작업

1. **B1b:** 아래 지시문대로 Cranelift JIT·AOT가 사용자 파일의 줄·열을 출력하게 한다.
2. **B2:** LLVM Release와 WASM에서 같은 위치를 출력한다.
3. **C 재확인:** `tools/verify-stdlib-body-cache.py`를 B가 끝난 컴파일러로 다시 실행한다.
4. **D:** `f58e0d86`과 RFC 적용 이전 버전을 기준으로 RFC의 2단계 성능 항목과 위치 전달 비용을 네 백엔드에서 비교한다. 측정 중에는 다른 작업을 실행하지 않는다.
5. **E:** RFC의 이전 조건을 만족하는 함수만 옮긴다. 만족하는 함수가 없으면 근거만 남긴다.
6. **문서 정리:** 설계 문서, ADR-0037, [2단계 보고서](../reports/rfc-0026-stage-2-windows-validation.md)에는 숨은 인자를 구현하지 않았다는 설명이 남아 있다. B가 끝나면 실제 구현에 맞춘다.
7. **전체 회귀와 커밋:** 샌드박스 밖에서 `cargo nextest run --workspace`를 한 번 실행한다. 통과하면 남은 변경을 커밋하고, [이슈 #436](https://github.com/avocet-lang/avocet/issues/436)과 Project #2의 상태를 갱신한다.

### 확인이 필요한 결정

- **3단계 승인:** RFC와 ADR-0037은 3단계를 따로 승인한다고 적고 있다. 2027-01-02 Codex 세션의 "RFC-0026 의 3단계를 진행하라"는 사용자 지시를 승인으로 보고 계획에 넣었다. 승인이 맞으면 두 문서에 기록한다.
- **푸시:** `hotfix`의 커밋은 푸시하지 않았다. 푸시와 병합은 사용자에게 먼저 확인한다.

## 재개 방법

1. `hotfix` 브랜치에서 `git log`로 이 문서를 추가한 커밋이 있는지 확인한다.
2. VS Code에서 Codex 세션 `01a2d42b-0aa1-76b2-9760-a0486b8a7169`를 연다.
3. Claude Code에 "`docs/workspace/rfc-0026-progress.md`를 읽고 RFC-0026 작업을 이어서 진행하라"고 지시한다. 직접 진행하려면 아래 지시문을 Codex 창에 붙여 넣는다.

- **사용 한도:** Codex의 5시간 한도가 이날 두 번 소진됐다. 다음 초기화는 2027-01-02 19:53이다.
- **지시 전달:** 세션이 VS Code에 열려 있으면 `codex queue --thread <세션> --message "<지시문>"`을 쓴다. `codex exec resume`은 거부된다.
- **지시 범위:** 한 턴에 산출물 하나만 맡긴다. 여러 항목을 함께 맡긴 턴에서는 쉬운 항목만 끝나고 핵심 구현이 남았다.
- **기준 소스와 빌드:** `target/rfc0026-baseline-f58e0d86`에 기준 소스가, `target/rfc0026-baseline-build`에 기준 Release 컴파일러가 있다. `cargo clean`을 실행하면 지워진다.

## 다음 Codex 지시문 (B1b)

````markdown
이번 턴의 산출물은 하나다. **Cranelift JIT와 AOT의 트랩이 `$call_site`를 받아 파일:줄:열로 출력하게 한다(B1b).** LLVM·WASM 출력, 성능 측정, 3단계는 이번 범위가 아니다.

직전 턴의 B1a(`crates/avocet-mir/src/call_site.rs`)는 사용 한도로 끊겼지만 완성된 상태다. Claude Code가 코드를 검토했고 워크스페이스 `cargo check --all-targets`와 관련 E2E 8개 스위트(LLVM·Wasmtime 필수)가 모두 통과했다. 다시 만들지 말고 그 위에 작업하라.

## 만들 것
1. **AOT 표.** `MirProgram.call_sites`를 모아 진입 객체에 읽기 전용 데이터로 넣는다. 항목은 식별자, 파일 이름, 줄, 열이다. 객체 캐시가 적중해도 이 표는 항상 현재 소스로 다시 만든다.
2. **AOT 트랩.** `$call_site`가 있는 함수의 모든 트랩(계약, 정수 연산, 시프트, clamp, 인덱스 범위, Pool)은 그 값을 런타임 트랩 함수에 넘긴다. 런타임은 트랩이 났을 때만 표를 찾는다. 기존 런타임 심볼의 시그니처는 바꾸지 말고 필요하면 새 심볼을 추가한다. `runtime_abi.rs`와 `verify-bindings`의 ABI 표를 함께 갱신한다.
3. **std 쪽 위치.** AOT도 `std` 계약이나 트랩의 파일 이름·줄·열을 출력한다. `BodySource`에 소스가 있다.
4. **JIT.** `std` 본문의 트랩은 `CURRENT_CALL_SITE` 대신 `$call_site`를 쓴다. 사용자 함수의 기존 경로는 바꾸지 않는다.
5. **출력 규칙.** `requires` 위반: 주 위치는 사용자 호출, 보조 위치는 `std` 계약. 내부 트랩과 `ensures` 위반: 기존 주 위치 유지, 호출 위치를 보조로 추가. 식별자가 0이거나 표에 없으면 위치를 생략한다. `$call_site`가 없는 기존 트랩의 출력 형식은 바꾸지 않는다.

## 완료 확인 (새 E2E 테스트)
- `par.dot_f64` 길이 불일치가 `avocet run`, `avocet test`, `avocet build` 산출물에서 같은 주·보조 위치를 출력한다: 단일 파일, 다른 모듈의 호출, 서로 다른 두 호출, 성공 뒤 실패, 함수 값, `std` 안의 중첩 호출.
- 개발용 카탈로그로 `ensures` 위반, 내부 정수 오버플로, 비동기 본문의 재개 후 트랩을 확인한다.
- Debug 객체 캐시가 적중한 상태에서 호출 앞에 빈 줄을 넣고 다시 빌드하면 새 줄 번호가 나온다. 캐시가 실제로 재사용됐는지도 출력으로 확인한다.
- 사용자 함수만 있는 프로그램의 CLIF가 그대로이고, 숨은 인자가 있는 함수의 정상 경로에 표 조회·힙 할당·RC가 늘지 않음을 CLIF로 확인한다.
- B1a 확인 중 남은 것: `avocet check --dump-mir`에서 `par.dot_f64`의 `$call_site` 매개변수와 인자를 보고에 붙인다.
- 관련 E2E(`stdlib_bodies`, `stdlib_contracts`, `stdlib_declarations`, `stdlib_par_wasm`, `wasm_cross_module`, `packages_object_cache`, `language_attributes_inline_semantics`), `avocet-codegen-cranelift`·`avocet-rt`·`avocet-mir`·`avocet-mcp` 테스트, clippy, fmt, `cargo xtask std check`·`verify-bindings`가 통과한다. 새 E2E는 WSL에서도 통과한다.

코드와 테스트를 먼저 끝내고 설계 문서는 마지막에 실제 구현에 맞춘다. 빌드는 한 번에 끝낸 뒤 독립적인 테스트 실행 파일을 동시에 실행하라. 전체 회귀, 커밋, `git add`는 하지 않는다.
````

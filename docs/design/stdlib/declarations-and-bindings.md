---
title: 표준 라이브러리 선언과 내장 구현의 연결
id: DESIGN-STD-002
type: design
status: active
implementation: verified
since: v0.1.9
last-reviewed: 2027-01-02
related: [RFC-0026, ADR-0036, ADR-0037, DESIGN-STD-001, DESIGN-MIR-005, DESIGN-MEM-006]
---

# 표준 라이브러리 선언과 내장 구현의 연결

## Overview

`stdlib/std/*.avo`는 `std` 모듈의 함수와 타입에 대한 유일한 정의다. 컴파일러는 이 파일을 바이너리에 내장하고, 프로세스마다 한 번 읽어 카탈로그를 만든다. 타입 검사, 심볼 인덱스, 문서, LSP, MCP가 같은 카탈로그를 읽는다. 실행되는 코드는 런타임 함수이거나 컴파일러가 호출마다 생성한 코드다.

## Goals and Non-goals

- 시그니처, 필드, 계약을 한 곳에만 적는다. 구현과 어긋나면 CI가 실패한다.
- 연결된 함수의 계약을 일반 함수의 계약과 같은 의미로 검사한다.
- 내장 `std` 모듈의 `pub fn` / `fn` Avocet 본문을 사용하는 프로그램에 한해 함께 컴파일하고, 호출 위치 전달이 필요한 `std` 본문 함수에 숨은 `u32` 위치 식별자를 전달한다([ADR-0037](../../adr/0037-stdlib-avocet-bodies-and-call-site-locations.md)).
- 기존 내장 구현 함수를 선별적으로 본문으로 이전하는 작업은 [RFC-0026의 3단계](../../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#이행)다(`std.mime.from_extension` 이전 완료, `std.path`·`std.url`은 `extern fn` 유지).

## Requirements

- [외부 선언 명세](../../spec/avocet-spec.ko.md#외부-함수-선언), [계약 명세](../../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트)
- [API 호환성](api-compatibility.md)

## Invariants

- `std` 모듈의 모든 `extern fn`과 `extern struct`에는 연결이 하나 있고, 모든 연결에는 선언이 하나 있다. 본문이 있는 `fn`에는 내장 연결을 두지 않는다.
- 백엔드는 연결 표에서만 구현을 찾는다. 이름이 비슷한 런타임 함수를 대신 쓰지 않는다.
- 연결 표는 시그니처를 적지 않는다. 호출 규약은 선언에서 계산한다.
- 런타임 함수는 인자를 빌리고, 호출자가 소유하는 값을 반환한다.
- 선언이 없는 내장 함수는 `E4002`이고 이름 제안, 문서, LSP, MCP에 나타나지 않는다.
- `use std.*`는 내장 소스에서만 해석한다. 파일이나 명령줄 옵션으로 바꿀 수 없다.
- 프로그램이 참조하는 본문 보유 `std` 모듈과 그 추이 의존 모듈만 컴파일한다. 사용하지 않는 `std` 모듈은 코드 생성 대상에서 제외한다.

## Data Structures

| 이름 | 내용 | 소스 |
| --- | --- | --- |
| `Catalog` | 모듈마다 함수, 타입, 마커 트레이트. 내장 타입마다 메서드 | [`stdlib.rs`](../../../crates/avocet-hir/src/stdlib.rs) |
| `BINDINGS` | 한정 이름, 런타임 심볼 또는 intrinsic, WASI 지원, 숨은 인자 | [`bindings.rs`](../../../crates/avocet-hir/src/stdlib/bindings.rs) |
| `TYPE_BINDINGS` | `extern struct`의 저장·복사·해제 종류와 필드를 읽는 방법 | 같은 파일 |
| `RUNTIME_RECORDS` | 런타임이 필드를 채워 만드는 일반 구조체 | 같은 파일 |
| `INTRINSIC_CONTRACTS` | 생성된 코드가 직접 검사하는 계약식의 원문 | 같은 파일 |
| `std_abi` | 런타임이 공개하는 ABI 표와 레코드의 필드 배치 | [`std_abi.rs`](../../../runtime/avocet-rt/src/std_abi.rs) |

`extern fn`으로 표현할 수 없는 내장 타입의 메서드와 `task.scope` 같은 전용 구문은 [`builtin_methods/*.avo`](../../../crates/avocet-hir/src/builtin_methods)에 트레이트 형태로 한 번만 적는다. 수신자 타입의 이름이 트레이트의 이름이다.

`Url`, `IoError`, `JsonError`, `ProcessOutput`은 값을 저장하는 일반 `pub struct`다. 배치는 선언에서 정해지고, 런타임의 필드 순서와 타입이 이와 같은지 검사한다. 이 구조체에는 `invariant`가 없다. `invariant`를 추가하려면 런타임이 만든 값을 호출자에게 넘기기 전에 검사하는 경로가 먼저 필요하므로, 그때까지 `cargo xtask std check`가 거부한다.

## Algorithms

### 계약 검사

계약이 있는 연결 함수의 호출은 그 호출을 위해 생성한 함수를 부른다. 이름은 `std$path$join$checked$<번호>`다.

```text
fn std$path$join$checked$0(base: str, child: str) -> str
    requires …        // 선언의 계약식. 위치는 호출 위치다
    ensures …
{
    return std.path.join(base, child)
}
```

생성한 함수는 일반 함수다. 따라서 평가 순서, `old(...)`, 소유권, 취소, 네 백엔드의 트랩은 [계약식 하강](../mir/contract-clauses.md)이 그대로 처리한다. 인자는 호출하는 쪽에서 한 번 평가한다. 비동기 함수의 본문은 런타임 호출을 `await`하며, 기다리는 중에 취소되면 프레임이 거기서 끝나므로 `ensures`를 검사하지 않는다.

- 호출 위치마다 하나를 만드는 이유는 진단이다. 트랩의 위치는 사용자가 볼 수 있는 호출이어야 하고, 계약식은 사용자에게 없는 파일에 있다.
- 계약이 없는 함수는 런타임 함수를 직접 부른다. 추가 비용이 없다.
- 함수 값으로 쓰면(`let f = path.join`) 그 위치의 생성 함수를 가리킨다.
- 생성한 함수는 심볼 인덱스와 WIT export에 나타나지 않고, 진단에는 `std.path.join`으로 표시한다.

제네릭 함수의 계약은 이 방법으로 검사할 수 없다. `std.par.map`과 `zip_map`만 예외이며, 커널을 생성하는 코드가 직접 검사한다. `INTRINSIC_CONTRACTS`에 적은 원문과 선언이 다르면 컴파일러가 실패한다.

| 계약식 | 검사하는 곳 |
| --- | --- |
| `zip_map`의 `requires a.len == b.len` | 커널을 시작하기 전 |
| `map`, `zip_map`의 `ensures result.len == …` | 런타임 커널이 반환한 뒤 길이를 비교한다. 인라인 반복문은 입력 길이로 결과를 할당하므로 조건이 항상 참이다 |

### Avocet 본문 컴파일과 모듈 로딩 (2단계)

`stdlib/std/*.avo`는 `extern fn`·`extern struct`·`struct`·마커 트레이트 외에 Avocet 본문을 가진 `pub fn` 및 내부 `fn`을 선언할 수 있다.

1. **카탈로그 등록**: `Function`은 `is_extern`으로 내장 연결(`extern fn`)과 Avocet 본문(`fn`)을 구분한다. 두 형태 모두 동일한 `Catalog`에 등록되어 타입 검사, 문서 생성, LSP, MCP가 같은 시그니처와 계약을 읽는다.
2. **신뢰된 `std` 모듈 하강**: 본문을 가진 `std` 모듈은 `lower_std_module`로 HIR을 생성한다. 이 모드에서만 `extern fn`·`extern struct` 선언과 같은 모듈의 비공개 `extern fn` 호출이 허용되며, `extern fn`은 본문 없는 외부 연결로 남고 `fn`만 `HirFn`으로 하강된다. 본문 안의 `std.par.zip_map`·`std.par.reduce` 같은 intrinsic 호출은 기존 커널 경로를 그대로 탄다.
3. **수요 기반 포함**: 단일 파일(`check`·`run`·`build`·`test`), 작업 공간, MCP, LSP 모두 사용자 코드가 참조하는 본문 보유 `std` 모듈과 그 추이 의존 모듈만 의존성 순서로 컴파일 그래프에 추가한다. 본문이 없는 `std` 모듈은 컴파일 목록에 넣지 않는다.
4. **캐시 무효화**: `Catalog::fingerprint`가 모든 내장 `stdlib/std/*.avo` 소스의 SHA-256 지문을 계산하고, 작업 공간 빌드 캐시 지문에 포함한다. 객체 캐시(Cranelift CLIF, LLVM IR)는 본문 변경 시 함수·모듈 IR이 달라져 자동 무효화된다.

### 진단 위치 전달 (2단계)

`std` 본문에서 `requires`·`ensures` 위반이나 런타임 트랩이 발생할 때 사용자가 볼 수 없는 내장 소스 위치만 출력하지 않도록, 호출 위치 전달이 필요한 `std` 본문 함수에만 숨은 `u32`/`i32` 호출 위치 식별자 인자를 마지막 매개변수로 추가한다.

- **적용 범위**: `requires`·`ensures` 계약이나 트랩 가능 연산을 가지며 `std` 경계에서 호출되는 함수(및 이를 중첩 호출하는 `std` 함수)에만 숨은 인자를 붙인다. 일반 사용자 공개 함수의 시그니처와 C/Python FFI ABI는 바꾸지 않는다.
- **정상 경로 무비용**: 정상 실행 시 호출자는 컴파일 시점에 정해진 상수 `i32` 위치 ID(중첩된 `std` 내부 호출은 받은 위치 ID를 그대로 전달)만 넘기며, 위치 테이블 조회·힙 할당·참조 카운트·별도 호출 스택을 만들지 않는다.
- **백엔드별 전달**: Cranelift JIT·AOT, LLVM Release(상수 전파·인라인 허용), WASM 모두 마지막 `i32` 인자로 전달한다. 비동기 함수는 프레임 상태 구조체에 위치 ID를 저장해 `await` 재개 이후 트랩에서도 원래 호출 위치를 보존한다. 간접 함수 값으로 쓰이는 `std` 본문 함수는 호출 지점의 위치 ID를 캡처하는 얇은 래퍼를 통해 전달한다.
- **진단 위치 규칙**: `requires` 위반(`E3012`) 등 호출자 계약 오류는 사용자 호출 위치를 주 위치로, `std` 선언·본문 위치를 보조 정보로 보고한다. 내부 트랩과 `ensures` 위반(`E3013`)은 기존 규칙을 따르되 호출 위치를 보조 정보로 제공한다.

#### 공통 MIR 전달과 4백엔드 출력 (완료)

CFG와 소유권 분석에 일관되게 적용되는 공통 MIR 패스([`call_site.rs`](../../../crates/avocet-mir/src/call_site.rs))가 계약, 트랩 가능 연산과 호출 관계를 고정점까지 분석한다. 위치가 필요한 `std` 본문에는 마지막 `u32` 지역 매개변수 `$call_site`를 추가하고, 사용자 호출에는 상수를, `std`의 중첩 호출과 계약 검사에는 받은 값을 전달한다. 모듈 내보내기 정보에도 필요 여부를 기록한다. 함수 값은 기존 공개 시그니처의 래퍼가 생성 위치 상수를 전달한다. 비동기 함수는 기존 프레임의 일반 매개변수 경로로 보존한다.

위치 ID는 상위 12비트 모듈 번호와 하위 20비트 모듈 내 위치 번호로 구성한다. 0은 알 수 없는 위치이며 표현 한도를 넘으면 0을 쓴다.

- **Cranelift JIT:** `std` 본문의 콜드 트랩만 `avocet_rt_trap_at(trap_id, $call_site)`로 호출하며, `$call_site` 피호출자에는 `avocet_rt_set_call_site`를 생략한다.
- **Cranelift AOT / LLVM Release:** 진입 객체의 읽기 전용 `.rodata`에 정렬된 `CallSiteEntry` 표를 생성하고 `avocet_user_main`에서 `avocet_aot_set_call_site_table`로 한 번 등록한다(함수 캐시 밖이므로 줄 이동 시에도 항상 최신 줄 번호를 반영). 콜드 트랩은 `avocet_aot_trap_with_call_site` / `avocet_trap_list_bounds_with_call_site`를 호출해 트랩 시점에만 이진 탐색으로 호출 위치를 조회한다.
- **WASM (`wasm32-wasip2`):** `wasm_link.rs`가 모듈별 `BodySource`를 `MirProgram.call_site_sources`에 보존하고, `wasm_emit.rs`가 선형 메모리 데이터 세그먼트에 20바이트/항목의 정렬된 위치 표를 기록한다. 콜드 트랩 분기에서만 `$trap_file_ptr`·`$trap_file_len`·`$trap_call_site` 전역을 설정해 `wasm_runtime.wat`의 `$lookup_call_site`로 네이티브와 동일한 형식을 출력한다(WASI stdio 없는 라이브러리 모듈은 `fd_write`를 임포트하지 않음).

### 연결 검사

`cargo xtask std verify-bindings`는 다음을 비교한다.

1. 선언과 연결 표의 이름
2. 선언에서 계산한 호출 규약(값의 수, 크기, 숨은 인자, 반환 방식, `async`)과 런타임 ABI 표
3. 런타임이 만드는 구조체의 필드 이름, 타입, 순서와 선언
4. WASI를 지원한다고 적은 함수의 시스템 호출 표. 반대로 지원하지 않는다고 적은 함수가 그 표에 있어도 실패한다
5. 계약이 있는 함수가 일반 함수이거나 `INTRINSIC_CONTRACTS`에 있는지

## Interfaces and Contracts

| 명령 | 하는 일 |
| --- | --- |
| `cargo xtask std check` | `stdlib/std`를 컴파일러와 같은 방법으로 읽고 형식과 계약식을 검사한다 |
| `cargo xtask std verify-bindings` | 위의 연결 검사를 한다 |
| `cargo xtask std test` | `target/xtask-std`에 컴파일러를 따로 빌드해 라이브러리 테스트를 실행한다 |

세 명령은 `install_development_catalog`로 저장소의 파일을 넘긴다. 이 함수는 내장 카탈로그를 쓰기 전에만 성공하고 `avocet` 명령은 부르지 않으므로, 배포된 컴파일러의 라이브러리는 바뀌지 않는다.

`extern struct`의 필드는 읽기 전용 속성이다. 사용자 코드의 `extern struct` 선언은 `E4036`, 리터럴 생성, 필드 대입, 분해 패턴은 `E4037`이다.

## Error Handling and Edge Cases

- 내장 소스가 잘못되면 컴파일러가 시작할 때 중단한다. `xtask std check`와 단위 테스트가 먼저 찾는다.
- `stdlib/std/*.avo`를 `avocet check`로 사용자 파일처럼 검사하면 `E4036`이 나온다. `avocet-lsp`는 `Avocet.toml` 밖의 `stdlib/std/*.avo`를 표준 라이브러리 선언 모드로 인식해 선언과 계약을 검사하며(프로세스의 내장 카탈로그는 바꾸지 않는다), 전체 형식과 바인딩 검증은 `cargo xtask std check`로 한다.
- `std` 또는 `std.`으로 시작하는 패키지 이름은 매니페스트 오류다. 사용자의 `std/` 폴더는 모듈 탐색에서 제외한다.

## Backend-specific Considerations

- **Cranelift와 LLVM.** 연결 표의 심볼을 런타임 ABI 표에서 찾아 부른다. 커널 결과의 길이 검사는 [`par.rs`](../../../crates/avocet-codegen-cranelift/src/support/par.rs)와 [`native_par.rs`](../../../crates/avocet-codegen-mlir/src/native_par.rs)에 있다.
- **WASM.** WASI 구현이 없는 함수를 쓰면 함수마다 `E4017`을 보고한다. `[u8]`은 원소를 1바이트씩 이어서 저장하며 시스템 호출도 같은 표현을 주고받는다.

## Performance Considerations

계약이 없는 함수는 호출 경로가 바뀌지 않는다. 카탈로그를 읽는 시간은 프로세스마다 한 번 든다. [0.1.9 측정](../../reports/benchmarks/0.1.9-stdlib-declarations-windows.md)

## Testing and Verification

- [`std_declarations_tests.rs`](../../../crates/avocet-hir/tests/std_declarations_tests.rs): 선언 읽기, 이름 해석, 거부하는 코드
- [`bindings/tests.rs`](../../../tools/xtask/src/std_library/bindings/tests.rs): 구현 누락, ABI, 필드 배치, WASI, 계약의 불일치가 실패하는지 확인
- [`stdlib_contracts_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_contracts_e2e.rs): 계약을 추가한 라이브러리로 네 백엔드의 정상·위반, 인자 평가, `old`, 소유권, 취소, 진단 위치를 실행
- [`stdlib_declarations_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_declarations_e2e.rs): 런타임이 만든 구조체, 내장 타입의 연산, 거부하는 코드, 타깃, 가리기 방지, 도구의 시그니처
- [`stdlib_par_wasm_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_par_wasm_e2e.rs): `std.par` 본문과 커널의 WASM·네이티브 결과, 진단과 WASM 할당·해제
- [`package-release.py`](../../../tools/package-release.py): 배포 아카이브를 저장소 밖에 풀어 단일 파일·작업 공간에서 표준 라이브러리 본문의 검사, 테스트, 실행과 빌드 결과 실행을 확인
- [`verify-stdlib-body-cache.py`](../../../tools/verify-stdlib-body-cache.py): 서로 다른 표준 라이브러리 본문을 내장한 두 컴파일러로 작업 공간·객체 캐시와 미사용 표준 라이브러리 모듈을 확인
- [`stdlib_api_coverage_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs): 카탈로그의 모든 공개 API와 테스트의 대응
- [`lsp_stdlib_declaration_mode_tests.rs`](../../../crates/avocet-lsp/tests/lsp_stdlib_declaration_mode_tests.rs): `avocet-lsp`의 `stdlib/std/*.avo` 선언 모드 진단·심볼·호버·정의 이동·자동완성

## Implementation Status

RFC-0026의 1단계(선언 단일 원본화 및 내장 연결), 2단계(Avocet 본문 컴파일, 4백엔드 숨은 `$call_site` 위치 출력, 객체 캐시·SIMD·GPU 유지), 3단계(`std.mime.from_extension` 본문 이전, `std.path`·`std.url` 유지 판단)를 모두 구현하고 검증했다.

- 계약이 있는 `extern fn` 래퍼 생성은 [`std_contracts.rs`](../../../crates/avocet-hir/src/lower/std_contracts.rs), 공통 `$call_site` 전파는 [`call_site.rs`](../../../crates/avocet-mir/src/call_site.rs), 검사 명령은 [`tools/xtask`](../../../tools/xtask/src/std_library.rs)에 있다.
- 최종 통합 검증, 4백엔드 성능·CUDA GPU 비교, 3단계 평가 및 전체 워크스페이스 회귀 결과는 [최종 Windows 검증 보고서](../../reports/rfc-0026-final-windows-validation.md)에 기록한다.

## Known Limitations

- 제네릭 연결 함수에는 `INTRINSIC_CONTRACTS`에 적은 것 외의 계약을 선언할 수 없다.
- 내장 메서드의 시그니처는 `stdlib/std`가 아니라 컴파일러 소스의 `builtin_methods`에 있다.
- `std.db`의 메서드는 비동기로 선언되지만 `await`가 없어도 `check`가 통과한다. [기술 부채](../../roadmap/technical-debt.md)

## Related Documents

- [RFC-0026](../../rfcs/0026-avocet-stdlib-and-builtin-bindings.md) · [ADR-0036](../../adr/0036-stdlib-declarations-as-source.md) · [ADR-0037](../../adr/0037-stdlib-avocet-bodies-and-call-site-locations.md)
- [공개 API 조사 결과](../../reports/0.1.9-w6-stdlib-declaration-survey.md)
- [API 호환성](api-compatibility.md) · [계약식 하강](../mir/contract-clauses.md)

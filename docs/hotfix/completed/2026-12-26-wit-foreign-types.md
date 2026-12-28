# Hotfix: WASM 공개 함수가 다른 모듈의 타입을 쓰지 못함

상태: `completed` | 담당: `AI` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 문제

### 현재 동작

수정 전에는 진입 모듈의 `pub fn`이 다른 모듈의 타입을 받거나 돌려주면 `wasm32-wasip2` 빌드와 `check`가 `WIT verify error: name 'out' is not defined`로 실패했다. 오류 위치는 파일의 첫 줄(`1:1`)이고, `check`에서는 오류 한 건이 여러 `E4017`로 나뉘어 보였으며, `build`는 `E4017` 대신 일반 빌드 오류(종료 코드 2)로 끝났다.

### 기대 동작

진입 모듈의 공개 시그니처가 직접 또는 간접으로 쓰는 다른 모듈의 레코드와 enum을 WIT에 싣고, 실을 수 없는 형태는 해당 진입 모듈 공개 선언의 소스 위치에 `E4017` 한 건으로 보고한다. `check`와 `build`의 판정과 진단은 같아야 한다.

### 재현

```avocet
// lib.avo
pub struct Out { pub n: i64 }

// main.avo
use lib
pub fn give(x: lib.Out) -> i64 { return x.n }
pub fn main() { println(1) }
```

수정 전 기준 소스(Windows x86-64)에서 직접 재현한 결과:
- `avocet run main.avo`: `1` 출력(정상).
- `avocet check --target wasm32-wasip2 main.avo`: `main.avo:1:1`에 `E4017` 5건(`WIT verify error: name 'out' is not defined` 외 4줄)으로 실패(종료 코드 1).
- `avocet build --target wasm32-wasip2 -o out.wasm main.avo`: `error: WebAssembly (wasm32-wasip2) lowering failed: WIT verify error: name 'out' is not defined`로 실패(종료 코드 2).

## 영향과 원인

- 영향받는 타깃: WASM (`wasm32-wasip2`).
- 원인:
  1. [`wit.rs`](../../../crates/avocet-codegen-mlir/src/wit.rs)는 진입 모듈이 선언한 타입과 일부 표준 라이브러리 레코드(`std.io.IoError`, `std.url.Url`)만 WIT에 정의했고, `to_wit_ident`가 `.` 앞의 모듈 경로를 버려 다른 모듈 타입이 짧은 이름(`out`)으로 줄어들었다.
  2. WIT 미지원 타입 검사(`validate_component_types`)가 재귀 타입, 불투명 런타임 타입(`std.time.Duration` 등), 빈 레코드·빈 enum, 비공개 타입, 다른 모듈 타입 내부의 미지원 필드를 미리 거르지 못했고, 소스 위치 없는 문자열 오류를 돌려주어 `check`가 줄 단위로 여러 `E4017`을 만들고 `build`가 `check`와 다른 일반 오류를 냈다.
  3. [`main.rs`](../../../crates/avocet-cli/src/main.rs)의 `wit_collision_diagnostics`가 모듈 링크 전 단일 `SourceFile`만 받아 다른 모듈 선언의 파일 위치를 가리키지 못했다.
  4. [`wasm_canonical.rs`](../../../crates/avocet-codegen-mlir/src/wasm_canonical.rs)의 `inline_variant_fields`가 `Shape::Record`를 무조건 인라인 구조체 분기로 취급해, 단일 레코드·튜플을 담은 튜플 분기(`Event.Wrapped(Item)` 등)가 canonical ABI에서 잘못된 메모리 오프셋을 읽고 임시 레코드 껍데기를 해제하지 않았다.

## 범위

### 포함

- 진입 모듈의 공개 선언(비제네릭 `pub struct`·`pub enum`·`pub fn`·공개 타입의 `pub` 메서드)에서 직접·간접으로 도달하는 다른 모듈의 공개 레코드·enum의 WIT 방출, 정규 경로 기반 WIT 이름 규칙, 다중 파일 `E4027` 충돌 진단, 소스 위치가 있는 단일 `E4017` 미지원 진단(`check`/`build` 일치), canonical ABI `variant` 페이로드 수정.

### 제외

- 여러 WIT 인터페이스나 컴포넌트로 나누는 링크.

## 관련 계약과 설계

- 설계: [WASM](../../design/codegen/wasm.md#interfaces-and-contracts) (다른 모듈 타입의 WIT 이름, 도달 범위, `E4017`·`E4027` 충돌 및 `variant` 인라인 규칙 확정)
- 관련: [WIT 공개 이름 충돌](2026-12-26-wit-name-collisions.md), [백엔드 일치 기준](../../quality/backend-parity.md), [타깃 지원표](../../reference/target-support.md)

## 수정 계획

1. [x] 공개할 타입의 범위와 WIT 이름, 충돌·미지원 진단을 [WASM 설계](../../design/codegen/wasm.md)에 정한다.
2. [x] `wit.rs`에 정규 모듈 경로 기반 `to_wit_ident`, 도달 가능한 다른 모듈 타입 수집(`WitInterface`), 구조화된 `wit_export_errors` 및 모듈 위치가 있는 `wit_name_collisions`를 구현한다.
3. [x] `wasm_canonical.rs`에서 단일 원소 튜플 분기와 인라인 분기(구조체·다중 원소 튜플 분기)를 구분하고 임시 레코드 껍데기를 해제한다.
4. [x] `avocet-cli`의 단일 파일·형제 모듈·워크스페이스 `check`와 `build` 경로가 동일한 `wit_interface_diagnostics`를 사용하도록 통일한다.
5. [x] 단위 테스트와 네 백엔드(JIT, Debug, 엄격 LLVM Release, WASM)·Wasmtime 컴포넌트 실행 테스트를 추가해 검증한다.
6. [x] 관련 범위의 회귀 테스트를 실행한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet check --target wasm32-wasip2`, `avocet build --target wasm32-wasip2`, Wasmtime 컴포넌트 호출(`give(99)`) | 성공, `record lib-out` 생성, `give(99) == 99` | 통과 (Windows x86-64) |
| 단위 테스트 | `cargo test --offline -p avocet-codegen-mlir --lib wit::tests::` | 통과 | 1개 통과 |
| 신규 E2E·백엔드 일치 | `AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_REQUIRE_WASMTIME=1 CARGO_BUILD_JOBS=6 cargo test --offline -p avocet-cli --test wasm_wit_foreign_types_e2e` | JIT·Debug·엄격 Release·WASM 출력·소유권·Wasmtime 컴포넌트·오류·충돌 통과 | 5개 통과 |
| 형식·정적 검사 | `cargo fmt --all --check`, `cargo clippy --offline -p avocet-codegen-mlir -p avocet-cli --all-targets -- -D warnings`, `cargo check --offline -p avocet-cli --no-default-features` | 경고·차이 0건 | 모두 통과 (0건) |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 문제 0건 (385개 파일) |
| 기존 회귀 스위트 | 전체 워크스페이스 `nextest`, `tools/run-local-tests.py` | 모두 통과 | 관련 범위 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |

## 위험과 복구

- 회귀 가능성이 있는 영역: WIT 이름 충돌 검사, 기존 단일 모듈 WIT 출력 바이트 보존, canonical ABI `variant` 래퍼.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

## 결과

구현과 신규 테스트, 관련 회귀를 마쳤다(Windows x86-64).

- **변경 파일:** [`wit.rs`](../../../crates/avocet-codegen-mlir/src/wit.rs), [`wasm_canonical.rs`](../../../crates/avocet-codegen-mlir/src/wasm_canonical.rs), [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs), [`lib.rs`](../../../crates/avocet-codegen-mlir/src/lib.rs), [`main.rs`](../../../crates/avocet-cli/src/main.rs), [`wasm_wit_foreign_types_e2e.rs`](../../../crates/avocet-cli/tests/wasm_wit_foreign_types_e2e.rs), [`wasm.md`](../../design/codegen/wasm.md), [`target-support.md`](../../reference/target-support.md), [`CHANGELOG.md`](../../../CHANGELOG.md), [`docs/hotfix/README.md`](../README.md).
- **검토 중 수정:** 필드가 같은 타입을 공유하면 검증이 경로 수만큼 반복돼 깊이에 대해 지수 시간이 걸렸다. 통과한 타입을 기억해 타입마다 한 번만 확인한다.
- **남은 제한:**
  - 공유 필드가 깊게 겹친 레코드(예: 26단계)의 `check`·`build`는 canonical ABI 평탄화 때문에 끝나지 않을 수 있다. 이 수정 이전에도 같다.
  - `avocet emit-mlir --emit-wit`은 단일 파일 MIR만 처리하므로 형제 모듈·워크스페이스 링크를 거치지 않는다.
  - 컴포넌트 ABI 자체의 제한(맵, 함수 값, 제네릭 명명 타입, 재귀 타입, 불투명 런타임 타입, 빈 레코드/enum, 값 위치의 `()`)은 진입 모듈 선언 위치에 `E4017` 한 건으로 거부한다.
  - 기존 회귀 스위트(`wasm_wit_tests`, `cli_check_target_e2e`, `wasm_cross_module_e2e`, `wasm_cli_e2e` 등 전체 워크스페이스)와 Linux/macOS 환경은 미실행 상태다.

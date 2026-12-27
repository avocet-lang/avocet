# Hotfix: u64 함수 값

상태: `completed` | 담당: `Avocet` | 작성일: `2026-12-26`

## 문제

### 현재 동작과 근거

다음은 기존 백로그에서 옮긴 기록이다.

- `u64` 함수 값. [함수 값의 제한](../../design/codegen/function-values.md#known-limitations)

### 기대 동작

이 계획의 대상은 **u64 함수 값**이다. 호출 규약과 타입·경계값을 조사하고 지원 백엔드의 전달·반환을 검증한다.

### 재현

2026-12-26 Windows(`x86_64-pc-windows-msvc`)에서 수정 전 `target/debug/avocet.exe`로 아래 최소 예제를 검증했다.

1. **직접 `u64` 매개변수·반환 함수 값 (`u64_fn_example.avo`)**

```avocet
fn add_one(x: u64) -> u64 {
    return x + 1
}

fn apply(f: fn(u64) -> u64, x: u64) -> u64 {
    return f(x)
}

pub fn main() {
    let f: fn(u64) -> u64 = add_one
    let a = apply(f, 18446744073709551610)
    let g: fn(u64) -> u64 = |x: u64| x + 2
    let b = g(a)
    println(b)
}
```

- 수정 전 `check`, `run`, `build --release` 모두 종료 코드 1과 함께 아래 `E4017`을 출력했다.
  - `error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support a parameter of type 'fn(u64) -> u64' (fn(u64) -> u64: function signature is not supported by the native callable ABI) in this body yet.`
  - `error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the binding 'f' of type 'fn(u64) -> u64' (fn(u64) -> u64: function signature is not supported by the native callable ABI) in this body yet.`
- 반환만 `u64`인 `let f: fn() -> u64 = || 18446744073709551615`와 중첩 타입 `fn([u64]) -> u64?`도 동일하게 `E4017`로 실패했다.
- `check --target wasm32-wasip2`는 `u64` 여부와 무관하게 WASM의 함수 값 미지원 진단(`E4017`, `function values need a native target`)을 냈다.

2. **대조 사례 — 수정 전에도 이미 동작하던 `u64` 캡처 및 비제네릭 구조체 래퍼**

- `u64` 값(`18446744073709551610`, `18446744073709551600`)을 캡처하는 `fn(i64) -> i64` 람다는 `check`·`run`·`run --release`·`build --release`(`llvm-modules=1/1, llvm-fns=2/2`) 모두 통과하고 `15`를 출력했다.
- `struct BoxU64 { v: u64 }`를 받는 `fn(BoxU64) -> BoxU64` 함수 값도 `check`·`run`·`run --release`·`build --release`(`llvm-modules=1/1, llvm-fns=2/2`) 모두 통과하고 `18446744073709551611`을 출력했다.

## 영향과 원인

- **영향받는 사용자·기능·타깃:** 호스트 네이티브 타깃(Cranelift JIT·Debug AOT, LLVM Release)에서 `u64`를 직접 또는 컨테이너·제네릭 인자 안에 포함한 시그니처(`fn(u64) -> u64`, `fn() -> u64`, `fn([u64]) -> u64?`, `{i64: fn(u64) -> ()}` 등)의 함수 값을 선언·생성·전달·저장·호출할 수 없었다. WASM(`wasm32-wasip2`)은 함수 값 전반을 아직 지원하지 않으며 [WASM 함수 값](../2026-12-26-wasm-function-values.md)에서 별도로 다룬다.
- **원인 판단 (확인됨):**
  - [함수 값과 클로저](../../design/codegen/function-values.md#known-limitations)에 적혀 있던 원래 제한 사유("`u64` 바인딩이 네이티브 소유권 경로 밖에 있기 때문")는 커밋 `8b70683`에서 `u64`가 소유권 CFG 경로로 편입되면서 이미 해소되었다([Cranelift 백엔드](../../design/codegen/cranelift.md#invariants), [명세 6절](../../spec/avocet-spec.ko.md#현재-백엔드-제한-사항)).
  - 그럼에도 두 곳의 잔여 차단 가드가 `u64` 함수 값을 막고 있었다:
    1. [`crates/avocet-mir/src/release_plan.rs`](../../../crates/avocet-mir/src/release_plan.rs): `ReleasePlanner::classify`가 `Ty::Fn`에 대해 호출하는 `native_callable_value`가 `Ty::U64 | Ty::Error => false`를 반환했다. Cranelift 소유권 선택([`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/jit_ownership.rs))과 LLVM Release 선택([`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs))이 모두 `ReleasePlanner`를 공유하므로 네이티브 전체에서 `E4017`이 발생했다. 또한 `native_callable_value`는 `Ty::Map`의 키 지원 여부(`is_supported_map_key`)를 확인하지 않았고 `Ty::Named { args, .. }`의 필드도 순회하지 않아 비대칭이 있었다.
    2. [`crates/avocet-codegen-mlir/src/lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs): `fn_value_words(params, ret)`가 `!matches!(ty, Ty::U64)`로 `u64`를 별도로 제외하고 있었다.
  - **호출 규약·코드 생성 경로:** `u64`는 8바이트 1워드 표현([값 표현](../../design/codegen/value-representation.md), [값 배치](../../design/memory/value-layout.md))이며, Cranelift(`clif_val_ty`/`clif_mem_ty` = `I64`, `widen`에서 `Ty::U64`·`Ty::Fn` 보존, `jit_values::signature`·`compile_adapter`·`value.__invoke`·`ConstU64`)와 MLIR/LLVM(`ty_to_mlir` = `I64`, `clif_ty` = `"i64"`, `emit_to_word`/`emit_from_word`·`word_to_native`/`native_to_word` 항등 변환, `avocet.invoke`의 `exts = "z"`) 모두 64비트 워드 전달을 지원한다.
  - **범위 경계 — C FFI 콜백:** [`crates/avocet-hir/src/lower/ffi.rs`](../../../crates/avocet-hir/src/lower/ffi.rs)의 `callback_fn_ty`가 차단하는 C FFI 콜백의 `uint64_t`·`size_t`는 별도 FFI 계약([명세 7.1절](../../spec/avocet-spec.ko.md#71-c-ffi-use-c), [FFI 설계](../../design/runtime/ffi.md#known-limitations), [`ffi_callbacks_e2e.rs`](../../../crates/avocet-cli/tests/ffi_callbacks_e2e.rs))이므로 이번 hotfix 범위에서 제외하고 유지했다.

## 범위

### 포함

- `native_callable_value`와 `fn_value_words`의 `u64` 차단 가드 제거 및 단일 기준(`avocet_mir::native_callable_value`) 통합, `Ty::Map` 키 지원 여부 검사 보강.
- `u64` 함수 값의 경계값·캡처·저장·비동기·트랩(`E3020`/`E3021`)·양방향 Cranelift↔LLVM 호출·WASM 진단 회귀 테스트 추가.
- `fn(u64) -> ()`를 네이티브 `E4017` 미지원 픽스처로 쓰던 기존 MIR·CLI·LSP·MCP 테스트를 `fn({u8: i64}) -> ()`로 정비.
- 영문·한국어 명세, 함수 값·맵 저장 설계 문서, 타깃 지원표와 hotfix 완료 기록 갱신.

### 제외

- C FFI 콜백의 `uint64_t`·`size_t` 매개변수·반환 지원([C와 Python FFI](../../design/runtime/ffi.md#known-limitations)).
- WASM(`wasm32-wasip2`)의 함수 값 지원([WASM 함수 값](../2026-12-26-wasm-function-values.md)).

## 관련 계약과 설계

- 명세: [Avocet 언어 명세 (영문)](../../spec/avocet-spec.md), [Avocet 언어 명세 (한국어)](../../spec/avocet-spec.ko.md)
- 설계: [함수 값과 클로저](../../design/codegen/function-values.md), [값 표현](../../design/codegen/value-representation.md), [ABI 하강](../../design/codegen/abi-lowering.md), [Cranelift 백엔드](../../design/codegen/cranelift.md), [제네릭 맵 값 저장](../../design/memory/generic-map-value-storage.md), [C와 Python FFI](../../design/runtime/ffi.md)
- 품질·정책: [문서 관리 정책](../../documentation-policy.md), [백엔드 일치 기준](../../quality/backend-parity.md), [테스트 전략](../../quality/testing-strategy.md), [타깃 지원표](../../reference/target-support.md)

## 수정 계획

1. [x] 현재 소스·환경에서 사례와 기존 테스트를 확인하고 재현 명령, 영향 범위와 원인을 기록한다.
2. [x] C FFI 콜백(`uint64_t`·`size_t`) 제외 범위와 기존 `fn(u64) -> ()` 미지원 픽스처 대체 타입(`fn({u8: i64}) -> ()`)을 확정한다.
3. [x] `release_plan.rs`(`native_callable_value`)와 `lower.rs`(`fn_value_words`)의 `u64` 차단 가드를 제거·통합하고, `u64` 함수 값의 전달·반환·경계값·트랩·양방향 Cranelift↔LLVM 호출·소유권 회귀 테스트를 구현한다.
4. [x] JIT(엄격 할당 감사)·Debug·실제 LLVM Release·WASM 진단과 기존 `E4017` 픽스처 테스트를 검증하고 영문·한국어 명세, 설계 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본 사례 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test week87_function_values_e2e` | `u64` 함수 값 경계(`0`·`i64::MAX`·`i64::MAX+1`·`u64::MAX`), 캡처·저장·비동기·트랩(`E3020`/`E3021`), LLVM `llvm-fns=k/k`, 양방향 Cranelift↔LLVM 호출, WASM `E4017` 통과 | 통과 (5/5, Windows `x86_64-pc-windows-msvc`) |
| 회귀와 타깃 | `cargo test -p avocet-mir --test map_value_plan_tests --test release_plan_tests`; `cargo test -p avocet-lsp --test lsp_protocol_tests native_rejection_points_to_the_unsupported_binding`; `cargo test -p avocet-mcp --test mcp_sibling_modules_tests`; `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test week88_function_storage_e2e --test week85_check_build_parity_e2e --test map_matrix_e2e --test week97_llvm_pools_maps_e2e --test map_ownership_e2e --test week92_ffi_callbacks_e2e --test multiword_boxes_closures_e2e` (해당 회귀 필터 실행) | 정상·오류·경계와 적용 대상 일치; Linux·macOS 미검증 명시 | 통과 (Windows x64 확인; Linux·macOS 미검증) |
| 문서 검사 | `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 통과 (381개 문서, 문제 0건) |

## 위험과 복구

- `fn(u64) -> ()`를 네이티브 `E4017` 미지원 픽스처로 쓰던 MIR·CLI·LSP·MCP 테스트를 `fn({u8: i64}) -> ()`로 교체해 진단 위치·코드·명령 일치 계약을 유지했다.
- `native_callable_value`가 `Ty::Map`의 키 지원 여부도 함께 검사하므로, 미지원 맵 키를 포함한 함수 시그니처는 일관되게 `E4017`(`callable ABI`)으로 거부된다.
- 문제가 발견되면 `release_plan.rs`와 `lower.rs` 변경을 되돌려 기존 진단을 복원할 수 있다.

## 결과

### 실제 변경

- 컴파일러:
  - [`crates/avocet-mir/src/release_plan.rs`](../../../crates/avocet-mir/src/release_plan.rs): `native_callable_value`에서 `Ty::U64` 허용, `Ty::Map` 키에 `is_supported_map_key` 검사 추가.
  - [`crates/avocet-mir/src/lib.rs`](../../../crates/avocet-mir/src/lib.rs): `native_callable_value` 크레이트 루트 재공개.
  - [`crates/avocet-codegen-mlir/src/lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs): `fn_value_words`를 `avocet_mir::native_callable_value` 위임으로 통합.
- 테스트:
  - [`crates/avocet-cli/tests/week87_function_values_e2e.rs`](../../../crates/avocet-cli/tests/language_function_values_e2e.rs): `u64_function_values_work_across_backends_and_boundaries`, `u64_function_values_trap_consistently_and_cross_cranelift_llvm_boundary` 추가.
  - 기존 `fn(u64) -> ()` 미지원 픽스처 정비 및 `fn(u64) -> u64` 허용 추가: [`map_value_plan_tests.rs`](../../../crates/avocet-mir/tests/map_value_plan_tests.rs), [`release_plan_tests.rs`](../../../crates/avocet-mir/tests/release_plan_tests.rs), [`collections_map_matrix_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs), [`collections_map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_ownership_e2e.rs), [`cli_check_build_parity_e2e.rs`](../../../crates/avocet-cli/tests/cli_check_build_parity_e2e.rs), [`language_function_value_storage_e2e.rs`](../../../crates/avocet-cli/tests/language_function_value_storage_e2e.rs), [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs), [`lsp_protocol_tests.rs`](../../../crates/avocet-lsp/tests/lsp_protocol_tests.rs), [`mcp_sibling_modules_tests.rs`](../../../crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs).
- 문서:
  - [`docs/spec/avocet-spec.md`](../../spec/avocet-spec.md), [`docs/spec/avocet-spec.ko.md`](../../spec/avocet-spec.ko.md), [`docs/design/codegen/function-values.md`](../../design/codegen/function-values.md), [`docs/design/memory/generic-map-value-storage.md`](../../design/memory/generic-map-value-storage.md), [`docs/reference/target-support.md`](../../reference/target-support.md), [`docs/hotfix/README.md`](../README.md), [`docs/hotfix/completed/README.md`](README.md), [`docs/roadmap/backlog.md`](../../roadmap/backlog.md).

### 남은 제한 및 미검증 범위

- C FFI 콜백의 `uint64_t`·`size_t` 매개변수·반환은 이번 hotfix 범위 밖이며 기존 `E4001` 계약을 유지한다([`ffi_callbacks_e2e.rs`](../../../crates/avocet-cli/tests/ffi_callbacks_e2e.rs)).
- WASM(`wasm32-wasip2`)은 함수 값 전반을 아직 지원하지 않으며 [WASM 함수 값](../2026-12-26-wasm-function-values.md)에서 별도로 다룬다.
- 이번 검증은 Windows `x86_64-pc-windows-msvc`(Cranelift JIT·Debug AOT, LLVM `-O3` Release)에서 수행했으며 Linux·macOS 장비 실행은 미검증 상태다.

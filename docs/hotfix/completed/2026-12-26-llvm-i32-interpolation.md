# Hotfix: LLVM의 i32 직접 보간

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작과 근거

다음은 기존 백로그에서 옮긴 기록이다.

- `tests/ui/pass` 실행 픽스처 8개 전체(동기·비동기 포함)의 LLVM 폴백 0건과 호스트 Release 기본 fail-closed 정책(`--allow-cranelift-fallback`)은 `0.1.7-w8`~`w9`([ADR-0026](../../adr/0026-strict-llvm-release-policy-and-async-lowering.md))에서 완료했다. 잔여 특수 구문(`ensures`의 `old(...)`, `std.par.*`, `i32` 직접 보간, 다중 `impl` 동명 메서드, Python FFI 동적 브리지)은 [LLVM 설계](../../design/codegen/llvm.md#known-limitations)에 기록한다.

### 기대 동작

이 계획의 대상은 **LLVM의 i32 직접 보간**이다. 좁은 정수(`i8`~`u32`, 특히 `i32`와 `std.arena.Id.index`·`Id.generation`·`Pool.len`)의 직접 문자열 보간이 기본 엄격 `--release`에서 Cranelift 폴백 없이 LLVM으로 컴파일되고 Debug·JIT·WASM과 동일한 출력을 내야 한다.

### 재현

```avocet
fn f_id() -> str {
    let mut p = std.arena.Pool.new<i64>()
    let id = p.insert(42)
    return "{id.index}:{id.generation}:{p.len}"
}
```

수정 전 `avocet build --release --verbose`는 일반 `i8`~`u32` 매개변수·지역 변수·필드·원소·식 보간은 이미 LLVM으로 하강했으나, `"{id.index}"`·`"{id.generation}"`·`"{p.len}"`이 들어간 함수는 아래 오류로 실패(종료 코드 2)했다. (Windows x86-64)

```text
LLVM Release cannot lower 1 of 7 functions:
  1  operation 'avocet.str_interp'
       'f_id' (operation 'avocet.str_interp(i64, !avocet.str, i64, !avocet.str, i64)')
```

## 영향과 원인

- **영향받는 타깃:** LLVM Release(`avocet build --release` / `avocet run --release`) 및 WASM(`wasm32-wasip2`, `id.index`/`id.generation`의 부호 확장 판정).
- **원인 판단:**
  - [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)의 `MirRvalue::StringInterp` 하강은 `i8`/`i16`/`i32` 피연산자를 `operand_signed`로 부호/0 확장하고, `str_interp_supported`([`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs))도 `i8`~`u32`를 이미 허용한다.
  - 그러나 [`FnLowerer::place_avo_ty`](../../../crates/avocet-codegen-mlir/src/lower.rs)가 내장 제네릭 타입 `std.arena.Id<T>`의 `index`·`generation`(`u32`)과 `std.arena.Pool<T>`의 `len`(`i64`)을 처리하지 않고 `struct_fields`에서만 조회해 `None`을 반환했다.
  - 그 결과 `avocet.str_interp`의 `part_tys`에 `"?"`가 기록되어 `str_interp_supported`가 거부했고, WASM에서는 `operand_signed`가 `None`이 되어 `u32`를 부호 없는 확장이 아니라 기본 부호 있는 확장으로 처리할 수 있었다.
- 구현 결함이다.

## 범위

### 포함

- `std.arena.Id`의 `index`·`generation`(`u32`) 및 `std.arena.Pool`의 `len`(`i64`)에 대한 `place_avo_ty` 보완.
- 좁은 정수(`i8`..`u32`, `Id.index`/`Id.generation`/`Pool.len`, 동기·비동기·제네릭·컨테이너·포맷 지정자) 직접 보간의 엄격 `--release`(폴백 0건) 및 Debug·JIT·WASM 결과 일치 회귀 테스트.
- 기존 혼합 백엔드 ABI 테스트들이 의도적으로 Cranelift 폴백을 유도하려고 쓰던 `"{id.index}"` 편법을 명시적 테스트 전용 환경 변수(`AVOCET_TEST_CRANELIFT_FNS`)와 실제 잔여 제한(`avocet.old`)으로 분리.
- [LLVM 설계](../../design/codegen/llvm.md#known-limitations), [`CHANGELOG.md`](../../../CHANGELOG.md), 백로그 및 hotfix 목록 갱신.

### 제외

- 동명 `impl` 메서드, `old(...)`, `std.par.*`, Python FFI 동적 브리지 등 별도 hotfix 대상.
- 새로운 언어 의미론 변경.

## 관련 계약과 설계

- 설계: [LLVM Release 백엔드](../../design/codegen/llvm.md), [ADR-0026](../../adr/0026-strict-llvm-release-policy-and-async-lowering.md)
- 품질 기준: [백엔드 일치 기준](../../quality/backend-parity.md), [테스트 전략](../../quality/testing-strategy.md)

## 수정 계획

1. [x] 현재 소스·환경에서 사례와 기존 테스트를 확인하고 재현 명령, 영향 범위와 원인을 기록했다.
2. [x] `place_avo_ty` 누락과 기존 혼합 백엔드 테스트의 Cranelift 고정 방식을 정리했다.
3. [x] `lower.rs` 수정, 테스트 전용 `AVOCET_TEST_CRANELIFT_FNS` 분리, 좁은 정수·`Id` 보간 회귀 테스트를 구현했다.
4. [x] JIT, Debug, 엄격 LLVM Release, WASM, 혼합 백엔드 테스트와 문서를 검증했다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본·확장 보간 사례 | `cargo test -p avocet-cli --test week97_llvm_pools_maps_e2e -- narrow_integer_and_id_direct_interpolation` | 엄격 `--release` 7/7 LLVM(폴백 0건), JIT(`AVOCET_STRICT_ALLOC_AUDIT=1`)·Debug·Release 출력 일치 | 통과 |
| WASM 보간 일치 | `avocet build --target=wasm32-wasip2` + `wasmtime` (`i8`~`u32`, `Id.index`/`Id.generation`/`Pool.len`) | 네이티브와 동일 출력 | 통과 |
| 혼합 백엔드·MLIR 회귀 | `cargo test -p avocet-codegen-mlir` (48개), `week97`·`week93`·`week94`·`week87`·`pool_id_layout`·`multiword_boxes_closures`·`storage_matrix(ret)`·`map_matrix(workspace/key)`·`map_ownership` | 모두 통과 | 통과 |
| 포맷·정적 검사 | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` | 경고·오류 0건 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: MLIR `place_avo_ty`와 혼합 백엔드 테스트의 Cranelift 고정 경로.
- `AVOCET_TEST_CRANELIFT_FNS`는 환경 변수가 설정된 테스트에서만 동작하며 빌드 캐시 지문(`build_cache_fingerprint`)에 포함해 일반 `--release` 캐시와 섞이지 않는다.
- 실패 시 해당 변경을 되돌린다.

## 결과

### 적용한 수정

| 수정 | 위치 |
| --- | --- |
| `FnLowerer::place_avo_ty`에 `std.arena.Id`의 `index`·`generation`(`Ty::U32`)과 `std.arena.Pool`의 `len`(`Ty::I64`)을 추가해 `avocet.str_interp`의 `part_tys`와 WASM 부호 없는 확장을 정확히 결정한다. | [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs) |
| 혼합 백엔드 ABI 테스트가 더 이상 `"{id.index}"` 우회에 의존하지 않도록 테스트 전용 `AVOCET_TEST_CRANELIFT_FNS` 훅과 빌드 캐시 지문 반영을 추가했다. | [`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs), [`main.rs`](../../../crates/avocet-cli/src/main.rs) |
| 좁은 정수(`i8`..`u32`) 및 `Id.index`·`Id.generation`·`Pool.len`(동기·비동기·제네릭·컨테이너·포맷 지정자)의 엄격 `--release` 100% LLVM 회귀 테스트를 추가하고, 기존 혼합 백엔드 테스트·ASAN 스크립트 및 폴백 그룹화 테스트(`avocet.old`)를 갱신했다. | [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs), [`llvm_values_and_traps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs), [`llvm_workspace_records_e2e.rs`](../../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs), [`language_function_values_e2e.rs`](../../../crates/avocet-cli/tests/language_function_values_e2e.rs), [`memory_pool_id_layout_e2e.rs`](../../../crates/avocet-cli/tests/memory_pool_id_layout_e2e.rs), [`memory_multiword_boxes_closures_e2e.rs`](../../../crates/avocet-cli/tests/memory_multiword_boxes_closures_e2e.rs), [`memory_storage_matrix_e2e.rs`](../../../crates/avocet-cli/tests/memory_storage_matrix_e2e.rs), [`collections_map_matrix_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs), [`collections_map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_ownership_e2e.rs), [`verify-map-asan.py`](../../../tools/verify-map-asan.py) |
| [LLVM 설계](../../design/codegen/llvm.md)에서 `i32`/`Id.index` 직접 보간 제한을 제거하고, `CHANGELOG.md`·백로그·hotfix 목록을 갱신했다. | [`llvm.md`](../../design/codegen/llvm.md), [`CHANGELOG.md`](../../../CHANGELOG.md), [`backlog.md`](../../roadmap/backlog.md) |

### 미검증 플랫폼 및 참고

- 검증은 Windows x86-64(Clang/LLVM, Cranelift JIT/Debug, Wasmtime)에서 수행했다. Linux/macOS 및 Linux ASAN 러너(`tools/verify-map-asan.py`)는 로컬 환경 밖이므로 미실행이다.

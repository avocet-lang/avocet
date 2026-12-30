# MLIR `lower.rs` 리팩터링 기준선 기록

> 계획 문서: [MLIR `lower.rs` 구조 개선 계획](mlir-lower-structure.md)
> 대상: [`crates/avocet-codegen-mlir/src/lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)

이 문서는 단계 0에서 확립한 기준선, 재현 정보, 직접 검증 결과, 성능·메모리 기준값, 그리고 이후 단계별 비교 기록을 보관한다.

---

## 1. 기준선 요약 및 재현 정보

기준선은 단계 0b 직후의 깨끗한 작업 트리에서 두 번 연속 기록(`record`)하고 비교(`compare`)해 **차이 0건**을 확인했다.

| 항목 | 값 |
| --- | --- |
| 기준선 커밋 | `42943e511e20b678f3f3725f7c11ca175f9da68f` (`42943e5`, 단계 0b 완료) |
| 선행 커밋 | `55b0f0b` (단계 0a), `c341fb0` (단계 0 시작 직전) |
| 작업 트리 변경 | 없음 (`dirty: false`) |
| 호스트 플랫폼 | Windows 11 x86-64 (`x86_64-pc-windows-msvc`) |
| 빌드 설정 | `debug` (`test` 프로필), `RUSTFLAGS` 없음 (성능 측정은 `--release`) |
| 기능 플래그 | `avocet-codegen-mlir/mlir` |
| `rustc` | `rustc 1.100.1 (20ddd0171 2026-11-25)`, LLVM 23.1.5 |
| `cargo` | `cargo 1.100.1 (3acc79c0c 2026-11-05)` |
| `cargo-nextest` | `cargo-nextest 0.9.154 (9849ad241 2026-12-14)` |
| `clang` (Windows) | `clang version 23.1.7` (`C:\Program Files\LLVM\bin\clang.exe`, `x86_64-pc-windows-msvc`) |
| Python | `3.13.3` |
| Wasmtime | `wasmtime 51.0.2 (64d947f7a 2026-12-17)` |
| `Cargo.lock` SHA-256 | `955d05800d5367bfe89f5c5d7029df35d74965346093ddc60888cc1e5badfc1d` |
| `lower/baseline.rs` SHA-256 | `b004c1eb25fdb71ca059897eeaf5d99fa5c3d42fdc02075c28c4e888373f901c` |
| `tools/lowering-baseline.py` SHA-256 | `9456d9cbb47559521175fd94dc2c3a3a22fbb8976a8dbf591556dd8721e5ce52` (0b 기록 시점) / `3807a92b2d76fb3cd773f7a9bc7e65483d440dec57e520a921938e25abc30a95` (0c에서 `measure` 타깃명 수정 후) |
| `manifest.json` SHA-256 (`42943e5`) | `9e21f0b4dfccdc9bd52b13f940e62ea85e3247b8e8dc49ff4d36e708298178e0` |

### 실행 명령 및 환경 변수

```sh
python tools/lowering-baseline.py record --out target/lowering-baseline/42943e5
python tools/lowering-baseline.py record --out target/lowering-baseline/42943e5_check
python tools/lowering-baseline.py compare target/lowering-baseline/42943e5 target/lowering-baseline/42943e5_check
python tools/lowering-baseline.py deps
python tools/lowering-baseline.py measure --samples 15 --warmup 2 --repeats 5 --out target/lowering-baseline/42943e5_measure.json
```

하네스 내부 실행 명령:

```sh
AVOCET_LOWERING_BASELINE=<OUT_DIR> cargo test --offline -p avocet-codegen-mlir --features mlir --lib lower::baseline::lowering_baseline -- --exact --nocapture
```

### 기록된 입력·산출물 규모 (`42943e5`)

| 항목 | 수량 |
| --- | ---: |
| 전체 입력 | 873개 (`tests/`·`examples/` `.avo` 600개 + E2E 원시 문자열 273개) |
| `lower_and_check` 하강 성공 | 681개 |
| `lower_and_check_for_codegen` 하강 성공 | 680개 |
| 관측된 `avocet.*` 연산 이름 | 130개 |
| 패닉 발생 입력 | 0개 |
| 기록 파일 수 (덤프·LLVM IR·워크스페이스 IR) | 5,448개 |
| 다중 모듈 워크스페이스 IR | 4개 (`llvm_transitive_records`, `map_mixed`, `map_narrow_mixed`, `remediation_r2_modules`, 모두 `ok`) |

워크스페이스 LLVM IR SHA-256 (`42943e5`):

| 워크스페이스 | 상태 | LLVM IR SHA-256 |
| --- | :---: | --- |
| `llvm_transitive_records` | `ok` | `d24f6fe4bed267d191342f5c07d37ededcb75ed5c7412539f84636b3129dedfa` |
| `map_mixed` | `ok` | `6db4f5bc12254e790db8da8052a0cc774ceb881f20f2be2099154e45279f8888` |
| `map_narrow_mixed` | `ok` | `8dd8fc53d8992d8d14238950ed6ba4dadac7a0e0fdaf40e1a96e9cab21a0349f` |
| `remediation_r2_modules` | `ok` | `0b08b113418ead82784da731f772aa1abdaeeef3c28f50c24b4e5133846023f0` |

### 비교 도구 무결성 검증 (단계 0a)

같은 커밋의 두 기록은 `manifest.json` SHA-256까지 일치했고, 다음 변조 사본 3종은 `compare`가 모두 0이 아닌 종료 코드(`1`)로 거부하는 것을 확인했다.

1. 덤프 파일 1바이트 반전(`flip_byte`): 디스크 해시 불일치 탐지 및 거부
2. 입력 1건 삭제(`drop_input`): 입력 집합 차이 탐지 및 거부
3. HIR 진단 메시지 1글자 수정(`mutate_diag`): 진단 차이 탐지 및 거부

---

## 2. 직접 검증 및 `None` 경로 고정 (단계 0b)

### 미커버 8개 연산 처리 결과

| 연산 | 처리 방법 | 위치 | 결과 |
| --- | --- | --- | --- |
| `avocet.c_call` | 하네스 입력 포함(`tests/ffi_data`, `tests/ffi_callbacks`) | [`baseline.rs`](../../crates/avocet-codegen-mlir/src/lower/baseline.rs) | 기준선 출현 확인 |
| `avocet.ffi_read_field` | 하네스 입력 포함(`tests/ffi_data/field_read.avo`) | [`baseline.rs`](../../crates/avocet-codegen-mlir/src/lower/baseline.rs) | 기준선 출현 확인 |
| `avocet.c_strlen` | 실행 fixture 및 JIT/Debug/Release E2E 추가 | [`c_str_view.avo`](../../tests/ffi_data/c_str_view.avo), [`ffi_lists_and_structs_e2e.rs`](../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs) | 통과 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| `avocet.promote_optional_payload` | 옵션 필드 레코드 캡처 승격 테스트 추가 | [`mlir_dialect_tests.rs`](../../crates/avocet-codegen-mlir/tests/mlir_dialect_tests.rs) | 통과 및 기준선 출현 확인 |
| `avocet.iter_next` | `for "a" in "abc"` 하강 및 `E4017` 거부 테스트 추가 | [`mlir_dialect_tests.rs`](../../crates/avocet-codegen-mlir/tests/mlir_dialect_tests.rs) | 통과 및 기준선 출현 확인 |
| `avocet.coalesce` | 도달 불가 근거 기록 + MIR 거부 입력·합성 MIR 단위 테스트 | [`baseline.rs`](../../crates/avocet-codegen-mlir/src/lower/baseline.rs) | 통과 |
| `avocet.match_pattern` | 합성 `MirTerminator::SwitchMatch` MIR 단위 테스트 | [`baseline.rs`](../../crates/avocet-codegen-mlir/src/lower/baseline.rs) | 통과 (합성 `bb0_match_1` 검증 포함) |
| `avocet.unsupported_mutable_argument` | 미지 타입 기반 `MirPlace::Field` `mut` 인자 합성 MIR 테스트 | [`baseline.rs`](../../crates/avocet-codegen-mlir/src/lower/baseline.rs) | 통과 (WASM·native 모두 확인) |

`avocet.coalesce` 도달 불가 근거:
- `cfg_builder`가 `??`를 `MirTerminator::SwitchTry`로 하강하므로 일반 제어 흐름에 `MirRvalue::Binary { op: BinaryOp::Coalesce }`가 남지 않는다.
- 계약 하강은 `BinaryOp::Coalesce`를 지원 연산 목록에서 제외한다.
- 남은 경로는 `native_par` 커널이지만, MIR 커널 검사(`E5010`)가 옵션 캡처·원소를 거부한다. MIR 진단을 무시하고 `lower_mir_for_native_release`를 호출하거나 합성 `MirRvalue::Binary`를 하강할 때만 `avocet.coalesce`가 방출된다.

### `None` 부수 효과 경로 3종 단위 테스트

| 경로 | 테스트 (`lower::baseline::direct_verification_tests`) | 반환 | 고정된 `ops` / `next_ssa` 변화 |
| --- | --- | :---: | --- |
| `task.__timeout` (`Timeout(str)` 미보유 오류 enum) | `none_path_task_timeout_without_timeout_variant_records_side_effects` | `None` | `ConstInt`, `AvocetDup` 2개 추가, `next_ssa +1` |
| `Duration` 알 수 없는 메서드 | `none_path_duration_unknown_method_records_side_effects` | `None` | `avocet.load` 1개 추가, `next_ssa +1` |
| native `.__slice` (비-`i64` 인덱스) | `none_path_native_slice_non_i64_index_records_side_effects` | 폴스루 | `avocet.list_slice` 미방출, 폴스루 `ConstBool` 2개 + 일반 호출 폴백 3개, `next_ssa +5` |

---

## 3. 성능, 메모리 및 결정성 기준값 (`42943e5`)

### MIR → MLIR 하강 시간 (`measure`, Release 빌드)

전체 유효 입력 680개, 예열 2회, 표본당 5회 반복, 15표본 측정:

| 지표 | 중앙값 | 범위 (최소 – 최대) | 허용 회귀 기준 |
| --- | ---: | ---: | --- |
| 검사 모드 (`inspect_ms`) | 769.835 ms | 758.475 – 847.397 ms | 5% 이내 |
| WASM 모드 (`wasm_ms`) | 833.865 ms | 821.526 – 1246.975 ms | 5% 이내 |
| native 모드 (`native_ms`) | 1003.175 ms | 987.521 – 1093.250 ms | 5% 이내 |
| 합계 (`total_ms`) | 2614.943 ms | 2574.562 – 3187.623 ms | 5% 이내 |
| Peak RSS (`PeakWorkingSetSize`) | 220.266 MiB | 218.887 – 220.566 MiB | 3% 이내 |

### 대표 프로그램 전체 컴파일 시간·메모리·결정성 (`avocet build --release --verbose`)

각 대상당 예열 1회 + 측정 5회의 중앙값. `clang`/`link` 제외 시간은 `--verbose` 프로파일의 `total - clang - link`다.

| 항목 | 파일 | 전체 (벽시계) | 프로파일 합계 | `clang`·`link` 제외 | Peak RSS | IR/WASM 결정성 | 오브젝트 결정성 |
| --- | --- | ---: | ---: | ---: | ---: | :---: | :---: |
| 대형 레코드·enum | `tests/llvm_values/records_enums.avo` | 1553.72 ms | 1539.74 ms | 437.60 ms | 24.16 MiB | 일치 (`00da0bd7…`) | 일치* (`3f393df0…`) |
| 대형 언어 통합 | `tests/llvm_values/lang_integration.avo` | 1565.12 ms | 1552.36 ms | 441.98 ms | 25.73 MiB | 일치 (`ce7a5a0f…`) | 일치* (`1add86d9…`) |
| FFI (`--emit-obj`) | `tests/ffi_data/field_read.avo` | 23.13 ms | 10.35 ms | 10.35 ms | 13.89 MiB | 일치 (`93bbb65e…`) | 일치* (`122905ff…`) |
| 비동기·Map | `tests/llvm_values/map_borrowed_iteration_async.avo` | 1532.92 ms | 1521.00 ms | 428.94 ms | 23.26 MiB | 일치 (`e8ac8f2b…`) | 일치* (`9e7cea55…`) |
| Pool | `tests/llvm_values/pool_value_kinds.avo` | 1597.63 ms | 1584.75 ms | 442.37 ms | 24.37 MiB | 일치 (`d8c9132f…`) | 일치* (`6f38f63e…`) |
| `std.par` | `tests/llvm_values/std_par.avo` | 1802.07 ms | 1785.76 ms | 470.93 ms | 29.29 MiB | 일치 (`5309510b…`) | 일치* (`ad2aa1ec…`) |
| WASM 컴포넌트 | `tests/wasm/component_values.avo` | 18.14 ms | 5.53 ms | 5.53 ms | 12.00 MiB | 일치 (`d0707717…`) | 해당 없음 |

`*` Windows `clang 23.1.7`이 생성하는 COFF `.obj`는 헤더 오프셋 `4..8`(`TimeDateStamp`)에 컴파일 시각(초)을 기록하므로, 1초를 넘겨 재컴파일하면 해당 4바이트만 달라진다. `TimeDateStamp` 4바이트를 0으로 정규화한 뒤 비교하면 6개 대상 모두 100% 비트 일치한다.

### 객체 캐시 재사용 검증 ([객체 캐시 설계](../design/codegen/object-cache.md))

`AVOCET_TEST_REQUIRE_LLVM=1` 환경에서 확인:
- `packages_object_cache_e2e`: 12/12 통과
- `llvm_workspace_records_e2e::workspace_release_reuses_llvm_objects_of_unchanged_modules`: 통과

---

## 4. 이번 작업에서 고치지 않고 기록한 발견 사항

- **`llvm_lower.rs`의 프로세스 전역 `LLVM_TMP_SEQ` IR 레지스터 명명**: [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs)가 `%stack_field_N`, `%record_field_N`, `%field_ptr_N`(5147, 5184, 5202, 5220줄) 및 `emit_abi_pack_i128`의 `%abi_lo_N`, `%abi_hi_wide_N`, `%abi_hi_N`, `%abi_pair_lo_N`(226-230줄)에 `self.fresh(...)` 대신 프로세스 전역 `static LLVM_TMP_SEQ: AtomicU64`를 사용한다. 단일 모듈 CLI 호출에서는 항상 1부터 시작하지만, 한 프로세스 안에서 여러 모듈을 연속 또는 병렬로 `native_release_ir`에 넘기면 번호가 실행 순서에 의존한다. 이번 작업 범위 밖이므로 `llvm_lower.rs`는 수정하지 않았고, [`baseline.rs`](../../crates/avocet-codegen-mlir/src/lower/baseline.rs)의 `normalize_llvm_global_seq`가 위 7개 접두사의 숫자 접미사를 모듈 내 최초 등장 순으로 `1, 2, ...` 재번호화하여 단일 프로세스 실행 결과를 결정적으로 재현한다. (2026-12-30에 [LLVM 오브젝트 캐시 hotfix](../hotfix/completed/2026-12-30-llvm-object-cache-global-names.md)가 전역 번호를 없애고 이 정규화도 지웠다.)

- **`.github/lsan-suppressions.txt`의 Windows CRLF 줄바꿈**: Windows 체크아웃에서 [`.github/lsan-suppressions.txt`](../../.github/lsan-suppressions.txt)가 CRLF로 저장되어 WSL Linux LSan이 `suppressions=...` 옵션을 파싱할 때 실패한다. 이번 작업 범위 밖이므로 추적 파일은 수정하지 않고, WSL 실행 시 임시 디렉터리에서 LF로 변환한 복사본을 사용한다.
- **중간 단계 WSL ASAN 실행 조정 (사용자 합의)**: 매 하위 단계마다 873개 입력의 MLIR·LLVM IR·WASM 바이트 0-diff 비교가 보장되므로, 중간 고위험 단계(3b 이후)에서는 Windows 측 게이트(`AVOCET_STRICT_ALLOC_AUDIT=1` E2E, WASM `AVOCET_REQUIRE_WASMTIME=1` E2E, `AVOCET_TEST_REQUIRE_LLVM=1` E2E)를 모두 통과시키고, 장시간 소요되는 WSL ASAN(`verify-map-asan.py` + `run-local-tests.py asan`)은 9단계 완료 후 최종 검증에서 1회 일괄 실행한다. (3b에서는 LLVM 생성 코드 ASAN 38/38 통과까지 확인 후 중단.)

---

## 5. 단계별 비교 기록

| 단계 | 부모 커밋 | 후보 커밋 | 기준선 비교 | `deps` | 비고 |
| --- | --- | --- | :---: | :---: | --- |
| 0a | `c341fb0` | `55b0f0b` | 하네스 추가 (2회 연속 0건, 변조 3종 거부) | 통과 | 제품 코드 무변경 (`#[cfg(test)] mod baseline;`만 선언) |
| 0b | `55b0f0b` | `42943e5` | 입력 +3건 (`870 -> 873`), 2회 연속 0건 | 통과 | 8개 연산 직접 검증 + `None` 경로 3종 단위 테스트, 60/60 + FFI E2E 통과 |
| 0c | `42943e5` | `540aafa` | 하강 코드 무변경 | 통과 | 본 문서 및 성능·메모리 기준값 기록 |
| 1a | `540aafa` (`42943e5`) | `1f983d5` | 0건 (`manifest.json`: `a365527d…`) | 통과 (3모듈, `pub(super)` 8) | `lower/consts.rs` 이동, `wasm_cross_module_e2e` 10/10 |
| 1b | `1f983d5` | `327ebda` | 0건 (`manifest.json`: `47465940…`) | 통과 (4모듈, `pub(super)` 13) | `lower/descriptors.rs`·`map_release_plan_tests` 이동, 관련 E2E 86/86 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 2a | `67e9afa` (`327ebda`) | `6b12517` | 0건 (`manifest.json`: `ebba2609…`) | 통과 (5모듈, `pub(super)` 39) | `lower/layout.rs` 이동 (26개 순수 조회 함수, `&mut self`/`ops` 없음), 관련 E2E 27/27 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 2b | `6b12517` | `283b6ac` | 0건 (`manifest.json`: `ae7d3c3b…`) | 통과 (6모듈, `pub(super)` 44) | `lower/coerce.rs` 이동 (5개 타입 맞춤 메서드, `coerce_int`의 `ops.last_mut()` 보존), `numerics_sized_integer_overflow_e2e` 3/3 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 3a | `882552b` (`283b6ac`) | `4173e6f` | 0건 (`manifest.json`: `88929be0…`) | 통과 (7모듈, `pub(super)` 48) | `lower/slots.rs` 이동 (자유 함수 5개, `replaces_list` 비공개), `language_mutable_place_arguments_e2e` 9/9 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 3b | `4173e6f` | `4b17588` | 0건 (`manifest.json`: `c3490e17…`) | 통과 (8모듈, `pub(super)` 62) | `lower/places.rs` 이동 (15개 메서드, `write_slot_key` 비공개), MVS/Map/heap-release E2E (`AVOCET_STRICT_ALLOC_AUDIT=1`) + WASM E2E 100/100 (`AVOCET_REQUIRE_WASMTIME=1`), WSL ASAN LLVM 38/38 통과 후 최종 검증으로 일괄 이관 |
| 3c | `4b17588` | `376423f` | 0건 (`manifest.json`: `eac4b36f…`) | 통과 (9모듈, `pub(super)` 69) | `lower/checked_ops.rs` 이동 (7개 메서드 전부 `pub(super)`), `numerics_shift_and_clamp_traps_e2e` + `numerics_integer_boundary_matrix_e2e` 97/97 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 4a | `ecf9976` (`376423f`) | `5b77f0d` | 0건 (`manifest.json`: `fa6a9ac8…`) | 통과 (10모듈, `pub(super)` 71) | `lower/contracts.rs` 이동 (8개 함수, `pub(super)` 2), 계약 E2E 16/16 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 4b | `5b77f0d` | `ba1ef97` | 0건 (`manifest.json`: `88b00005…`) | 통과 (11모듈, `pub(super)` 74) | `lower/par_kernel.rs` 이동 (6개 함수, `pub(super)` 3) + `native_par.rs` 명시 임포트, `compute_llvm_std_par_e2e` 4/4 + GPU/SIMD 단위 테스트 |
| 4c | `ba1ef97` | `b0375d1` | 0건 (`manifest.json`: `0f753ddb…`) | 통과 (12모듈, `pub(super)` 75) | `lower/ffi.rs` 이동 (`CRecordBox` 재내보내기 + 2개 메서드), FFI E2E 18/18 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 4d | `b0375d1` | `8a4719a` | 0건 (`manifest.json`: `01ce028b…`) | 통과 (13모듈, `pub(super)` 76) | `lower/py.rs` 이동 (3개 함수, `pub(super)` 1), `ffi_llvm_python_e2e` 5/5 (`AVOCET_TEST_REQUIRE_LLVM=1`) |
| 4e | `8a4719a` | `fb5cf7b` | 0건 (`manifest.json`: `686151c9…`) | 통과 (14모듈, `pub(super)` 78) | `lower/runtime_calls.rs` 이동 (3개 메서드, `pub(super)` 2), 런타임/JSON/시간/비동기 E2E 19/19 + `None` 경로 단위 테스트 |
| 4f | `fb5cf7b` | `3d563cf` | 0건 (`manifest.json`: `57cd4926…`) | 통과 (15모듈, `pub(super)` 80) | `lower/promote.rs` 이동 (2개 함수 전부 `pub(super)`), `mlir_dialect_tests` + `async_task_scope_cancellation_e2e` 3/3 |
| 5a | `59ab0da` (`3d563cf`) | `37475d4` | 0건 (`manifest.json`: `482d9235…`) | 통과 (16모듈, `pub(super)` 81) | `lower/rvalues.rs` 이동 (`lower_rvalue` 원형 유지 + 비공개 도우미 2개), `llvm_values_and_traps_e2e` 20/20 + `wasm_cli_e2e` 95/95 |
| 5b | `37475d4` | `5dc774f` | 0건 (`manifest.json`: `76ac0ce5…`) | 통과 (17모듈, `pub(super)` 82) | `lower/terminators.rs` 이동 (`lower_switch_match`), `llvm_values_and_traps_e2e` 20/20 + 0b 직접 검증 통과 |
| 6a | `03df2b1` (`5dc774f`) | `4eeb47a` | 0건 (`manifest.json`: `c7501066…`) | 통과 (17모듈, `pub(super)` 82) | `lower/rvalues.rs` 내 `lower_convert`, `lower_unary`, `lower_binary` 추출 (`ops.last_mut()` 보존), 수치 E2E 96/96 |
| 6b | `4eeb47a` | `32069d7` | 0건 (`manifest.json`: `d0c47fb1…`) | 통과 (17모듈, `pub(super)` 82) | `lower/rvalues.rs` 내 `lower_variant_field`, `lower_unwrap_try`, `lower_propagate_try` 추출, enum/values E2E 23/23 |
| 6c | `32069d7` | `6626512` | 0건 (`manifest.json`: `5c41e51d…`) | 통과 (18모듈, `pub(super)` 85) | `lower/aggregates.rs` 생성 (`lower_alloc_at`, `lower_struct_init`, `lower_stack_struct_init`), 스토리지 매트릭스/워크스페이스/WASM E2E 36/36 (`AVOCET_STRICT_ALLOC_AUDIT=1`) |
| 6d | `6626512` | `06cb215` | 0건 (`manifest.json`: `ae4f963a…`) | 통과 (18모듈, `pub(super)` 90) | `lower/aggregates.rs`에 `lower_list_init`, `lower_stack_list_init`, `lower_tuple_init`, `lower_map_init`, `lower_string_interp` 추출, Map/매트릭스/WASM E2E 54/54 (`AVOCET_STRICT_ALLOC_AUDIT=1`) |
| 7a | `06cb215` | `2d6dddd` | 0건 (`manifest.json`: `e86ae1de…`) | 통과 (19모듈, `pub(super)` 91) | `lower/calls.rs` 생성 (`Call` 암 전체를 `lower_call`로 추출), `llvm_values_and_traps_e2e` 20/20 + `wasm_cli_e2e` 95/95 |
| 7b | `2d6dddd` | `eecea8d` | 0건 (`manifest.json`: `1d6a68ad…`) | 통과 (20모듈, `pub(super)` 93) | `lower/collection_calls.rs` 생성 (Map 분배 1, 6번), Map/WASM E2E 35/35 |
| 7c | `eecea8d` | `902fa47` | 0건 (`manifest.json`: `aa0277df…`) | 통과 (20모듈, `pub(super)` 96) | 리스트·문자열 분배 5, 12, 13번 추출, 힙 해제/MVS/WASM E2E 138/138 |
| 7d | `902fa47` | `da61f51` | 0건 (`manifest.json`: `39daa53a…`) | 통과 (20모듈, `pub(super)` 98) | native Pool(15번)과 WASM 메서드(16번) 추출. 16번은 시스템 호출(`calls`) → `len`·Pool(`collection_calls`) 순서를 유지, Pool·Map/WASM E2E 151/151 |
| 7e | `da61f51` | `04ab839` | 0건 (`manifest.json`: `df631be9…`) | 통과 (20모듈, `pub(super)` 98) | `calls.rs` 안에서 clamp, 클로저, 니치 `Some`, enum 생성자(4, 7, 8, 11번) 추출, 클로저/함수 값/재귀 enum E2E 12/12 |
| 7f | `04ab839` | `fd9fb87` | 0건 (`manifest.json`: `b98e0b44…`) | 통과 (20모듈, `pub(super)` 98) | 대상 해석과 일반 호출(17-20번) 추출. `lower_call`은 순서표대로 분배만 한다, 모듈 간 WASM/진단/비동기/`std.par` E2E 22/22 |
| 8a | `fd9fb87` | `6162882` | 0건 (`manifest.json`: `080a2019…`) | 통과 (20모듈, `pub(super)` 100) | `FnLowerer::new`의 슬롯 분석을 `slots::analyze_slots`로 이동. 고치는 타입 표 3개는 `&mut` 인자로 드러냄, `ffi.addr_of`/가변 장소/MVS E2E 21/21 |
| 8b | `6162882` | `af144b4` | 0건 (`manifest.json`: `3a473b0a…`) | 통과 (20모듈, `pub(super)` 104) | 진입 프롤로그와 비동기 프레임을 `slots::lower_entry_frame`으로 이동 (`EntryFrame` 반환). `slotted`는 `slots`만 쓰므로 `deps`의 `lower.rs` 예외 제거, 비동기 프레임/타임아웃/스택 값 E2E 13/13 |
| 9a | `af144b4` | `8cecfca` | 0건 (`manifest.json`: `975ed1f7…`) | 통과 (20모듈, `pub(super)` 103) | `ContractCheck`를 `contracts::lower_contract_check`로 이동, 계약 조건/이전 값 E2E 9/9 |
| 9b | `8cecfca` | `d3db91a` | 0건 (`manifest.json`: `d6819d35…`) | 통과 (21모듈, `pub(super)` 104) | `lower/insts.rs` 생성 (`lower_inst`, 대입·복합 대입·`promote_atomic` 메서드), 시프트/Map 순서/MVS/힙 해제 E2E 66/66 |
| 9c | `d3db91a` | `ffda121` | 0건 (`manifest.json`: `e078f6b9…`) | 통과 (21모듈, `pub(super)` 104) | `terminators::lower_terminator` 추출. `lower_cfg_body`는 조율만 한다, 비동기 프레임/LLVM 값 E2E 25/25 |

### 중간 검증 시점 (단계 5b `5dc774f`)

- **기준선 연결**: `42943e5` → `1a` → … → `5b` 모든 15개 순수 이동 커밋 0-diff 확인.
- **성능 (`measure`, 15표본 Release, 단계 0 대비)**: `inspect` 787.397 ms (+2.28%), `wasm` 855.038 ms (+2.54%), `native` 1032.319 ms (+2.91%), 합계 2692.241 ms (+2.96%, 기준 5% 이내), Peak RSS 219.832 MiB (-0.20%, 기준 3% 이내).
- **객체 캐시 재사용 (`AVOCET_TEST_REQUIRE_LLVM=1`)**: `packages_object_cache_e2e` + `llvm_workspace_records_e2e` 19/19 통과.
- **모듈 줄 수**: `lower.rs` 1,706줄(원래 ~9,000줄), `rvalues.rs` 2,081줄, `places.rs` 885줄, `runtime_calls.rs` 721줄, `descriptors.rs` 618줄, `layout.rs` 581줄, `par_kernel.rs` 574줄, `contracts.rs` 554줄, `checked_ops.rs` 445줄, `py.rs` 390줄, `ffi.rs` 377줄, `consts.rs` 245줄, `promote.rs` 195줄, `slots.rs` 174줄, `coerce.rs` 155줄, `terminators.rs` 96줄. (전체 CI 회귀 및 WSL ASAN은 사용자 합의에 따라 단계 9 완료 후 최종 검증에서 일괄 실행.)

### 단계 7 완료 시점 (`fd9fb87`)

- **성능 (`measure`, 15표본 Release, 단계 0 대비)**: `inspect` 774.047 ms (+0.55%), `wasm` 839.609 ms (+0.69%), `native` 1005.225 ms (+0.20%), 합계 2620.711 ms (+0.22%), Peak RSS 224.375 MiB (+1.87%). 기준은 시간 5%, Peak RSS 3% 이내다.

### 단계 9 완료 시점 (`ffda121`)

- **기준선 연결**: `42943e5`부터 `9c`까지 모든 하위 단계가 직전 단계와 0건 차이다. `9c`는 커밋한 뒤에 비교했다.
- **성능**: 단계 9의 `measure`는 실행하지 않았다.
- **모듈 줄 수**: `lower.rs` 832줄, `slots.rs` 693줄, `collection_calls.rs` 689줄, `calls.rs` 676줄, `contracts.rs` 665줄, `insts.rs` 342줄, `terminators.rs` 228줄.
- **남은 항목**: [계획 6.19절](mlir-lower-structure.md#619-최종-검증과-문서--필수)의 전체 회귀(Windows, WSL), 단계 0과 `9c`의 직접 비교, 단계 9 성능 측정, WSL ASAN, 대표 프로그램의 빌드 시간과 결정성 측정은 아직 실행하지 않았다. 따라서 이 리팩터링은 완료가 아니다.

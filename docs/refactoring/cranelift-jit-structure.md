# Cranelift `jit.rs` 구조 개선 계획

> 상태: **구현 및 검증 완료 (1~9단계 완료)**
> 대상: `crates/avocet-codegen-cranelift/src/jit.rs` (리팩터링 전 참고 규모: 9,961줄 → [`jit/mod.rs`](../../crates/avocet-codegen-cranelift/src/jit/mod.rs) · [`cfg/mod.rs`](../../crates/avocet-codegen-cranelift/src/cfg/mod.rs) 등으로 분리) 및 인접 모듈([`aot.rs`](../../crates/avocet-codegen-cranelift/src/aot.rs), [`lib.rs`](../../crates/avocet-codegen-cranelift/src/lib.rs), [`linker.rs`](../../crates/avocet-codegen-cranelift/src/linker.rs), `jit_*.rs`)

## 1. 목적 및 범위

### 1.1 핵심 목표

이 계획의 목표는 `jit.rs`를 기계적으로 여러 파일로 나누는 것이 아니라, **JIT 실행**, **AOT 컴파일**, **공용 CFG 하강**, **런타임 ABI 바인딩** 네 축의 책임과 의존 방향을 바로잡는 것이다.

1. **의존성 역전 해소**: 현재 [`aot.rs`](../../crates/avocet-codegen-cranelift/src/aot.rs)와 [`linker.rs`](../../crates/avocet-codegen-cranelift/src/linker.rs)가 공용 코드 생성 로직(`ProgramMeta`, `RtFuncs`, `StringSource`, `prepare_program`, `compile_user_fn`, `compile_native_cfg_fn` 등)을 `crate::jit`에서 가져다 쓰는 역전 구조를 제거하고, JIT와 AOT가 동등한 소비자로 공용 코드 생성 계층을 사용하게 한다.
2. **`compile_native_cfg_body` 분해**: 단일 함수(`L3927-L8891`, 참고 규모 4,965줄) 내부에 14개 인라인 클로저와 모든 `MirInst`/`MirRvalue`/`MirTerminator` 하강이 뒤섞인 구조를 역할별 모듈과 함수로 분리한다.
3. **명시적 경량 상태 관리**: 거대한 만능 `Context` 구조체를 만들지 않고, 불변 설정·참조 테이블·사전 등록 트랩·국소 가변 상태를 작은 구조체와 좁은 `&mut` 인자로 분리한다.
4. **코드 이동과 구조 분해의 엄격한 분리**: 파일·모듈 이동 단계(1~4b단계)와 내부 분해 단계(5a~8c단계)를 별도 커밋으로 구분하고, **1~4b단계 완료 시점에 중간 검증 및 승인 게이트**를 둔다.
5. **완전한 동작·결정성·성능 보존**: 기존 MIR 의미론, 소유권 규칙, 런타임 ABI, 트랩 처리, 호출 디스패치 순서, CLIF/캐시 키 결정성 및 실행·컴파일 성능을 보존한다.

### 1.2 비범위 (Out of Scope)

- 새로운 언어 기능, MIR 명령, 런타임 함수 또는 최적화 추가 금지
- 이번 리팩터링과 무관한 기존 버그 수정 금지
- 외부 크레이트 공개 API([`lib.rs`](../../crates/avocet-codegen-cranelift/src/lib.rs)의 `pub use` 및 공개 함수 시그니처) 변경 금지
- 다음 항목은 이번 작업 범위에서 제외하고 별도 후속 계획으로 분리한다([8절](#8-후속-계획으로-분리된-항목)):
  - JIT 단일/다중 모듈 테스트 실행기 중복 제거(`build_jit_isa`, `run_compiled_test`)
  - JIT/AOT 간 함수 시그니처 구성 공통화(`make_mir_fn_signature`)
  - [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/support/ownership.rs) (이관 후 `support/ownership.rs`, 참고 규모 3,529줄) 내부 구조 분해

---

## 2. 현행 소스 분석

### 2.1 `jit.rs` 내부 책임 혼재 현황

리팩터링 전 `crates/avocet-codegen-cranelift/src/jit.rs`에는 서로 다른 네 계층의 코드가 혼재되어 있었다(줄 수는 규모 파악용 참고 지표).

| 구분 | 줄 범위 | 참고 규모 | 주요 심볼 | 실제 소비자 |
| --- | --- | ---: | --- | --- |
| 공용 하위 모듈 선언 | `L41-L61`, `L324-L335` | ~30줄 | `jit_c_abi`, `jit_contracts`, `jit_core`, `jit_cow`, `jit_ffi`, `jit_json`, `jit_ownership`, `jit_par`, `jit_project`, `jit_py`, `jit_sys`, `jit_task`, `jit_unused_loads`, `jit_values` | JIT + AOT + Linker + CLI/MCP |
| MIR 전처리·상수 평가 | `L64-L323`, `L9860-L9869` | ~270줄 | `is_native_builtin_import`, `collect_local_consts*`, `const_literals`, `prepare_program`, `eval_consts` | JIT + AOT + Linker + `lib.rs` |
| 런타임 ABI 선언/임포트 | `L341-L628`, `L2653-L2973` | ~608줄 | `RtFuncs`, `LocalRtRefs`, `RtFuncs::import_into`, `declare_import`, `declare_runtime_funcs` | JIT + AOT |
| 문자열 리터럴 전략 | `L630-L759` | ~130줄 | `StringPool`, `static_string_data`, `StringSource`, `LocalStringSource`, `AotStrings` | JIT + AOT |
| 프로그램 메타데이터·선택 | `L761-L1055`, `L1517-L1528` | ~306줄 | `NativeExport`, `ProgramMeta`, `select_owned_cfg`, `native_exports`, `record_slot`, `variant_box`, `index_by_name`, `target_type_name` | JIT + AOT + Linker + `jit_*` |
| 값·레이아웃·동등성 헬퍼 | `L1057-L1456` | ~400줄 | `signed_magic_i64`, `float_to_word`, `word_to_value`, `clif_val_ty`, `load_layout_value`, `store_layout_value`, `list_element_stride`, `emit_primitive_eq`, `MapEqRefs`, `emit_map_eq` | JIT + AOT + `jit_cow`/`jit_par`/`jit_values`/`jit_ffi` |
| **JIT 전용 실행기·재배치·심볼** | `L1530-L2651`, `L9822-L9858`, `L9897-L9961` | ~1,223줄 | `FarJitModule`, `has_near_relocs`, `compile_and_run_tests`, `compile_and_run_project_tests`, `compile_test_fn`, `ProgramArgs`, `check_jit_audit`, `register_runtime_symbols`, 단위 테스트 | **JIT 전용** |
| FBIP 후보 판별·리프 특수화 | `L1458-L1515`, `L2975-L3459` | ~543줄 | `emit_drop_reuse`, `reuse_released_fields`, `is_leaf_fbip_candidate`, `compile_fbip_unique_leaf_fn`, `contracted_fbip_general`, `use_fbip_cfg_path` | JIT + AOT (리프는 AOT 전용) |
| 공용 CFG 진입점·비동기 프레임 | `L3461-L3627`, `L9716-L9820` | ~271줄 | `compile_native_cfg_fn`, `AsyncFrameLayout`, `frame_var_offset`, `compile_user_fn` | JIT + AOT |
| Map·Tagged 박스·카나리 헬퍼 | `L3628-L3925` | ~298줄 | `emit_enum_box_new`, `MapReadMode`, `emit_tagged_box_new`, `emit_map_make_some`, `create_map_value_staging_slot`, `emit_verify_map_slot_canary`, `emit_map_read`, `emit_map_insert_owned` | 공용 CFG |
| **거대 CFG 본문 하강기** | `L3927-L8891` | 4,965줄 | `compile_native_cfg_body` | JIT + AOT + `jit_task::compile_adapters` |
| 검사 산술·트랩·인바리언트·`mut` 스필 | `L8892-L9714`, `L9870-L9895` | ~848줄 | `emit_invariant_condition`, `spill_mut_args`, `reload_mut_args`, `emit_native_numeric_cast`, `emit_checked_integer_binop`, `emit_cfg_binop`, `emit_cfg_bitop`, `emit_checked_shift`, `emit_checked_clamp`, `emit_pool_status_check`, `emit_pool_handle_check`, `emit_native_check`, `emit_trap_return` | 공용 CFG + `jit_par` + `jit_contracts` + `jit_cow` |

전체 중 순수 JIT 전용 코드는 약 12.3%에 불과하며, 나머지 87.7%는 JIT·AOT 공용 코드 생성기다.

### 2.2 현행 모듈 간 의존 그래프의 문제점

```mermaid
flowchart TD
    lib["lib.rs (공개 API)"] --> jit["jit.rs"]
    lib --> aot["aot.rs"]
    lib --> linker["linker.rs"]
    lib --> inc["incremental.rs"]
    inc --> aot
    linker --> aot
    linker -->|"역의존: NativeExport, prepare_program, jit_project, jit_ffi"| jit
    aot -->|"역의존: ProgramMeta, RtFuncs, StringSource, compile_*_fn, jit_*"| jit
    jit -->|"14개 공용 하위 모듈 소유"| jitsubs["jit_*.rs (14개 파일)"]
    jitsubs -->|"use super:: (암묵적 상향 결합)"| jit
    jit_task["jit_task.rs"] -->|"재귀 호출: compile_native_cfg_body"| jit
```

주요 구조적 결함:

1. **AOT·Linker의 `crate::jit` 역의존**: [`aot.rs`](../../crates/avocet-codegen-cranelift/src/aot.rs)와 [`linker.rs`](../../crates/avocet-codegen-cranelift/src/linker.rs)가 `crate::jit`에서 공용 심볼과 하위 모듈을 직접 가져온다.
2. **공용 하위 모듈의 `jit_*` 네이밍·배치 왜곡**: 14개 `jit_*.rs` 파일은 모두 AOT에서도 쓰이는 공용 모듈인데 `mod jit` 아래 종속되어 있으며, `use super::...`로 `jit.rs` 내부 심볼에 암묵 결합되어 있다.
3. **`jit_task::compile_adapters`의 암묵적 역호출**: `jit_task.rs`(`L214`)가 캡처 정리용 합성 `MirCfgBody`를 컴파일하기 위해 `super::compile_native_cfg_body`를 호출한다.
4. **런타임 ABI 선언·등록 간 자동 교차 검증 부재**: `register_runtime_symbols`(`L2419-L2651`)와 `declare_runtime_funcs`(`L2671-L2973`)가 수동으로 유지되어 심볼 누락을 컴파일·단위 테스트 단계에서 자동 검출하지 못한다.

### 2.3 `compile_native_cfg_body` 내부 구간 및 클로저 상태 공유 분석

`compile_native_cfg_body` (`L3927-L8891`)는 11개 구간으로 나뉜다.

| 구간 | 줄 범위 | 참고 규모 | 역할 |
| --- | --- | ---: | --- |
| 1. 어댑터 사전 컴파일 | `L3944-L4032` | 89줄 | 클로저(`closure_adapters`)·태스크 스폰(`spawn_adapters`) 어댑터를 `BTreeMap` 순서로 사전 컴파일 |
| 2. 트랩·검사 사전 등록 | `L4033-L4320` | 288줄 | `assert`, `requires`/`ensures`, `invariant`, 산술·나눗셈·시프트·클램프·좁은 정수 트랩을 `*const MirInst` 키로 `TrapTable`에 사전 등록 |
| 3. 시그니처·`par` 람다·`fused_dot` 분석 | `L4321-L4456` | 136줄 | 함수 시그니처 설정, `rt_funcs.import_into`, `par_lambdas_by_span` 수집, `zip_map`+`reduce` dot 융합 대상 분석 |
| 4. Drop 계획·참조 선언 | `L4457-L4727` | 271줄 | `candidate_drops`(`BTreeMap`) 수집 및 `ReleasePlan` 함수 컴파일, `core_refs`/`callee_refs`/`c_refs`/`closure_refs`/`spawn_refs`/`cow` 선언 |
| 5. `FunctionBuilder` 초기화·매개변수·비동기 프레임 | `L4728-L4913` | 186줄 | 블록/변수(`local_vars`, `temp_vars`, `ret_var`), `ffi.addr_of` 스택 슬롯, `mut` 매개변수 적재, `polling` 시 `Switch` 재개 디스패치 구성 |
| 6. Place/Operand·Drop 클로저 6개 | `L4914-L5330` | 417줄 | `index_list`, `emit_value_drop`, `eval_index`, `eval_field`, `eval_place`, `eval_op` |
| 7. 복합 대입·`mut` 주소·CoW 클로저 3개 | `L5331-L5490` | 160줄 | `emit_compound`, `mut_arg_addresses`, `emit_make_unique` |
| 8. 호출 하강 클로저 `emit_call` | `L5491-L6580` | 1,090줄 | C FFI, Python FFI, 클로저, Map 반복/조회, Task, `$print`, JSON, `SysOp`, `.method`(Arena/List/Map/Core), 일반/스코프 호출 |
| 9. 블록 루프 — 비대입 `MirInst` | `L6581-L7238` | 658줄 | AOT `DropReuse`+`SwitchReuse` 융합, `ContractCheck`, `Dup`, `Drop`, `MakeUnique`, `ListMove`, `CompoundAssign`, `PromoteAtomic`, `Eval` |
| 10. 블록 루프 — `MirInst::Assign` | `L7239-L8789` | 1,551줄 | 33개 `MirRvalue` 분기 + `place` 저장 및 치환 값 해제 |
| 11. 종결자·후처리·함수 정의 | `L8790-L8891` | 102줄 | `MirTerminator`, `seal_all_blocks`, `finalize`, `remove_unused_slot_loads`, `module.define_function` |

#### 14개 인라인 클로저의 상태 캡처 분석

| 클로저 / 구간 | 읽는 불변 상태 | 인자 또는 가변 접근 (`&mut`) | 호출하는 하위 클로저 |
| --- | --- | --- | --- |
| `read_local` (`L4794`) | `addr_of_slots`, `addr_of_narrow`, `local_vars`(인자) | `builder` | 없음 |
| `write_local` (`L4821`) | `addr_of_slots`, `local_vars`(인자) | `builder` | 없음 |
| `reload_frame` (`L4847`) | `frame_vars` | `builder` | 없음 |
| `write_back` (`L4907`) | `mut_params`, `local_vars` | `builder` | `read_local` |
| `index_list` (`L4915`) | `meta`, `ptr_ty`, `ret_clif_ty`, `bounds_id`, `rt`, `core_refs`, `local_vars`, `temp_vars` | `builder`, `strings` | `read_local` |
| `emit_value_drop` (`L5022`) | `meta`, `rt`, `planned_drops`, `core_refs` | `builder` | 없음 |
| `eval_index` (`L5060`) | `meta`, `local_vars`, `temp_vars` | `builder`, `strings` | `read_local`, `index_list`, `emit_value_drop` |
| `eval_field` (`L5135`) | `cfg`, `meta`, `rt`, `core_refs`, `local_vars`, `temp_vars` | `builder`, `strings` | `read_local`, `emit_value_drop`, `eval_index` |
| `eval_place` (`L5251`) | `cfg`, `ret_var`, `local_vars`, `temp_vars` | `builder`, `strings` | `read_local`, `eval_index`, `eval_field` |
| `eval_op` (`L5277`) | `meta`, `ptr_ty`, `rt`, `local_vars`, `temp_vars` | `builder`, `strings` | `eval_place` |
| `emit_compound` (`L5331`) | `ret_clif_ty`, `rt`, `arithmetic_checks`, `division_checks` | `builder` | 없음 |
| `mut_arg_addresses` (`L5377`) | `meta`, `ptr_ty`, `local_vars`, `temp_vars` | `builder`, `strings` | `eval_place`, `eval_op` |
| `emit_make_unique` (`L5423`) | `cfg`, `meta`, `ptr_ty`, `ret_clif_ty`, `rt`, `cow`, `local_vars`, `temp_vars` | `builder`, `strings` | `eval_place`, `write_local`, `emit_value_drop` |
| `emit_call` (`L5495`) | `meta`, `ptr_ty`, `ret_clif_ty`, `is_aot`/`is_aot_src`, `assert_owner`, `bounds_id`, `rt`, `callee_refs`, `core_refs`, `c_refs`, `closure_refs`, `spawn_refs` | `builder`, `traps`, `strings` | `emit_value_drop` |
| `MirInst::Drop` / `Lambda` / `std.par` | `par_lambdas_by_span`, `fused_dot_temps` | `par_lambda_temps`, `fused_dot_inputs`, `fused_dot_drops` | `emit_value_drop`, `eval_op`, `read_local` |
| `Pool.new` (`L7629`) & `MapInit` (`L8302`) | `meta`, `ptr_ty`, `rt`, `core_refs` | **`module`, `rt_funcs`, `map_descriptors`**, `builder`, `traps` | `eval_op` |

소스 분석에서 확인된 핵심 사실:

1. `FunctionBuilder` 스코프(`L4729-L8878`) 내에서 `module`, `rt_funcs`, `map_descriptors`에 접근하는 지점은 **`Pool.new`(`L7629-L7632`)과 `MirRvalue::MapInit`(`L8302-L8305`) 단 2곳뿐**이다.
2. 가변 상태는 `builder`, `strings`, `traps`, `FusedDotState` 4가지로 깔끔하게 분리된다.
3. `is_aot_src`(`L4045`)와 `is_aot`(`L4456`)는 동일한 식(`matches!(string_src, StringSource::Aot(_))`)을 중복 계산한다.

### 2.4 `emit_call` 현행 호출 디스패치 순서 및 반환 계약 확인

`emit_call`(`L5495-L6580`)의 모든 분기를 소스 기준으로 전수 조사한 결과:

1. **현행 반환 계약 (`-> Result<Value, String>`)**:
   - **매칭된 모든 호출은 반환값이 없는 `Unit`/void 호출을 포함해 예외 없이 유효한 Cranelift `Value`를 반환한다.**
   - 반환값이 없는 호출은 명시적으로 더미 `i64(0)`을 생성해 반환한다:
     - `ffi.callback`/`.release`(Callback/PinGuard): `iconst(types::I64, 0)` (`L5565`, `L5577`)
     - `$map_for_end`: `iconst(types::I64, 0)` (`L5776`)
     - `task.__cancel`: `iconst(types::I64, 0)` (`L5912`)
     - `$print` / `$println`: `iconst(types::I64, 0)` (`L6004`)
     - `ArenaOp::Clear`: `zero` (`iconst(types::I64, 0)`) (`L6253`)
     - `ListInsert`, `ListClear`, `ListPush`(stride > 8): `iconst(types::I64, 0)` (`L6310`, `L6400`, `L6484`)
     - CLIF 반환값이 0개인 `NativeMethod::Core`: `None => builder.ins().iconst(types::I64, 0)` (`L6504`)
     - 직접 사용자 함수/메서드 호출: Avocet의 모든 사용자 함수는 `clif_val_ty(&Ty::Unit) == types::I64`이므로 최소 1개 `Value`를 반환(`builder.inst_results(call)[0]`, `L6550`).
   - 따라서 도메인 핸들러 시그니처를 `Result<Option<Value>, String>`으로 두면:
     - `Ok(None)`: **이 도메인에 해당하지 않는 미매칭 호출** (다음 도메인 핸들러로 진행)
     - `Ok(Some(v))`: **매칭 및 하강 완료** (`Unit`/void 정상 호출도 `Ok(Some(iconst(I64, 0)))`를 반환하므로 미매칭과 혼동될 여지가 전혀 없다)
     - `Err(e)`: **매칭되었으나 하강 실패** (즉시 오류 전파, 다음 도메인으로 폴백 금지)
   - 가독성과 컴파일 타임 의도 강화를 위해 `enum CallDispatch { Handled(Value), Unhandled }`를 사용해 `Result<CallDispatch, String>`으로 표현할 수도 있으며, 이는 `Result<Option<Value>, String>`과 의미적으로 동치이되 `None` 오용을 방지한다. 본 계획에서는 `Result<Option<Value>, String>` 대신 **`Result<CallDispatch, String>`**(`Handled(Value)` / `Unhandled`)을 기본 계약으로 채택한다.

2. **보존해야 할 10단계 호출 디스패치 우선순위 (`L5504-L6578`)**:

| 순서 | 줄 범위 | 매칭 조건 | 선행 필수 이유 (순서 변경 금지 사유) |
| ---: | --- | --- | --- |
| 1 | `L5504-L5597` | `c_refs.get(callee)` 또는 C FFI 내장 (`ffi.callback`, `ffi.c_str_view`, `ffi.is_null`, `ffi.pin`, `ffi.poll_callbacks`, 수신자 `FFI_VIEW`의 `.to_owned`/`.len`, 수신자 `FFI_CALLBACK`/`FFI_PIN_GUARD`의 `.release`) + `may_trap && !is_aot` 시 `has_trap` 체크 | `.to_owned`, `.len`, `.release`가 9단계의 일반 `.method` 디스패치보다 반드시 먼저 매칭되어야 한다. |
| 2 | `L5598-L5706` | Python FFI: (2a) `jit_py::module_call_with_ret_kind`, (2b) `jit_py::method(ty, callee)`, (2c) `py.available`/`free_threaded`/`version`, (2d) `py.as_buffer`/`as_writable_buffer`, (2e) `py.*dlpack*` | (2b)의 `.len`/변환 등 Python 메서드가 9단계의 일반 `.method` 디스패치보다 먼저 매칭되어야 한다. |
| 3 | `L5707-L5766` | (3a) `closure_refs.get(callee)` (`value.__closure$*`), (3b) `value.__invoke` (`!is_aot` 시 `has_trap` 체크) | 일반 `callee_refs` 조회(10단계) 이전에 클로저 생성·간접 호출로 처리되어야 한다. |
| 4 | `L5767-L5815` | (4a) `$map_for_next` / `$map_for_advance` / `$map_for_end`, (4b) `value.__map_get` | Map 내부 순회·조회 내장 호출. |
| 5 | `L5816-L5981` | (5a) `jit_task::closure_call` 중 `("spawn" \| "timeout", _)`, (5b) `task.__cancel`, (5c) `task.__await`, (5d) `task.is_cancelled` | `spawn`/`timeout`이 10단계의 `task.__scope` 분기(`jit_task::closure_call`)보다 반드시 먼저 처리되어야 한다. |
| 6 | `L5982-L6005` | `$print` / `$println` | 내장 출력. |
| 7 | `L6006-L6022` | `jit_json::runtime_symbol(callee)` | 타입 인코딩된 JSON 직렬화/역직렬화 호출. |
| 8 | `L6031-L6034` | `jit_ownership::native_sys_call(callee)` | 시스템 자유 함수 (`SysOp`). |
| 9 | `L6035-L6515` | `callee.strip_prefix('.')` → `native_method(recv_ty, method)`의 `NativeMethod` 변형: (9a) `Sys`, (9b) `DurationDiv`, (9c) `Arena`, (9d) `MapKeys`, (9e) `ListInsert`, (9f) `ListPop`/`ListRemove`, (9g) `ListClear`, (9h) `MapGet`/`MapRemove`, (9i) `StrLen`/`StrContains`/`StrStartsWith`/`ListLen`/`ListPush`/`Core`/`CoreShared` | 점(`.`) 접두사 내장 메서드 전체 처리(1~2단계에서 처리되지 않은 수신자 대상). |
| 10 | `L6516-L6578` | 최종 폴백: `task.__scope$*` 포함 직접 `callee_refs` 호출 (`scope_enter`/`close`, `i128` `none` 확장, JIT `set_call_site`/`$requires$` 복원/`has_trap` 조기 복귀) | 앞선 1~9단계에서 처리되지 않은 모든 사용자 함수·메서드·스코프 호출. |

---

## 3. 목표 아키텍처 및 모듈 구조

### 3.1 계층화된 모듈 구조와 `cfg` ↔ `support::task` 경계된 재귀 관계

전체 크레이트는 **백엔드 소비자(`jit/`, `aot.rs`, `linker.rs`) → 공용 CFG 하강기(`cfg/`) → 공용 기초·런타임 ABI(`runtime_abi.rs`, `prepare.rs`, `meta.rs`, `strings.rs`, `value_ops.rs`, `checked_ops.rs`, `map_ops.rs`)**의 단방향 계층으로 정리된다.

단, **`cfg/`와 `support::task` 사이에는 의도된 1단계 상호 호출 경계가 존재**하므로 전체 그래프를 순수 DAG(비순환)로 표현하지 않고 해당 재귀 관계를 아래 그래프에 명시한다.

```mermaid
flowchart TD
    lib["lib.rs (공개 파사드)"] --> jit["jit/ (JIT 실행기 · FarJitModule · 심볼 등록)"]
    lib --> aot["aot.rs (AOT 오브젝트 컴파일러)"]
    lib --> linker["linker.rs (네이티브 링커)"]
    lib --> inc["incremental.rs (Salsa 증분 빌드)"]
    lib --> cache["object_cache.rs (영속 함수 캐시)"]

    inc --> aot
    linker --> aot
    linker --> prepare["prepare.rs (MIR 전처리 · 상수)"]
    linker --> meta["meta.rs (ProgramMeta · NativeExport)"]
    linker --> support["support/ (project · ffi · ownership 등 13개 모듈)"]

    jit --> cfg["cfg/ (공용 CFG 하강기)"]
    jit --> runtime_abi["runtime_abi.rs (RtFuncs · LocalRtRefs)"]
    jit --> runtime["runtime.rs (TrapTable · JIT 트랩 훅)"]
    jit --> prepare
    jit --> meta
    jit --> strings["strings.rs (StringSource · AotStrings)"]

    aot --> cfg
    aot --> runtime_abi
    aot --> runtime
    aot --> prepare
    aot --> meta
    aot --> strings
    aot --> cache

    cfg --> runtime_abi
    cfg --> runtime
    cfg --> meta
    cfg --> strings
    cfg --> ops["value_ops.rs · checked_ops.rs · map_ops.rs"]
    cfg --> support

    cfg -->|"1. 어댑터 사전 컴파일: compile_adapters (spawn/timeout)"| task["support::task"]
    task -->|"2. 캡처 정리 합성 CFG 하강: compile_native_cfg_body (깊이 1 종료)"| cfg
```

#### `cfg` ↔ `support::task` 재귀 종료 조건

- **호출 방향 1 (`cfg::prepare` → `support::task::compile_adapters`)**: 원본 함수 CFG에 `task.__spawn$*` 또는 `task.__timeout$*` 호출이 있을 때만 발생한다.
- **호출 방향 2 (`support::task::compile_adapters` → `cfg::compile_native_cfg_body`)**: 워커 스레드 종료 후 캡처 값을 해제하기 위한 합성 `MirCfgBody` (`"task capture cleanup"`, [`jit_task.rs:L186-L229`](../../crates/avocet-codegen-cranelift/src/support/task.rs))를 컴파일할 때 발생한다.
- **구조적 종료 조건**: 합성된 `"task capture cleanup"` CFG는 단일 기본 블록에 `MirInst::Drop` 명령들과 `MirTerminator::Return { value: None }`만 포함하며, 어떠한 `MirRvalue::Call` (`spawn`, `timeout`, `value.__closure$*`)도 포함하지 않는다. 따라서 재귀 호출된 `compile_native_cfg_body`의 `compile_body_adapters`는 빈 `BTreeMap`을 반환하고 `task::compile_adapters`를 다시 호출하지 않으므로, **재귀 깊이는 구조적으로 항상 최대 1에서 종료**한다.
- **구현 시 방어 불변식**: `support::task::compile_adapters`에서 합성 `cleanup` 본문 생성 직후 `debug_assert!`로 `MirRvalue::Call` 부재를 유지하거나 주석 계약으로 고정한다.

### 3.2 목표 파일 레이아웃

```text
crates/avocet-codegen-cranelift/src/
├── lib.rs                 # 공개 API 및 재내보내기 (외부 시그니처 불변)
├── runtime.rs             # (기존 유지) TrapTable, JIT 스레드 로컬 트랩 훅
├── runtime_abi.rs         # RtFuncs, LocalRtRefs, declare_import, declare_runtime_funcs
├── prepare.rs             # prepare_program, eval_consts, const_literals, is_native_builtin_import
├── meta.rs                # ProgramMeta, NativeExport, index_by_name, target_type_name
├── strings.rs             # StringPool, static_string_data, StringSource, LocalStringSource, AotStrings
├── value_ops.rs           # clif_val_ty, layout load/store, float/word 변환, list stride, map_eq, signed_magic_i64
├── checked_ops.rs         # checked 산술/시프트/클램프/캐스트, pool 상태 검사, invariant 조건, trap 반환
├── map_ops.rs             # MapReadMode, Map staging slot & canary, emit_map_read/insert, tagged/enum box
├── cfg/
│   ├── mod.rs             # compile_user_fn, compile_native_cfg_fn, compile_native_cfg_body (오케스트레이터), AsyncFrameLayout
│   ├── fbip.rs            # use_fbip_cfg_path, is_leaf_fbip_candidate, compile_fbip_unique_leaf_fn, contracted_fbip_general, emit_drop_reuse
│   ├── state.rs           # 핵심 상태 구조체 6개 + 보조 타입 2개 (InstKey<'a>, AsyncResumeState<'a>)
│   ├── prepare.rs         # 어댑터 사전 컴파일, TrapPlan 생성, fused_dot 분석, ReleasePlan drop 수집, BodyRefs 선언
│   ├── places.rs          # local/temp 읽기·쓰기, index_list, eval_index/field/place/op, emit_value_drop, CoW, mut spill/reload
│   ├── calls.rs           # emit_call + CallDispatch + 10단계 고정 우선순위 도메인별 핸들러
│   ├── rvalues.rs         # MirInst::Assign의 33개 MirRvalue 분기 도메인별 하강
│   └── insts.rs           # 비대입 MirInst, AOT DropReuse+SwitchReuse 융합, store_assign_place, MirTerminator
├── jit/
│   ├── mod.rs             # compile_and_run_tests, compile_and_run_project_tests, compile_test_fn, ProgramArgs, audit
│   ├── far_module.rs      # FarJitModule, has_near_relocs, far_jit_tests
│   └── symbols.rs         # register_runtime_symbols (JITBuilder 심볼 바인딩 + runtime_abi 정합성 단위 테스트)
├── aot.rs                 # (기존) AOT 단일/모듈/증분 오브젝트 컴파일러 (crate::jit 의존 0)
├── linker.rs              # (기존) 네이티브 링커 (crate::jit 의존 0)
├── incremental.rs         # (기존) Salsa 증분 빌드
├── object_cache.rs        # (기존) 영속 Cranelift 함수 캐시
└── support/               # (4a단계 소속 전환 → 4b단계 물리적 이동) 기존 jit_*.rs 14개 공용 모듈
    ├── mod.rs             # c_abi, contracts, core, cow, ffi, json, ownership, par, project, py, sys, task, unused_loads, values
    ├── c_abi.rs           # ← jit_c_abi.rs
    ├── contracts.rs       # ← jit_contracts.rs
    ├── core.rs            # ← jit_core.rs
    ├── cow.rs             # ← jit_cow.rs
    ├── ffi.rs             # ← jit_ffi.rs
    ├── json.rs            # ← jit_json.rs
    ├── ownership.rs       # ← jit_ownership.rs
    ├── par.rs             # ← jit_par.rs
    ├── project.rs         # ← jit_project.rs
    ├── py.rs              # ← jit_py.rs
    ├── sys.rs             # ← jit_sys.rs
    ├── task.rs            # ← jit_task.rs
    ├── unused_loads.rs    # ← jit_unused_loads.rs
    └── values.rs          # ← jit_values.rs
```

---

## 4. `compile_native_cfg_body` 분해 및 경량 상태 설계

### 4.1 핵심 상태 구조체(6개) 및 보조 타입(2개)

거대한 만능 `Context` 구조체 대신 생명주기·가변성·책임에 따라 **핵심 상태 구조체 6개**와 **보조 타입 2개**로 분리한다.

| 분류 | 타입 | 성격 | 생성 시점 | 포함 필드 | 사용하는 대상 |
| --- | --- | --- | --- | --- | --- |
| 핵심 1 | `BodyConfig<'a>` | 불변 (`Copy`) | 진입 직후 | `cfg`, `meta`, `ptr_ty`, `ret_val_ty`, `ret_clif_ty`, `is_aot`, `polling`, `assert_owner`, `bounds_id` | 모든 하강 헬퍼 (`&BodyConfig`) |
| 핵심 2 | `TrapPlan<'a>` | 불변 | 사전 패스 (`cfg/prepare.rs`) | `assert_traps`, `narrow_checks`, `division_checks`, `arithmetic_checks`, `shift_checks`, `clamp_checks`, `invariant_checks` (모두 `InstKey<'a>` 키) | `insts.rs`, `rvalues.rs`, `places.rs` (`emit_compound`) |
| 핵심 3 | `BodyRefs` | 불변 | 사전 패스 (`cfg/prepare.rs`) | `rt: LocalRtRefs`, `cow: CowRefs`, `planned_drops`, `callee_refs`, `core_refs`, `c_refs`, `closure_refs`, `spawn_refs` | `places.rs`, `calls.rs`, `rvalues.rs`, `insts.rs` |
| 핵심 4 | `BodyBindings<'a>` | 불변 (초기화 후) | `FunctionBuilder` 진입 직후 | `blocks`, `local_vars`, `temp_vars`, `ret_var`, `addr_of_slots`, `addr_of_narrow`, `mut_params`, `mut_heap_param_ids`, `async_state: Option<AsyncResumeState<'a>>` | `places.rs`, `rvalues.rs`, `insts.rs` |
| 핵심 5 | `FusedDotState<'a>` | 국소 가변 (`&mut`) | 사전 패스 + 루프 중 갱신 | `par_lambdas_by_span`, `par_lambda_temps`, `fused_dot_temps`, `fused_dot_inputs`, `fused_dot_drops` | **오직** `MirInst::Drop`, `MirRvalue::Lambda`, `std.par.*` 3곳만 전달 |
| 핵심 6 | `DescriptorTarget<'a, M>` | 국소 가변 (`&mut`) | 호출 지점 전달 | `module: &'a mut M`, `rt_funcs: &'a RtFuncs`, `map_descriptors: &'a mut MapDescriptorCache` | **오직** `Pool.new`와 `MirRvalue::MapInit` 2곳만 전달 |
| 보조 1 | `InstKey<'a>` | 불변 (`Copy`, `Eq`, `Hash`) | `MirInst` 참조에서 생성 | `(*const MirInst, PhantomData<&'a MirInst>)` | `TrapPlan<'a>`, `AsyncResumeState<'a>` 맵 키 |
| 보조 2 | `AsyncResumeState<'a>` | 불변 | `BodyBindings::init` (`polling == true`) | `frame: Value`, `frame_layout: AsyncFrameLayout`, `frame_vars: Vec<(Variable, Type, i32)>`, `resume_sites: HashMap<InstKey<'a>, (i64, Block)>` | `BodyBindings<'a>` 내부 `Option` 필드 |

그 외 가변 자원은 구조체에 합치지 않고 필요한 함수에만 명시적 `&mut` 인자로 전달한다:
- `builder: &mut FunctionBuilder<'_>`
- `strings: &mut LocalStringSource<'_>` (문자열 리터럴 방출이 필요한 함수만)
- `traps: &mut TrapTable` (지연 트랩 등록이 필요한 함수만: `emit_call`, `emit_invariant_condition`, `emit_pool_ctor_rvalue`, `emit_par_rvalue`)

### 4.2 `TrapPlan<'a>` 및 `AsyncResumeState<'a>` 원시 포인터 키 수명·유효성 보장

현재 `jit.rs`는 `assert_traps`, `narrow_checks`, `division_checks`, `arithmetic_checks`, `shift_checks`, `clamp_checks`, `invariant_checks`, `resume_sites`에서 원시 포인터 `*const MirInst`를 맵 키로 사용한다. 함수 밖 구조체로 이 맵들을 꺼낼 때 수명 구속이 없으면 댕글링 포인터나 임시 복제본 조회 오류가 컴파일 타임에 잡히지 않는다.

이를 방지하기 위해 다음과 같은 `unsafe`-free 수명 구속 키 타입 `InstKey<'a>`를 도입한다:

```rust
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
pub(super) struct InstKey<'a>(*const MirInst, std::marker::PhantomData<&'a MirInst>);

impl<'a> InstKey<'a> {
    #[inline]
    pub(super) fn from_ref(inst: &'a MirInst) -> Self {
        Self(std::ptr::from_ref(inst), std::marker::PhantomData)
    }
}
```

유효성 보장 규칙:
1. **수명 결속**: `TrapPlan<'a>`와 `AsyncResumeState<'a>`의 `'a`는 `BodyConfig<'a>`의 `cfg: &'a MirCfgBody`와 동일한 수명으로 고정한다. 따라서 두 구조체는 `cfg`보다 오래 살 수 없고, 존재하는 동안 `cfg`를 이동하거나 가변 대여할 수 없다.
2. **복제본 조회 차단**: 모든 조회 함수(`TrapPlan::narrow(&self, inst: &'a MirInst)` 등)는 `&'a MirInst`를 받아 `InstKey::from_ref(inst)`로 변환한다. 루프 중 임시로 복제된 `MirInst`의 지역 참조(`&'local MirInst`)는 `'a`를 만족하지 못해 컴파일 오류로 차단된다.
3. **비역참조 원칙**: `InstKey<'a>`의 내부 포인터는 주소 동일성 비교·해싱에만 사용하며 절대 역참조하지 않는다(`unsafe` 코드 0줄).
4. **모듈 가시성 격리**: `InstKey<'a>`는 `cfg` 모듈 내부(`pub(super)`)에만 노출하며, `compile_native_cfg_body` 외부로 유출하지 않는다.

### 4.3 `emit_call` 도메인별 분해 계약

- 7a단계에서 `emit_call` 클로저를 내부 제어 흐름 변경 없이 `cfg/calls.rs::emit_call` 자유 함수로 먼저 추출해 클로저 캡처 제거의 무결성을 독립 검증한다.
- 7b단계에서 [2.4절](#24-emit_call-현행-호출-디스패치-순서-및-반환-계약-확인)의 **1~10단계 순서 그대로** 각 도메인 핸들러를 순차 호출한다:
  - 핸들러 반환 타입: `Result<CallDispatch, String>` (`enum CallDispatch { Handled(Value), Unhandled }`).
  - `Ok(CallDispatch::Handled(v))` 반환 시 즉시 종료(반환값 없는 `Unit`/void 호출도 기존 계약대로 `Handled(iconst(I64, 0))` 반환).
  - `Ok(CallDispatch::Unhandled)` 반환 시에만 다음 순서 핸들러로 진행.
  - `Err(e)` 반환 시 즉시 에러 전파(다음 핸들러로 폴백하지 않음).

---

## 5. 보존해야 할 불변 조건 및 검증 체계

### 5.1 핵심 불변 조건

1. **MIR 소유권 및 Perceus 의미론** ([DESIGN-CG-003](../design/codegen/cranelift.md), [ADR-0025](../adr/0025-unified-value-storage-and-release.md)):
   - `MirInst::Dup`/`Drop`/`MakeUnique`/`PromoteAtomic` 실행 순서와 치환 값(`mut_heap_param_ids`, 힙 필드 대입, `list_replace`, `DropReuse`) 해제 순서를 그대로 유지한다.
   - `ReleasePlan` 인라인 빠른 경로(`str`, 런타임 핸들, 스칼라/문자열 리스트)와 모듈 캐시 해제 함수 호출 경계를 유지한다.
2. **영속 함수 캐시 CLIF 결정성** ([DESIGN-CG-007](../design/codegen/object-cache.md), [ADR-0023](../adr/0023-persistent-object-cache.md)):
   - `spawn_adapters`, `closure_adapters`, `candidate_drops`의 `BTreeMap` 정렬 선언 순서를 유지한다.
   - `AotStrings`의 최초 사용 시점 지연 글로벌 선언 순서를 유지한다.
   - `Pool.new`와 `MapInit`의 `declare_data_in_func` 호출 시점을 사전 패스로 앞당기지 않고 기존 지점에 유지한다.
   - `remove_unused_slot_loads(&mut ctx.func)`는 반드시 `builder.finalize()` 직후, `module.define_function(func_id, ctx)` 직전에 실행한다.
   - AOT 다중 모듈 빌드에서 함수별 `TrapTable::default()` 0-기반 번호 부여를 유지한다.
3. **트랩·진단·ABI·재배치 계약** ([ADR-0014](../adr/0014-list-index-write-bounds.md)):
   - JIT `avocet_rt_set_call_site` / `avocet_rt_has_trap` 조기 복귀 경로(`$requires$` 호출 지점 복원 포함)와 AOT `AotTrapKind` 오퍼랜드 인코딩을 동일하게 유지한다.
   - `FarJitModule`의 비근접 재배치(`colocated = false`, `has_near_relocs` 단언)를 유지한다.
   - AOT `DropReuse`+`SwitchReuse` 단일 헤더 분기 융합과 `$unique` FBIP 리프 특수화 경로를 유지한다.
   - `AVOCET_MAP_SLOT_CANARY`, `AVOCET_STRICT_ALLOC_AUDIT`, `ProgramArgs` 테스트 격리 동작을 유지한다.

### 5.2 CLIF · 트랩 테이블 · 선언 순서 · 캐시 키 직접 비교 검증 절차

각 구조 변경이 코드 생성 결과에 미치는 영향을 간접 추론하지 않고 **4종 산출물을 변경 전 기준선과 직접 비교**한다.

#### 비교 대상 4종 산출물

| 산출물 | 추출 지점 및 내용 | 기대 기준 |
| --- | --- | --- |
| 1. 최종 CLIF | `remove_unused_slot_loads` 직후(`define_function` 직전) 함수별 `ctx.func.display().to_string()` | 기준선과 **텍스트 100% 일치** |
| 2. 트랩 테이블 | AOT 함수별 / JIT 모듈별 `TrapTable`의 `TrapEntry` 목록(개수·순서·종류·스팬·AOT 오퍼랜드) | 기준선과 **항목·순서 100% 일치** |
| 3. 함수·데이터 선언 순서 | `module.declarations().get_functions()` 및 `get_data_objects()`의 `(Id, name, Linkage)` 순서 | 기준선과 **인덱스·이름·링크 100% 일치** |
| 4. 캐시 키 및 오브젝트 바이트 | `object_cache::read_pack`의 키 목록(SHA-256 hex) + `compile_object`/`compile_module_object`의 `.o`/`.obj` 바이트 SHA-256 | 기준선과 **키 집합·오브젝트 바이트 100% 일치** |

#### 실행 절차

1. **사전 기준선 덤프 생성**: 리팩터링 전 기준 커밋에서 대표 회귀 픽스처 집합(제어흐름, 계약, FBIP, Map/Pool, 클로저, 비동기 태스크, `std.par`, C FFI, 다중 모듈 워크스페이스 `tests/workspaces/map_mixed`·`tests/workspaces/remediation_r2_modules`)을 대상으로 `#[cfg(test)]` 비교 하네스(임시 검증 테스트, 머지 대상 프로덕션 코드에 상시 훅을 남기지 않음)를 실행하여 4종 스냅샷과 `.clif-pack` 파일을 `target/refactor-baseline/`에 저장한다.
2. **단계별 직접 diff**: 1~4b단계 완료(중간 게이트) 및 5a~8c단계 각 하위 단계 완료 시 동일 하네스로 후보 스냅샷을 생성해 기준선과 직접 diff한다.
3. **교차 캐시 재사용 실증**: 기준선 커밋이 생성한 `.clif-pack` 파일을 변경 후 워크스페이스 빌드에 그대로 투입했을 때 **`reused == defined` (100% 재사용)**가 나오는지 확인한다. 이 검증은 Cranelift `compute_cache_key` 입력(CLIF stencil, 시그니처, 블록 배치, 상수, 플래그)이 완전히 동일함을 직접 증명한다.
4. **불일치 처리 원칙**: 1~4b단계에서는 diff 0이 필수다. 5a~8c단계에서도 diff 0을 기본 기준으로 삼고, 만약 단 1바이트라도 차이가 발생하면 원인을 식별해 의도치 않은 선언/명령 순서 변경을 즉시 교정한다.

### 5.3 캐시 비활성화(클린) 테스트와 캐시 재사용(웜) 테스트 구분

오래된 캐시 히트가 코드 생성 결함을 은폐하지 않도록 모든 주요 게이트에서 두 모드를 명확히 분리해 실행한다.

| 모드 | 설정 / 전제 조건 | 실행 대상 | 검증 목적 |
| --- | --- | --- | --- |
| **A. 클린 / 캐시 비활성화** | `ObjectOptions::function_cache = None` 경로 및 워크스페이스 캐시(`target/`, `.avocet/`) 완전 삭제 후 빌드 | `cargo test -p avocet-codegen-cranelift --test aot_build_tests --test incremental_api_status_tests --test incremental_value_eq_tests`, `cargo test -p avocet-cli --test cli_aot_e2e --test llvm_workspace_records_e2e` | 캐시 도움 없이 모든 함수를 새로 컴파일하여 CLIF·기계어·링크 정합성 확인 |
| **B. 캐시 초기화 → 웜 재사용** | 빈 캐시에서 1차 빌드 후 2차 재빌드, 상태/주석/본문 편집 시 선택적 재컴파일, 기준선 `.clif-pack` 교차 투입 | `cargo test -p avocet-codegen-cranelift --lib object_cache`, `cargo test -p avocet-cli --test packages_object_cache_e2e --test packages_docs_registry_and_build_cache_e2e --test packages_library_build_e2e` | 캐시 키 결정성, 클린 vs 캐시 `.o` 바이트 동등성, 팩 손상 복구, 기준선 캐시 100% 재사용 확인 |

### 5.4 ASAN/LSan 및 Strict Allocation Audit 검증

각 계측 수단의 **실제 계측 범위와 한계**를 명확히 구분하여 검증한다.

| 검증 계층 | 실제 계측 범위 및 한계 | 실행 환경 | 실행 명령 |
| --- | --- | --- | --- |
| **1. 호스트 + JIT ASAN/LSan** | `avocet-rt`, `avocet-mir`, `avocet-ffi`, `avocet-hal`, `avocet-codegen-cranelift` 호스트 코드 및 JIT 테스트(`--lib`, `ffi_c_tests`, `ffi_py_tests`, `incremental_10k_bench`, `ui_jit_tests`)의 힙/스택 오류 및 누수(`detect_leaks=1`, `strict_string_checks=1`, `detect_stack_use_after_return=1`). *한계*: Cranelift 생성 기계어 내부 로드/스토어 자체에는 `__asan_report_*`가 삽입되지 않음. | Linux x86_64 Nightly (WSL 또는 CI `sanitizer-audit`) | `python3 tools/run-local-tests.py asan` |
| **2. Cranelift AOT 카나리 + ASAN `avocet-rt` + LSan + Mixed ASAN + `Pool<Msg>` RSS** | Cranelift AOT(`AVOCET_MAP_SLOT_CANARY=1` 8바이트 앞뒤 카나리 + `0xA5` 포이즈닝) + ASAN 계측 `libavocet_rt.a` + LSan(`use_stacks=0:use_registers=0`) + Mixed(LLVM `sanitize_address` + Cranelift 카나리) + `Pool<Msg>` 1k vs 1M Peak RSS 증가 `<= 1,024 KiB`. | Linux x86_64 Nightly (WSL 또는 CI) | `python3 tools/verify-map-asan.py` |
| **3. Strict Allocation Audit + Map Slot Canary** | JIT 및 `tests/ui/pass` 전체 픽스처 실행 종료 시 `avocet-rt` 할당기 수준에서 `double_free_attempts == 0`, `layout_mismatches == 0`, `reclaimed_on_teardown == 0` 강제 + Map/Pool 스테이징 슬롯 오버런 감시. | Windows / Linux 공통 (PowerShell 예시) | 아래 PowerShell 명령 참조 |
| **4. R2 메모리 프로브 (Peak RSS `<= 10 MiB`)** | 20개 `remediation_r2_*` 픽스처 및 `remediation_r2_modules` 워크스페이스 실행 시 최대 상주 메모리 `<= 10,240 KiB` + `--emit-obj`와 ASAN `libavocet_rt.a` 링크 검증. | CI `sanitizer-audit` ([`ci.yml`](../../.github/workflows/ci.yml)) | CI 필수 통과 |

Windows 로컬 PowerShell에서 Strict Allocation Audit + Map Slot Canary 실행 명령:

```powershell
$env:AVOCET_STRICT_ALLOC_AUDIT = "1"
$env:AVOCET_MAP_SLOT_CANARY = "1"
try {
    cargo test -p avocet-codegen-cranelift --test ui_jit_tests
    cargo test -p avocet-cli --test language_ui_fixtures_and_native_values_e2e --test collections_map_matrix_e2e --test memory_pool_id_layout_e2e --test memory_storage_matrix_e2e
} finally {
    Remove-Item Env:AVOCET_STRICT_ALLOC_AUDIT, Env:AVOCET_MAP_SLOT_CANARY -ErrorAction SilentlyContinue
}
```

> Windows 개발 환경 제약: 1·2·4번의 Linux Nightly ASAN/LSan 검사는 Windows 네이티브에서 실행할 수 없으므로 WSL(Linux x86_64) 또는 GitHub CI `sanitizer-audit`에서 중간 게이트(4b 완료)와 최종 게이트(9 완료) 시점에 반드시 실행하고 미검증 상태로 머지하지 않는다.

### 5.5 실행 성능·컴파일 성능·생성 코드 크기·메모리 사용량 기준선 및 회귀 검증

[성능 목표](../quality/performance-targets.md) 및 [메모리 안전성 기준](../quality/memory-safety.md)의 기존 허용 기준을 유지하며, 다음 4개 축을 사전 기준선과 비교한다.

| 측정 축 | 측정 대상 및 명령 | 기존 허용 기준 / 회귀 판정 기준 |
| --- | --- | --- |
| **1. 실행 성능** | (a) `.venv\Scripts\python.exe tools/run-local-tests.py --speed` (`executes_bank_ok_natively_under_50ms` 등)<br>(b) `.venv\Scripts\python.exe tests/benchmarks/value_storage/measure_release_pair.py <baseline-dir> <candidate-dir> <clang> <out.json>` (10개 워크로드, Cranelift Debug + Release 15회 교대 측정)<br>(c) `tests/benchmarks/value_equality/measure_equality.py` (24개 워크로드 교대 측정) | - `bank_ok.avo` JIT 실행 **< 50 ms** 유지<br>- 출력 체크섬 100% 일치<br>- CLIF 동일 시 실행 회귀 기대치 **0%**; CPU 배치 변동([`DESIGN-CG-003`](../design/codegen/cranelift.md))을 감안하더라도 중앙값 **+5% 초과 저하** 시 CLIF/기계어 원인 규명 및 수정 필수 |
| **2. 컴파일 성능** | (a) `tools/run-local-tests.py --speed` 내 `incremental_10k_bench`<br>(b) 동일 Release 바이너리로 대표 단일·다중 모듈의 `TestRunReport::compile_ms` 및 `AotObjectArtifact::compile_ms` 5회 중앙값 비교 | - 1만 줄 단일 함수 증분 빌드 **< 100 ms** 유지<br>- 콜드 컴파일 시간 기준선 대비 **+5% 이내** 유지 (불필요한 `HashMap` 복제·할당 증가 방지) |
| **3. 생성 코드 크기** | 대표 AOT 단일·다중 모듈 빌드의 `.o`/`.obj` 바이트 크기 및 `.text` 섹션 크기 비교 | - CLIF 100% 일치 시 **크기 증가 0%** (동일 바이트)<br>- 예외적 재배치 차이 발생 시에도 **+1% 이하** 및 원인 기록 필수 |
| **4. 메모리 사용량** | (a) CI `sanitizer-audit` `remediation_r2_*` Peak RSS<br>(b) `tools/verify-map-asan.py` `Pool<Msg>` 1k→1M Peak RSS 증가<br>(c) `incremental_10k_bench` 빌드 시 컴파일러 Peak RSS 비교 | - R2 프로브 Peak RSS **<= 10,240 KiB (10 MiB)** 유지<br>- `Pool<Msg>` Peak RSS 증가 **<= 1,024 KiB** 유지<br>- 컴파일러 Peak RSS 기준선 대비 **+5% 이내** 유지 |

---

## 6. 단계별 리팩터링 계획

> **완료 기준 원칙**: 각 단계의 완료 기준은 파일·함수 줄 수가 아니라 **책임 경계, 의존 방향, 불변 조건 보존 및 명시된 검증 통과**로 판정한다.

### 사전 기준선 확보 (구현 시작 전 1회)

구현 전 기준 커밋에서 아래 4가지를 기록하고 `target/refactor-baseline/`에 보관한다:
1. 클린 테스트: `cargo test -p avocet-codegen-cranelift` 및 핵심 E2E 테스트 통과 기록
2. CLIF · `TrapTable` · 선언 순서 · 캐시 키(`.clif-pack`) · `.o`/`.obj` 바이트 크기/SHA-256 기준선 스냅샷
3. 성능 기준선: `.venv\Scripts\python.exe tools/run-local-tests.py --speed` 및 Release 바이너리 기준선 디렉터리 확보(`cargo build --release -p avocet-cli --bin avocet -p avocet-rt`)
4. 엄격 할당 감사 + 카나리 기준선([5.4절](#54-asanlsan-및-strict-allocation-audit-검증) PowerShell 명령)

---

### 단계 1 `[코드 이동 전용]` — 런타임 ABI 바인딩 및 공용 기초 모듈 추출

- **유형**: 순수 코드 이동 (로직·시그니처·CLIF 변경 없음)
- **선행 의존**: 사전 기준선 확보
- **변경 대상**:
  - 신규: `src/runtime_abi.rs`, `src/prepare.rs`, `src/meta.rs`, `src/strings.rs`
  - 수정: `src/lib.rs`(모듈 선언 추가), `src/jit.rs`(이동된 항목 제거 및 임시 `pub(crate) use` 재내보내기)
- **구체적 작업**:
  1. `RtFuncs`, `LocalRtRefs`, `RtFuncs::import_into`, `declare_import`, `declare_runtime_funcs` → `runtime_abi.rs`
  2. `is_native_builtin_import`, `const_val_to_operand`, `collect_local_consts*`, `const_literals`, `eval_consts`, `prepare_program` → `prepare.rs`
  3. `NativeExport`, `ProgramMeta` + `impl ProgramMeta`, `index_by_name`, `target_type_name` → `meta.rs`
  4. `StringPool`, `static_string_data`, `StringSource`, `LocalStringSource`, `AotStrings` → `strings.rs`
  5. `jit.rs`에서 임시 `pub(crate) use`로 재내보내어 `aot.rs`, `linker.rs`, `jit_*.rs`의 호출부 변경을 0으로 유지한다.
- **위험 요소 및 완화책**:
  - 가시성(`pub(crate)`) 누락 → 컴파일러가 즉시 검출하며, 로직 변경이 없어 런타임 회귀 위험이 낮다.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 캐시 테스트: `cargo test -p avocet-codegen-cranelift --lib object_cache`
- **완료 기준**:
  - 런타임 ABI 선언(`runtime_abi.rs`), MIR 전처리(`prepare.rs`), 프로그램 메타데이터(`meta.rs`), 문자열 전략(`strings.rs`)이 `jit.rs`에서 독립 모듈로 분리되고, `aot.rs`·`linker.rs`·`jit_*.rs` 수정 없이 위 테스트가 전부 통과한다.
  - 함수 본문 로직 변경이 0건이다.

---

### 단계 2 `[코드 이동 전용]` — 값·레이아웃·검사 연산·Map/Tagged 공용 헬퍼 추출

- **유형**: 순수 코드 이동 (로직·시그니처 변경 없음)
- **선행 의존**: 단계 1
- **변경 대상**:
  - 신규: `src/value_ops.rs`, `src/checked_ops.rs`, `src/map_ops.rs`
  - 수정: `src/lib.rs`, `src/jit.rs`(임시 `pub(crate) use` 유지)
- **구체적 작업**:
  1. `signed_magic_i64`, `float_to_word`, `word_to_value`, `clif_val_ty`, `clif_mem_ty`, `load_layout_value`, `store_layout_value`, `list_element_stride`, `sign_extend_narrow`, `list_elem_addr`, `load_elem_word`, `store_elem_word`, `emit_primitive_eq`, `MapEqRefs`, `emit_map_eq`, `zero_value`, `word_bits` → `value_ops.rs`
  2. `INVARIANT_TRAP`, `emit_trap_return`, `emit_native_check`, `emit_native_numeric_cast`, `emit_native_narrow_check`, `emit_checked_integer_binop`, `emit_cfg_binop`, `emit_cfg_bitop`, `emit_checked_shift`, `emit_checked_clamp`, `emit_bit_not`, `unsigned_order`, `integer_bit_width`, `integer_type_code`, `numeric_type_code`, `emit_pool_status_check`, `emit_pool_handle_check`, `emit_invariant_condition` → `checked_ops.rs`
  3. `emit_enum_box_new`, `MapReadMode`, `emit_tagged_box_new`, `emit_map_make_some`, `MAP_SLOT_CANARY_*`, `map_slot_canary_enabled`, `create_map_value_staging_slot`, `emit_verify_map_slot_canary`, `emit_map_read`, `emit_map_insert_owned` → `map_ops.rs`
- **위험 요소 및 완화책**:
  - `jit_par.rs`, `jit_cow.rs`, `jit_contracts.rs`, `jit_ffi.rs`, `jit_values.rs`의 `use super::...` 누락 및 `lib.rs` 테스트의 `jit::signed_magic_i64` 참조 → `jit.rs` 임시 재내보내기로 보존.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 카나리 검증 (PowerShell):
    ```powershell
    $env:AVOCET_MAP_SLOT_CANARY = "1"
    try {
        cargo test -p avocet-cli --test collections_map_matrix_e2e --test memory_pool_id_layout_e2e
    } finally {
        Remove-Item Env:AVOCET_MAP_SLOT_CANARY -ErrorAction SilentlyContinue
    }
    ```
- **완료 기준**:
  - 무상태 값/레이아웃(`value_ops.rs`), 검사 산술·트랩(`checked_ops.rs`), Map/Tagged 박스·카나리(`map_ops.rs`) 헬퍼가 모두 독립 모듈로 분리된다.
  - 함수 본문 로직 변경 없이 클린 테스트와 `AVOCET_MAP_SLOT_CANARY=1` 테스트가 전부 통과한다.

---

### 단계 3 `[코드 이동 전용]` — JIT 실행기(`jit/`)와 공용 CFG 진입점(`cfg/`) 1차 분리

- **유형**: 순수 코드 이동 (`compile_native_cfg_body` 본문 1줄도 수정 금지)
- **선행 의존**: 단계 2
- **변경 대상**:
  - 신규: `src/jit/mod.rs`, `src/jit/far_module.rs`, `src/jit/symbols.rs`, `src/cfg/mod.rs`, `src/cfg/fbip.rs`
  - 삭제: `src/jit.rs` (`src/jit/mod.rs`로 대체)
  - 수정: `src/lib.rs`
- **구체적 작업**:
  1. `FarJitModule`, `has_near_relocs`, `far_jit_tests` → `jit/far_module.rs`
  2. `register_runtime_symbols` → `jit/symbols.rs`
  3. `compile_and_run_tests`, `compile_and_run_project_tests`, `compile_test_fn`, `test_compile_failure`, `ProgramArgs`, `check_jit_audit`, `strict_alloc_gate`, `strict_gate_tests` → `jit/mod.rs`
  4. `is_leaf_fbip_candidate`, `use_fbip_cfg_path`, `contracted_fbip_general`, `compile_fbip_unique_leaf_fn`, `emit_drop_reuse`, `reuse_released_fields` → `cfg/fbip.rs`
  5. `compile_user_fn`, `compile_native_cfg_fn`, `compile_native_cfg_body`, `AsyncFrameLayout`, `frame_var_offset`, `spill_mut_args`, `reload_mut_args`, `assigns_temp`, `can_run_inside_fused_dot` → `cfg/mod.rs` (**원본 본문 그대로 이동**)
  6. `jit/mod.rs`에서는 아직 기존 `#[path = "../jit_*.rs"]` 선언과 임시 `pub(crate) use`를 유지해 4a단계와 변경을 분리한다.
- **위험 요소 및 완화책**:
  - `jit/mod.rs` 전환 시 `#[path = "../jit_*.rs"]` 상대 경로 오류 → 컴파일 시 즉시 검증.
  - `far_jit_tests` (`#[cfg(all(test, target_arch = "x86_64"))]`) 및 `strict_gate_tests` 누락 여부 확인 → `cargo test -p avocet-codegen-cranelift --lib` 출력에서 두 테스트 모듈 실행 확인.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift` (`far_jit_tests`, `strict_gate_tests`, `aot_build_tests`, `ui_jit_tests` 포함)
  - AOT·비동기 E2E: `cargo test -p avocet-cli --test cli_aot_e2e --test async_frame_values_e2e --test async_task_scope_cancellation_e2e`
- **완료 기준**:
  - `jit/`에는 JIT 실행·비근접 재배치·심볼 등록 책임만 남고, 공용 CFG/FBIP 하강 진입점이 `cfg/`로 분리된다.
  - `compile_native_cfg_body` 본문 diff 0을 유지한 채 모든 테스트(`far_jit_tests`, `strict_gate_tests` 포함)가 통과한다.

---

### 단계 4a `[코드 이동 / 의존 방향 정리 전용]` — AOT·Linker·공용 하위 모듈의 `crate::jit` 역의존 제거

- **유형**: 순수 모듈 소속 전환 및 `use` 경로 정리 (물리적 파일 이동 및 로직 변경 없음)
- **선행 의존**: 단계 3
- **변경 대상**:
  - 신규: `src/support/mod.rs` (`#[path = "../jit_*.rs"]`로 14개 공용 모듈 소속 이관)
  - 수정: `src/lib.rs`, `src/aot.rs`, `src/linker.rs`, `src/jit/mod.rs`, `src/cfg/mod.rs`, `src/cfg/fbip.rs`
  - 수정(`use` 경로만): `jit_c_abi.rs`, `jit_contracts.rs`, `jit_core.rs`, `jit_cow.rs`, `jit_ffi.rs`, `jit_json.rs`, `jit_ownership.rs`, `jit_par.rs`, `jit_project.rs`, `jit_py.rs`, `jit_sys.rs`, `jit_task.rs`, `jit_unused_loads.rs`, `jit_values.rs`
- **구체적 작업**:
  1. 14개 공용 모듈 선언을 `jit/mod.rs`에서 `support/mod.rs`로 옮긴다(`c_abi`, `contracts`, `core`, `cow`, `ffi`, `json`, `ownership`, `par`, `project`, `py`, `sys`, `task`, `unused_loads`, `values`).
  2. 각 공용 모듈의 `use super::...`를 명시적 `crate::meta`, `crate::runtime_abi`, `crate::value_ops`, `crate::checked_ops`, `crate::cfg`, `crate::support::...`로 교체한다(특히 `task` → `crate::cfg::compile_native_cfg_body`).
  3. `aot.rs`, `linker.rs`, `lib.rs`에서 `crate::jit::*` 참조를 모두 제거하고 공용 모듈을 직접 참조하게 바꾼다(`lib.rs`의 외부 공개 API·재내보내기 이름은 100% 보존).
  4. `jit/mod.rs`의 임시 재내보내기를 모두 제거한다.
- **위험 요소 및 완화책**:
  - 외부 크레이트(`avocet-cli`, `avocet-lsp`, `avocet-mcp`) 공개 경로 손상 → `cargo check --workspace --tests`로 즉시 확인.
- **테스트 범위**:
  - 워크스페이스 컴파일: `cargo check --workspace --tests`
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 다중 모듈/Mixed Release E2E: `cargo test -p avocet-cli --test cli_check_build_parity_e2e --test llvm_workspace_records_e2e --test llvm_release_build_e2e`
- **완료 기준**:
  - `aot.rs`와 `linker.rs`에서 `crate::jit` 참조가 **0건**이다.
  - `cranelift-jit` 참조가 `src/jit/` 외부에 **0건**이다.
  - 워크스페이스 전체 빌드와 위 테스트가 모두 통과한다.

---

### 단계 4b `[필수 — 파일 이동 전용]` — 기존 `jit_*.rs` 14개 파일의 `src/support/*.rs` 물리적 이동

- **유형**: 순수 파일 이동 (`git mv` 전용, 코드 내용 변경은 `support/mod.rs`의 `#[path = ...]` 속성 제거만)
- **선행 의존**: 단계 4a
- **변경 대상**:
  - `git mv src/jit_<name>.rs src/support/<name>.rs` (14개 파일: `c_abi`, `contracts`, `core`, `cow`, `ffi`, `json`, `ownership`, `par`, `project`, `py`, `sys`, `task`, `unused_loads`, `values`)
  - 수정: `src/support/mod.rs` (`#[path = "../jit_*.rs"]` 제거 → 표준 `pub(crate) mod <name>;`)
- **구체적 작업**:
  1. 14개 파일을 `git mv`로 `src/support/` 아래로 이동하여 모듈 논리 구조와 디스크 레이아웃을 일치시킨다.
  2. 코드 수정과 섞지 않고 별도 커밋으로 남겨 `git log --follow` 및 코드 리뷰에서 100% rename으로 인식되게 한다.
- **위험 요소 및 완화책**:
  - 파일 경로 누락 외 위험 없음 → 컴파일러와 테스트로 즉시 확인.
- **테스트 범위**:
  - `cargo test -p avocet-codegen-cranelift`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- **완료 기준**:
  - `src/jit_*.rs` 파일이 0개이고 14개 모듈이 모두 `src/support/*.rs`에 표준 모듈 구조로 배치된다.
  - `cargo clippy` 경고 0건 및 크레이트 전체 테스트가 통과한다.

---

### ★ 중간 게이트: 1~4b단계 완료 후 검증 및 승인 지점

> **진행 제한**: 아래 5개 게이트 항목을 모두 통과하고 **검토 및 명시적 승인**을 받기 전에는 5a단계(함수 내부 분해)에 착수하지 않는다.

1. **구조 경계 검증**:
   - `aot.rs`·`linker.rs`의 `crate::jit` 참조 0건, `src/jit/` 외부의 `cranelift-jit` 참조 0건, `src/jit_*.rs` 0건.
2. **CLIF · 트랩 · 선언 순서 · 캐시 키 직접 비교 ([5.2절](#52-clif--트랩-테이블--선언-순서--캐시-키-직접-비교-검증-절차))**:
   - 4종 산출물 기준선 대비 **100% 바이트/텍스트 완전 일치 (`diff == 0`)**.
   - 클린 빌드 테스트 및 기준선 `.clif-pack` 교차 투입 시 **100% 캐시 재사용 (`reused == defined`)** 확인.
   - `cargo test -p avocet-cli --test packages_object_cache_e2e --test packages_docs_registry_and_build_cache_e2e --test packages_library_build_e2e` 통과.
3. **메모리 안전성 검증 ([5.4절](#54-asanlsan-및-strict-allocation-audit-검증))**:
   - PowerShell Strict Allocation Audit (`AVOCET_STRICT_ALLOC_AUDIT=1`) + `AVOCET_MAP_SLOT_CANARY=1` 통과.
   - Linux/WSL 또는 CI `sanitizer-audit`에서 `python3 tools/run-local-tests.py asan` 및 `python3 tools/verify-map-asan.py` 통과.
4. **성능 및 코드 크기 기준선 확인 ([5.5절](#55-실행-성능컴파일-성능생성-코드-크기메모리-사용량-기준선-및-회귀-검증))**:
   - `.venv\Scripts\python.exe tools/run-local-tests.py --speed` 통과 (`bank_ok` < 50 ms, `incremental_10k` < 100 ms), `.o`/`.obj` 크기 변동 0%.
5. **사용자 리뷰 및 승인 기록** 후 5a단계 착수.

---

### 단계 5a `[구조 분해 — 동작 보존]` — 경량 상태 구조체(`cfg/state.rs`) 및 사전 패스(`cfg/prepare.rs`) 추출

- **유형**: `compile_native_cfg_body` 전처리 구간 분해 (CLIF·트랩·선언 순서 100% 보존)
- **선행 의존**: 중간 게이트 승인
- **변경 대상**:
  - 신규: `src/cfg/state.rs`, `src/cfg/prepare.rs`
  - 수정: `src/cfg/mod.rs`
- **구체적 작업**:
  1. `cfg/state.rs`에 핵심 상태 구조체 6개(`BodyConfig<'a>`, `TrapPlan<'a>`, `BodyRefs`, `BodyBindings<'a>`, `FusedDotState<'a>`, `DescriptorTarget<'a, M>`)와 보조 타입 2개(`InstKey<'a>`, `AsyncResumeState<'a>`)를 정의한다.
  2. `compile_native_cfg_body`의 사전 패스(`L3944-L4727`)를 `cfg/prepare.rs` 함수군으로 추출한다:
     - `compile_body_adapters` (`BTreeMap` 정렬 순서 보존)
     - `preregister_traps` → `TrapPlan<'a>` (`InstKey<'a>` 사용)
     - `analyze_fused_dot` → `FusedDotState<'a>` 초기 상태
     - `declare_body_refs` (`candidate_drops` `BTreeMap` 순회, `core_refs` 고정 목록, `callee_refs`/`c_refs`/`closure_refs`/`spawn_refs`/`cow` 선언 순서 엄격 보존) → `BodyRefs`
  3. 중복 플래그 `is_aot` / `is_aot_src`를 `BodyConfig::is_aot`로 통합한다.
  4. `FunctionBuilder` 초기화와 내부 클로저/루프는 아직 `cfg/mod.rs`에 유지한다.
- **위험 요소 및 완화책**:
  - `declare_func_in_func` / `declare_data_in_func` 호출 순서가 바뀌면 CLIF 캐시 키가 변경됨 → [5.2절](#52-clif--트랩-테이블--선언-순서--캐시-키-직접-비교-검증-절차) 직접 비교와 기준선 `.clif-pack` 100% 재사용으로 즉시 검증한다.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 캐시 테스트: `cargo test -p avocet-cli --test packages_object_cache_e2e --test packages_docs_registry_and_build_cache_e2e`
  - 계약·릴리스 플랜 E2E: `cargo test -p avocet-cli --test language_contract_clause_calls_e2e --test language_contract_conditions_e2e --test memory_release_plan_e2e`
  - CLIF·트랩·선언 순서·캐시 키 직접 비교 diff == 0 확인
- **완료 기준**:
  - 어댑터 사전 컴파일, 트랩 사전 등록(`InstKey<'a>` 수명 구속), `fused_dot` 분석, 참조 선언이 `cfg/prepare.rs`로 완전히 분리된다.
  - 위 클린·캐시·E2E 테스트와 4종 산출물 직접 비교(diff 0)가 통과한다.

---

### 단계 5b `[구조 분해 — 동작 보존]` — `FunctionBuilder` 진입·변수·비동기 프레임 초기화(`BodyBindings::init`) 분리

- **유형**: `FunctionBuilder` 진입 초기화 분리 (동작·블록/변수 번호 순서 보존)
- **선행 의존**: 단계 5a
- **변경 대상**:
  - 수정: `src/cfg/state.rs`, `src/cfg/mod.rs`
- **구체적 작업**:
  1. 블록 생성, `local_vars`/`temp_vars`/`ret_var` 선언, `ffi.addr_of` 스택 슬롯 할당, `polling` 시 `Switch` 재개 테이블(`AsyncResumeState<'a>` + `InstKey<'a>`) 구축, 일반 매개변수 및 `mut` 매개변수 적재를 `BodyBindings::init(...)` 메서드로 추출한다.
  2. `cfg/mod.rs` 내 기존 클로저와 블록 루프가 `bindings` 필드를 참조하도록 연결한다.
- **위험 요소 및 완화책**:
  - `builder.create_block()` / `builder.declare_var()` / `create_sized_stack_slot()` 호출 순서가 바뀌면 CLIF 번호가 달라짐 → 기존 순서를 정확히 보존하고 4종 산출물 직접 비교로 확인한다.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 비동기·FFI `addr_of` E2E: `cargo test -p avocet-cli --test async_frame_values_e2e --test async_stack_values_e2e --test async_task_scope_cancellation_e2e --test ffi_llvm_addr_of_e2e`
  - CLIF·캐시 키 직접 비교 diff == 0 확인
- **완료 기준**:
  - `FunctionBuilder` 진입 초기화와 비동기 재개 상태 구성이 `BodyBindings::init`에 응집된다.
  - 비동기 프레임·스택·취소, `ffi.addr_of` 테스트 및 CLIF/캐시 키 비교(diff 0)가 통과한다.

---

### 단계 6a `[구조 분해 — 동작 보존]` — 로컬·프레임·드롭·복합 대입·`mut` 스필 헬퍼 추출 (`cfg/places.rs` 1차)

- **유형**: 단순 인라인 클로저 6개 및 `mut` 스필 헬퍼 분리 (동작 보존)
- **선행 의존**: 단계 5b
- **변경 대상**:
  - 신규: `src/cfg/places.rs`
  - 수정: `src/cfg/mod.rs`
- **구체적 작업**:
  1. `read_local`, `write_local`, `reload_frame`, `write_back`, `emit_value_drop`, `emit_compound` 클로저와 기존 자유 함수 `spill_mut_args`, `reload_mut_args`를 `cfg/places.rs`로 이동·전환한다.
  2. 각 함수는 필요한 최소 불변 구조체만 인자로 받는다(예: `emit_value_drop`은 `&BodyConfig`, `&BodyRefs`만 받으며 `&mut TrapTable`·`&mut LocalStringSource`를 받지 않음).
- **위험 요소 및 완화책**:
  - `read_local`의 `addr_of_narrow` 부호/영확장 및 `emit_value_drop`의 `ReleasePlan` 인라인 빠른 경로 순서 보존 필수.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - `ffi.addr_of`·메모리 해제·엄격 감사 (PowerShell):
    ```powershell
    $env:AVOCET_STRICT_ALLOC_AUDIT = "1"
    try {
        cargo test -p avocet-codegen-cranelift --test ui_jit_tests
        cargo test -p avocet-cli --test ffi_llvm_addr_of_e2e --test memory_heap_value_release_e2e --test memory_self_assignment_e2e
    } finally {
        Remove-Item Env:AVOCET_STRICT_ALLOC_AUDIT -ErrorAction SilentlyContinue
    }
    ```
  - CLIF·트랩 직접 비교 diff == 0 확인
- **완료 기준**:
  - 로컬 접근·비동기 프레임 복원·`mut` 복귀/스필·값 해제·복합 연산 헬퍼가 `cfg/places.rs`로 분리된다.
  - 엄격 감사 테스트와 CLIF 직접 비교(diff 0)가 통과한다.

---

### 단계 6b `[구조 분해 — 동작 보존]` — Place/Operand 평가 및 CoW 클로저 전환 (`cfg/places.rs` 2차)

- **유형**: 복합 Place/Operand 평가 및 CoW 클로저 7개 분리 (동작 보존)
- **선행 의존**: 단계 6a
- **변경 대상**:
  - 수정: `src/cfg/places.rs`, `src/cfg/mod.rs`
- **구체적 작업**:
  1. `index_list`, `eval_index`, `eval_field`, `eval_place`, `eval_op`, `mut_arg_addresses`, `emit_make_unique` 클로저를 `cfg/places.rs` 함수로 전환한다.
  2. `eval_index`의 `owned_intermediates` 역순 해제와 `eval_field`의 `release_root` 해제 시점을 정확히 보존한다.
  3. `eval_place`/`eval_op`는 `&mut TrapTable`이나 `DescriptorTarget`을 받지 않도록 좁은 시그니처를 유지한다.
- **위험 요소 및 완화책**:
  - 중첩 `map[k].field` / `maps[i]["a"]` 경로에서 중간 소유 값 해제 시점 오류 시 use-after-free 또는 누수 발생 → `AVOCET_STRICT_ALLOC_AUDIT=1` + `AVOCET_MAP_SLOT_CANARY=1`로 검증한다.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - MVS CoW·맵 소유권·엄격 감사 (PowerShell):
    ```powershell
    $env:AVOCET_STRICT_ALLOC_AUDIT = "1"
    $env:AVOCET_MAP_SLOT_CANARY = "1"
    try {
        cargo test -p avocet-cli --test language_mvs_value_semantics_e2e --test collections_map_ownership_e2e --test collections_map_cow_trivial_e2e --test collections_map_borrowed_iteration_e2e --test memory_self_assignment_e2e
    } finally {
        Remove-Item Env:AVOCET_STRICT_ALLOC_AUDIT, Env:AVOCET_MAP_SLOT_CANARY -ErrorAction SilentlyContinue
    }
    ```
  - CLIF·캐시 키 직접 비교 diff == 0 확인
- **완료 기준**:
  - `compile_native_cfg_body`에서 `emit_call`을 제외한 모든 인라인 클로저가 `cfg/places.rs` 함수로 전환된다.
  - MVS CoW·맵 소유권·엄격 감사·카나리 테스트 및 CLIF 비교(diff 0)가 통과한다.

---

### 단계 7a `[코드 추출 — 원형 유지]` — `emit_call` 클로저의 원형 자유 함수 추출 (`cfg/calls.rs` 1차)

- **유형**: 클로저 → 자유 함수 1:1 치환 (내부 분기 구조·제어 흐름 무변경)
- **선행 의존**: 단계 6b
- **변경 대상**:
  - 신규: `src/cfg/calls.rs`
  - 수정: `src/cfg/mod.rs`
- **구체적 작업**:
  1. `compile_native_cfg_body`의 `emit_call` 클로저를 내부 분기 로직 수정 없이 그대로 `cfg/calls.rs::emit_call` 함수로 추출한다.
  2. 클로저가 암묵 캡처하던 불변 상태만 `&BodyConfig<'_>`, `&BodyRefs` 인자로 치환한다(`&mut FunctionBuilder`, `&mut TrapTable`, `&mut LocalStringSource`는 기존 명시 인자 그대로 유지).
- **위험 요소 및 완화책**:
  - 내부 분기 리팩터링을 의도적으로 배제하여 리뷰어가 "클로저 캡처 → 명시 인자 치환 외 변경 없음"을 명확히 확인할 수 있게 한다.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 호출 경로 스모크 E2E: `cargo test -p avocet-cli --test ffi_callbacks_e2e --test language_function_values_e2e --test async_task_scope_cancellation_e2e --test collections_native_map_values_e2e`
  - CLIF·트랩·선언 순서·캐시 키 직접 비교 diff == 0 확인
- **완료 기준**:
  - `compile_native_cfg_body` 내 마지막 인라인 클로저(`emit_call`)가 제거되고 `cfg/calls.rs::emit_call`로 독립된다.
  - 내부 제어 흐름 변경 0건, 4종 산출물 직접 비교 diff == 0 및 위 테스트가 통과한다.

---

### 단계 7b `[도메인별 분해 — 동작 보존]` — `cfg/calls.rs::emit_call` 10단계 디스패치 도메인별 분해 (`cfg/calls.rs` 2차)

- **유형**: 도메인별 함수 분해 ([2.4절](#24-emit_call-현행-호출-디스패치-순서-및-반환-계약-확인) 10단계 우선순위 및 `CallDispatch` 반환 계약 보존)
- **선행 의존**: 단계 7a
- **변경 대상**:
  - 수정: `src/cfg/calls.rs`
- **구체적 작업**:
  1. `enum CallDispatch { Handled(Value), Unhandled }`를 정의하고, `emit_call`이 [2.4절](#24-emit_call-현행-호출-디스패치-순서-및-반환-계약-확인)의 **정확한 1~10단계 순서**로 도메인 핸들러를 호출하도록 분해한다:
     - (1) `try_emit_ffi_call` (C FFI + `ffi.*` + `FFI_VIEW`/`.release` + JIT `has_trap`)
     - (2) `try_emit_py_call` (`py.*` 모듈/메서드/버퍼/DLPack)
     - (3) `try_emit_closure_call` (`value.__closure$*`, `value.__invoke`)
     - (4) `try_emit_map_builtin_call` (`$map_for_*`, `value.__map_get`)
     - (5) `try_emit_task_call` (`task.__spawn`/`timeout`/`cancel`/`await`/`is_cancelled`)
     - (6) `try_emit_print_call` (`$print`/`$println`)
     - (7) `try_emit_json_call` (`jit_json::runtime_symbol`)
     - (8) `try_emit_sys_call` (`native_sys_call`)
     - (9) `try_emit_dot_method` → 하위 헬퍼 `emit_arena_method`, `emit_list_method`, `emit_map_method`, `emit_core_method`
     - (10) `emit_direct_callee_call` (`task.__scope$*`, `i128` `none` 확장, JIT `set_call_site`/`$requires$` 복원/`has_trap`)
  2. `Unit`/void 호출이 모두 `Ok(CallDispatch::Handled(iconst(I64, 0)))`를 반환하도록 계약 단언 및 주석을 명시한다.
- **위험 요소 및 완화책**:
  - 디스패치 순서 역전(`.release`/`.len` 등이 일반 `.method`로 누출, `spawn`/`timeout`이 `scope`로 누출) → 1~10 순서 고정 표와 대조 리뷰 + 각 도메인 E2E 전수 실행 + CLIF 직접 비교로 검증.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 도메인 전수 E2E + 카나리 + 엄격 감사 (PowerShell):
    ```powershell
    $env:AVOCET_STRICT_ALLOC_AUDIT = "1"
    $env:AVOCET_MAP_SLOT_CANARY = "1"
    try {
        cargo test -p avocet-cli --test ffi_callbacks_e2e --test ffi_lists_and_structs_e2e --test ffi_llvm_python_e2e --test language_function_values_e2e --test async_task_scope_cancellation_e2e --test memory_pool_id_layout_e2e --test collections_native_map_values_e2e --test llvm_pools_and_maps_e2e --test language_contract_clause_calls_e2e
    } finally {
        Remove-Item Env:AVOCET_STRICT_ALLOC_AUDIT, Env:AVOCET_MAP_SLOT_CANARY -ErrorAction SilentlyContinue
    }
    ```
  - CLIF·트랩·선언 순서·캐시 키 직접 비교 diff == 0 확인
- **완료 기준**:
  - `cfg/calls.rs`의 각 도메인 핸들러가 단일 책임을 가지며, 1~10단계 디스패치 우선순위와 `CallDispatch` 반환 계약이 보존된다.
  - 위 도메인 전수 E2E(엄격 감사·카나리 포함)와 4종 산출물 직접 비교(diff 0)가 통과한다.

---

### 단계 8a `[구조 분해 — 동작 보존]` — 비대입 `MirInst`, AOT 재사용 융합, `place` 저장, `MirTerminator` 추출 (`cfg/insts.rs`)

- **유형**: 블록 루프 골격 및 비대입 명령/종결자 분리 (`MirRvalue` 매치는 아직 원형 유지)
- **선행 의존**: 단계 7b
- **변경 대상**:
  - 신규: `src/cfg/insts.rs`
  - 수정: `src/cfg/mod.rs`
- **구체적 작업**:
  1. `cfg/insts.rs`로 아래 책임을 분리한다:
     - AOT `DropReuse`+`SwitchReuse` 융합 판정(`detect_fused_reuse`) 및 방출(`emit_fused_reuse`)
     - 비대입 `MirInst` 하강(`ContractCheck`, `Dup`, `Drop`, `MakeUnique`, `ListMove`, `CompoundAssign` 3갈래, `FfiPin`/`FfiUnpin`, `PromoteAtomic`, `Eval`)
     - `MirInst::Assign`의 대상 저장(`store_assign_place`: Local + `mut_heap_param_ids` 치환 해제, Temp, ReturnSlot, Field + 치환 해제, Index + Map 삽입 / List 경계 검사 + `list_replace` 치환 해제)
     - `MirTerminator` 하강(`emit_terminator`)
  2. `MirInst::Assign`의 `rvalue` 평가는 8b/8c단계에서 분해할 수 있도록 `emit_assign_rvalue` 콜백 또는 함수 경계로 깔끔히 연결한다.
- **위험 요소 및 완화책**:
  - `MirInst::Drop`에서 `fused_dot_inputs.is_some()`일 때 `fused_dot_drops`로 지연 적재하는 분기 보존 필수.
  - `CompoundAssign`의 Field/Index/Local 3갈래에서 시프트 검사·비트연산·좁은 정수 범위 검사 순서 보존 필수.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - E2E + 엄격 감사 (PowerShell):
    ```powershell
    $env:AVOCET_STRICT_ALLOC_AUDIT = "1"
    try {
        cargo test -p avocet-cli --test llvm_values_and_traps_e2e --test memory_heap_value_release_e2e --test language_contract_conditions_e2e --test compute_llvm_std_par_e2e --test async_frame_values_e2e
    } finally {
        Remove-Item Env:AVOCET_STRICT_ALLOC_AUDIT -ErrorAction SilentlyContinue
    }
    ```
  - CLIF·트랩·캐시 키 직접 비교 diff == 0 확인
- **완료 기준**:
  - 블록 단위 제어 흐름, 비대입 명령, AOT 재사용 융합, `place` 저장, 종결자 하강이 `cfg/insts.rs`로 분리된다.
  - 위 테스트 및 4종 산출물 직접 비교(diff 0)가 통과한다.

---

### 단계 8b `[구조 분해 — 동작 보존]` — `MirRvalue` 표현식·태그·수치·`std.par`·FFI 계열 분해 (`cfg/rvalues.rs` 1차)

- **유형**: `MirRvalue` 하강 1차 분해 (가드 순서·동작 보존)
- **선행 의존**: 단계 8a
- **변경 대상**:
  - 신규: `src/cfg/rvalues.rs`
  - 수정: `src/cfg/insts.rs`, `src/cfg/mod.rs`
- **구체적 작업**:
  1. `cfg/rvalues.rs`에 다음 rvalue 계열 함수를 분리한다:
     - `emit_tagged_rvalue`: `ConstNone`, `EnumVariant`, `Some`/`Ok`/`Err`, enum 생성자, `UnwrapTry`, `VariantTag`, `VariantField`, `PropagateTry`, `Binary::Coalesce`
     - `emit_numeric_rvalue`: `Unary`, `FloatUnary`, `FloatMinMax`, `Binary`(산술/비교/논리/비트/문자열/맵 동등성), `Shift`, `NumericConvert`, `StrAppendOwned`
     - `emit_par_rvalue`: `Lambda`, `std.par.{map, zip_map, reduce}`, `fused_dot` (`&mut FusedDotState`만 좁게 전달)
     - `emit_ffi_rvalue`: `ffi.addr_of`, `ffi.read_field`
  2. `MirRvalue::Call`의 가드 우선순위(`Some`/`Ok`/`Err` → enum 생성자 → `pool_ctor` → `std.par.*` → `ffi.addr_of` → `ffi.read_field` → 일반 `Call`)를 변경 없이 유지한다.
- **위험 요소 및 완화책**:
  - `fused_dot_drops` 배출 시점 변경 시 use-after-free/누수 위험 → `compute_llvm_std_par_e2e`, `compute_zip_map_lengths_e2e` 및 엄격 감사로 검증.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - E2E + 엄격 감사 (PowerShell):
    ```powershell
    $env:AVOCET_STRICT_ALLOC_AUDIT = "1"
    try {
        cargo test -p avocet-cli --test compute_llvm_std_par_e2e --test compute_zip_map_lengths_e2e --test llvm_values_and_traps_e2e --test ffi_llvm_addr_of_e2e --test ffi_lists_and_structs_e2e
    } finally {
        Remove-Item Env:AVOCET_STRICT_ALLOC_AUDIT -ErrorAction SilentlyContinue
    }
    ```
  - CLIF·트랩·캐시 키 직접 비교 diff == 0 확인
- **완료 기준**:
  - 태그/옵션/결과, 수치/이항/시프트, `std.par`/`fused_dot`, FFI rvalue 하강이 `cfg/rvalues.rs`로 분리된다.
  - `FusedDotState`가 `MirInst::Drop`과 `emit_par_rvalue` 외 어디에도 전달되지 않음이 시그니처로 보장된다.
  - 위 테스트 및 4종 산출물 직접 비교(diff 0)가 통과한다.

---

### 단계 8c `[구조 분해 — 동작 보존]` — `MirRvalue` 집합체·Pool·Map·FBIP 재사용·일반 호출 분해 (`cfg/rvalues.rs` 2차) 및 `cfg/mod.rs` 오케스트레이터 정리

- **유형**: `MirRvalue` 하강 잔여 분해 및 `compile_native_cfg_body` 오케스트레이터 완성 (동작 보존)
- **선행 의존**: 단계 8b
- **변경 대상**:
  - 수정: `src/cfg/rvalues.rs`, `src/cfg/insts.rs`, `src/cfg/mod.rs`
- **구체적 작업**:
  1. `cfg/rvalues.rs`에 잔여 rvalue 계열 함수를 분리한다:
     - `emit_aggregate_rvalue`: `StructInit`/`StackStructInit`, `TupleInit`, `ListInit`/`StackListInit`, `MapInit`(`DescriptorTarget<'_, M>` 전달), `StringInterp`
     - `emit_pool_ctor_rvalue`: `Pool.new`/`Pool.with_capacity` (`DescriptorTarget<'_, M>` 전달)
     - `emit_reuse_rvalue`: `DropReuse`, `AllocAt`
     - `emit_general_call_rvalue`: `updated_receiver` CoW, 인자 평가, `mut` 스필/리로드, `$numeric_clamp`, `calls::emit_call`
  2. `cfg/mod.rs::compile_native_cfg_body`를 순수 오케스트레이터 파이프라인(`cfg::prepare → BodyBindings::init → cfg::insts::emit_block 루프 → seal_all_blocks/finalize → remove_unused_slot_loads → module.define_function`)으로 정리한다.
- **위험 요소 및 완화책**:
  - `DescriptorTarget<'_, M>`가 `Pool.new`와 `MapInit` 2곳의 원래 위치에서만 `declare_data_in_func`를 호출함을 확인해 CLIF 결정성(`DESIGN-CG-007`)을 유지한다.
- **테스트 범위**:
  - 클린 테스트: `cargo test -p avocet-codegen-cranelift`
  - 캐시 테스트: `cargo test -p avocet-cli --test packages_object_cache_e2e --test packages_docs_registry_and_build_cache_e2e --test packages_library_build_e2e`
  - 전체 픽스처 + 메모리 매트릭스 + 엄격 감사 + 카나리 (PowerShell):
    ```powershell
    $env:AVOCET_STRICT_ALLOC_AUDIT = "1"
    $env:AVOCET_MAP_SLOT_CANARY = "1"
    try {
        cargo test -p avocet-codegen-cranelift --test ui_jit_tests
        cargo test -p avocet-cli --test language_ui_fixtures_and_native_values_e2e --test memory_storage_matrix_e2e --test collections_map_matrix_e2e --test memory_pool_id_layout_e2e
    } finally {
        Remove-Item Env:AVOCET_STRICT_ALLOC_AUDIT, Env:AVOCET_MAP_SLOT_CANARY -ErrorAction SilentlyContinue
    }
    ```
  - 4종 산출물 직접 비교 diff == 0 및 기준선 `.clif-pack` 100% 재사용 확인
- **완료 기준**:
  - `compile_native_cfg_body`가 순수 오케스트레이터 역할만 수행하며, `DescriptorTarget`은 `Pool.new`·`MapInit` 2곳에만, `FusedDotState`는 `Drop`·`std.par`에만 전달된다.
  - 클린·캐시·전체 픽스처·엄격 감사·카나리 테스트와 4종 산출물 직접 비교(diff 0)가 모두 통과한다.

---

### 단계 9 `[필수 마무리 — 정합성 검증 및 문서 동기화]` — 런타임 심볼 일치 테스트, 문서 갱신 및 최종 게이트

- **유형**: 회귀 가드 단위 테스트 추가 + 문서 동기화 + 최종 종합 검증 (드라이버 중복 제거 및 시그니처 공통화 제외)
- **선행 의존**: 단계 8c
- **변경 대상**:
  - 수정: `src/runtime_abi.rs`, `src/jit/symbols.rs` (선언·등록 심볼 이름 교차 검증 `#[cfg(test)]` 테스트 추가)
  - 수정: [`docs/design/codegen/cranelift.md`](../design/codegen/cranelift.md), [`docs/refactoring/module-list.md`](module-list.md)
- **구체적 작업**:
  1. `runtime_abi.rs`가 `declare_runtime_funcs(is_aot = false, ...)`로 임포트하는 모든 런타임 심볼 이름이 `jit/symbols.rs::register_runtime_symbols`에 등록되어 있는지 교차 검증하는 `#[cfg(test)]` 단위 테스트를 추가한다.
  2. [`docs/design/codegen/cranelift.md`](../design/codegen/cranelift.md)의 소스 경로 링크(재배치 회귀 테스트 → `jit/far_module.rs`, `jit_par.rs`/`jit_contracts.rs`/`jit_unused_loads.rs`/`jit_project.rs` → `support/*.rs`)와 [`docs/refactoring/module-list.md`](module-list.md)의 `avocet-codegen-cranelift` 모듈 목록을 실제 파일 구조에 맞게 갱신한다.
  3. **최종 종합 게이트 실행**:
     - 문서·포맷·Clippy: `.venv\Scripts\python.exe tools/check-docs.py`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`
     - 클린 + 캐시 워크스페이스 테스트 및 기준선 `.clif-pack` 100% 재사용 검증
     - Strict Allocation Audit + `AVOCET_MAP_SLOT_CANARY=1` (PowerShell)
     - Linux/WSL 또는 CI `sanitizer-audit`: `python3 tools/run-local-tests.py asan`, `python3 tools/verify-map-asan.py`, `remediation_r2_*` 10 MiB Peak RSS
     - 성능·코드 크기·메모리 기준선 비교: `.venv\Scripts\python.exe tools/run-local-tests.py --speed`, `tests/benchmarks/value_storage/measure_release_pair.py`, `.o`/`.obj` 크기 비교
- **위험 요소 및 완화책**:
  - `docs/design/codegen/cranelift.md`나 다른 문서에 깨진 상대 링크가 남을 위험 → `tools/check-docs.py`로 저장소 전체 Markdown 링크·앵커를 자동 검증.
- **테스트 범위**:
  - 위 최종 종합 게이트 전체 명령
- **완료 기준**:
  - `runtime_abi` ↔ `jit/symbols` 심볼 정합성 단위 테스트가 추가되어 통과한다.
  - `tools/check-docs.py` 0 오류, `cargo fmt`/`clippy` 0 경고, 클린/캐시·ASAN/LSan·Strict Audit·성능/코드 크기/메모리 기준선 검증이 모두 통과한다.

---

## 7. 단계 의존 관계 및 커밋 전략 요약

```mermaid
flowchart LR
    B["사전 기준선"] --> P1["1: 공용 기초 이동"]
    P1 --> P2["2: 값·검사·Map 헬퍼 이동"]
    P2 --> P3["3: jit/ vs cfg/ 1차 분리"]
    P3 --> P4a["4a: crate::jit 역의존 제거"]
    P4a --> P4b["4b: jit_*.rs → support/ git mv"]
    P4b --> G{"중간 게이트 · 승인"}
    G --> P5a["5a: state + prepare"]
    P5a --> P5b["5b: BodyBindings::init"]
    P5b --> P6a["6a: places 1차 (로컬/드롭/스필)"]
    P6a --> P6b["6b: places 2차 (평가/CoW)"]
    P6b --> P7a["7a: emit_call 원형 추출"]
    P7a --> P7b["7b: emit_call 도메인 분해"]
    P7b --> P8a["8a: insts + store_place"]
    P8a --> P8b["8b: rvalues 1차"]
    P8b --> P8c["8c: rvalues 2차 + 오케스트레이터"]
    P8c --> P9["9: 심볼 테스트 · 문서 · 최종 게이트"]
```

| 단계 | 분류 | 변경 성격 | CLIF/캐시 키 기대치 |
| --- | --- | --- | --- |
| 1 | 코드 이동 전용 | `jit.rs` → `runtime_abi`/`prepare`/`meta`/`strings` | 100% 동일 |
| 2 | 코드 이동 전용 | `jit.rs` → `value_ops`/`checked_ops`/`map_ops` | 100% 동일 |
| 3 | 코드 이동 전용 | `jit.rs` → `jit/` + `cfg/` (`compile_native_cfg_body` 원형 유지) | 100% 동일 |
| 4a | 의존 정리 전용 | `support/mod.rs` 소속 전환, `aot.rs`/`linker.rs`의 `crate::jit` 역의존 0화 | 100% 동일 |
| 4b | 필수 파일 이동 전용 | `git mv src/jit_*.rs src/support/*.rs` (코드 내용 변경 0) | 100% 동일 |
| **중간 게이트** | **검증 · 승인** | **1~4b 종합 검증(CLIF/캐시/ASAN/성능) 및 승인 후 5a 착수** | **diff == 0, 재사용 100%** |
| 5a | 구조 분해 (동작 보존) | `cfg/state.rs`(핵심 6 + 보조 2) + `cfg/prepare.rs` 추출 | 100% 동일 |
| 5b | 구조 분해 (동작 보존) | `BodyBindings::init` 분리 (`FunctionBuilder` 진입/비동기 재개) | 100% 동일 |
| 6a | 구조 분해 (동작 보존) | `cfg/places.rs` 1차 (로컬·프레임·드롭·복합 대입·`mut` 스필) | 100% 동일 |
| 6b | 구조 분해 (동작 보존) | `cfg/places.rs` 2차 (Place/Operand 평가·`mut` 주소·CoW) | 100% 동일 |
| 7a | 코드 추출 (원형 유지) | `emit_call` 클로저 → `cfg/calls.rs::emit_call` 원형 함수 추출 | 100% 동일 |
| 7b | 도메인 분해 (동작 보존) | `cfg/calls.rs` 10단계 디스패치 + `CallDispatch` 도메인별 분해 | 100% 동일 |
| 8a | 구조 분해 (동작 보존) | `cfg/insts.rs` (비대입 `MirInst`, AOT 융합, `store_assign_place`, 종결자) | 100% 동일 |
| 8b | 구조 분해 (동작 보존) | `cfg/rvalues.rs` 1차 (태그/수치/`std.par`/FFI) | 100% 동일 |
| 8c | 구조 분해 (동작 보존) | `cfg/rvalues.rs` 2차 (집합체/Pool/Map/FBIP 재사용/호출) + 오케스트레이터 | 100% 동일 |
| 9 | 필수 마무리 | `runtime_abi`↔`jit/symbols` 정합성 테스트 + 문서 갱신 + 최종 게이트 | 100% 동일 |

---

## 8. 후속 계획으로 분리된 항목

아래 작업은 이번 리팩터링의 범위를 명확히 통제하기 위해 별도 후속 계획으로 분리한다:

1. **JIT 단일/다중 모듈 실행기 중복 정리**: `jit/mod.rs`의 `compile_and_run_tests`와 `compile_and_run_project_tests` 간 Host ISA 구성(`build_jit_isa`) 및 단일 테스트 실행·감사 루프(`run_compiled_test`) 공통화.
2. **JIT/AOT 함수 시그니처 구성 공통화**: `jit/mod.rs`와 `aot.rs`에서 반복되는 MIR 함수 시그니처 생성(`make_mir_fn_signature`) 정리(단, 단일/다중/증분 AOT의 서로 다른 심볼 명명·링크 규칙은 보존).
3. **`support/ownership.rs` 내부 구조 개선**: CFG 적격성 판정, `cfg_place_ty`, `NativeMethod` 테이블, `MapDescriptorCache`/`ReleasePlan` 코드 생성의 책임 분리.

---

## 관련 문서

- [Cranelift 백엔드 설계](../design/codegen/cranelift.md)
- [영속 객체 캐시 설계](../design/codegen/object-cache.md)
- [ABI 하강 설계](../design/codegen/abi-lowering.md)
- [값 표현 설계](../design/codegen/value-representation.md)
- [메모리 안전성 기준](../quality/memory-safety.md)
- [성능 목표](../quality/performance-targets.md)
- [테스트 전략](../quality/testing-strategy.md)
- [Rust 모듈 목록](module-list.md)

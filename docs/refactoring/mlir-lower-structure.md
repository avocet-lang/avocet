# MLIR `lower.rs` 구조 개선 계획

> 상태: **개정안 2 (방향 승인됨, 보완 사항 재검토 대기 — 승인 전 구현 금지)**
> 대상: [`crates/avocet-codegen-mlir/src/lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs) (9,562줄). 본보기: [`native_par.rs`](../../crates/avocet-codegen-mlir/src/native_par.rs) (983줄)
> 기준 커밋: `5c611bc`. 줄 번호는 모두 이 커밋 기준이다.

## 1. 목적 및 범위

### 1.1 핵심 목표

`lower.rs`는 공통 MIR을 `avocet` MLIR 방언으로 하강한다. 파일을 줄 수로 나누는 것이 아니라 다음을 달성한다.

1. **책임 분리**: 상수, 배치 조회, ReleasePlan 인코딩, 장소·피연산자, FFI, 계약, 우변, 문장, 종결자를 각각 한 모듈이 맡는다.
2. **한 방향 의존**: 아래 계층은 위 계층을 모른다. 배치 조회는 연산을 방출하지 않는다.
3. **거대 함수 분해**: `lower_rvalue`(2,039줄)와 `lower_cfg_body`(834줄)를 분배기와 책임별 메서드로 나눈다.
4. **결과 보존**: 세 하강 모드가 만드는 모듈이 SSA 이름, 속성 순서까지 이전과 같다.
5. **이동과 변경의 분리**: 코드 이동, 함수 분해, 중복 정리를 다른 단계와 커밋으로 나눈다.

### 1.2 비범위

- 언어 기능, 연산, 최적화, 런타임 함수 추가
- 이번 작업과 무관한 버그 수정. 발견하면 기록만 한다([5.4절](#54-고치지-않고-기록만-하는-사항)).
- `llvm_lower.rs`, `native_release.rs`, `wasm_emit.rs` 등 하강 이후 단계의 구조 변경
- `ValueDescriptorV1`, `ReleasePlan`, 소유권 정책의 재정의. 이들은 `avocet-mir`·`avocet-hir`·`avocet-rt`에 있고, 여기에는 소비하고 인코딩하는 코드만 있다.
- 크레이트 공개 API와 `crate::lower::*` 경로 변경

---

## 2. 현행 소스 분석

### 2.1 책임별 구성

| 책임 | 줄 범위 | 주요 심볼 |
| --- | --- | --- |
| 진입점·프로그램 조립 | 47-99, 490-689 | `lower_mir_to_mlir`, `lower_mir_for_wasm`, `lower_mir_for_native_release`, `lower_mir_with_externs` |
| 상수 수집·인라인 | 24-28, 261-488 | `find_const`, `collect_local_wasm_consts*`, `program_consts`, `inline_*_consts` |
| 슬롯·직접 리스트 분석 | 173-250, 1133-1352, 9092-9179 | `direct_list_params`, `replaces_list`, `FnLowerer::new` 내부, `collect_*_slot_uses` |
| 디스크립터·ReleasePlan 인코딩 | 134, 160, 692-946 | `release_layout`, `map_descriptor_attrs`, `pool_elem_attrs`, `encode_release_plan` |
| 타입 변환 | 992-1032 | `ty_to_mlir`, `ty_to_mlir_ret` |
| 상태 정의·생성 | 1046-1434 | `FnLowerer`(필드 29개), `new`(335줄) |
| C·Python FFI | 118, 948-989, 1440-2133 | `CRecordBox`, `lower_native_ffi_call`(313줄), `lower_native_py_call`(334줄) |
| 배치·속성 조회 | 2135-2459, 2531-2575, 2621, 3262, 9050-9090 | `*_attrs`, `field_offset`, `payload_offset`, `field_avo_ty`, `place_avo_ty` |
| 장소·피연산자·소유권 연산 | 2436-2529, 2662-3207, 3372-3488, 4265-4422 | `lower_place_read`, `write_place_with`, `emit_value_drop`, `lower_operand`, `lower_wasm_make_unique` |
| 타입 맞춤 | 3209-3361, 6490 | `coerce_type`, `coerce_none`, `coerce_to_field`, `coerce_int` |
| 런타임 호출 | 3555-4263 | `lower_native_sync_call`(621줄), `json_type_layout`, `emit_rt_call_op` |
| **우변** | 4424-6462 | `lower_rvalue`(2,039줄) |
| 검사 산술 | 6467-6861, 6898-6925, 7283 | `lower_binop`, `lower_checked_shift`, `int_range_assert` |
| 계약 | 6864-6896, 6927-7428, 9031 | `lower_invariant*`, `guard_invariant_operands`, `int_op_may_trap` |
| `std.par` 검사·GPU용 커널 | 7432-7971, 9182 | `lower_par_kernel_expr`, `collect_par_lambdas_*` |
| **함수 본문** | 7986-8819 | `lower_cfg_body`(834줄, 인자 15개) |
| 종결자 분기 | 8821-8909 | `lower_switch_match` |
| 원자 승격 도우미 | 3490-3553, 8912-9028 | `emit_promote_plan_node`, `lower_promote_fn_spec` |
| 단위 테스트 | 9222-9562 | `map_release_plan_tests` |

### 2.2 세 하강 모드

`wasm`과 `native_release`는 생성할 때 정해지고 바뀌지 않는다. 둘 다 참인 경우는 없다.

| 모드 | `wasm` | `native_release` | 진입점 | 용도 |
| --- | :---: | :---: | --- | --- |
| 검사 | 거짓 | 거짓 | `lower_mir_to_mlir` | MLIR 출력, GPU·SIMD 분석 |
| WASM | 참 | 거짓 | `lower_mir_for_wasm` | WASM 빌드·링크 |
| native | 거짓 | 참 | `lower_mir_for_native_release` | LLVM Release |

두 플래그를 읽는 곳은 파일 전체에서 각각 75곳과 73곳이다. 대부분은 같은 의미론의 지역 차이다(속성 하나, 피연산자 폭 하나 등). 그래서 타깃별 파일로 나누면 공통 코드가 중복된다. **모듈은 책임으로 나누고, 타깃 차이는 그 책임 안에 둔다.** 한 타깃에만 있는 큰 책임(FFI, Python, 런타임 호출)은 자연히 별도 모듈이 된다.

`lower_wasm_make_unique`, `wasm_method`는 이름과 달리 native도 사용한다. 이동 단계에서는 이름을 유지한다.

### 2.3 공유 상태

`FnLowerer`의 필드 29개 중 21개는 생성 직후부터 읽기 전용이다. 가변 필드는 8개이고 쓰는 곳이 좁다.

| 가변 필드 | 현재 쓰는 곳 |
| --- | --- |
| `next_ssa` | `fresh_val`, `lower_invariant_condition`(되돌리기) |
| `slotted` | `new`, 진입 프롤로그 |
| `direct_ssa` | 진입 프롤로그, `write_slot_key` |
| `native_par` | `native_par.rs` |
| `extra_blocks` | `lower_switch_match` |
| `par_unsupported` | `lower_par_kernel_lambda`, `lower_par_kernel_expr` |
| `invariant_record`, `invariant_guard` | 계약 하강 |

분리 뒤의 변경 책임은 [3.5절](#35-의존과-가변-상태의-규칙)에 정한다.

방출 대상 `ops: &mut Vec<MlirOp>`는 상태가 아니라 인자로 넘긴다. 계약은 임시 버퍼에 먼저 하강하고, `native_par`는 커널 버퍼를, `par_kernel`은 바깥·본문 버퍼를 함께 쓴다. 따라서 **`ops`를 `self`에 넣지 않는다.**

### 2.4 현행 의존 관계

```mermaid
flowchart TD
    ext["lib.rs · wasm_link.rs · native_release.rs · llvm_lower.rs"] --> entry["진입점 · lower_mir_with_externs"]
    entry -->|"15개 인자로 4회 호출"| body["lower_cfg_body"]
    entry --> consts["상수 처리"]
    body --> new["FnLowerer::new · 슬롯 분석"]
    body --> rv["lower_rvalue"]
    body --> contract["계약"]
    body --> place["장소·피연산자"]
    rv --> ffi["C FFI · Python · 런타임 호출"]
    rv --> par["std.par 커널 (native_par · par_kernel)"]
    rv --> arith["검사 산술"]
    rv --> place
    ffi --> place
    contract --> arith
    par --> arith
    arith --> place
    place <-->|"Index 첨자 ↔ Operand::Place"| place
    place --> layout["배치 조회"]
    layout --> desc["디스크립터·ReleasePlan 인코딩"]
```

함수 호출 관계를 책임별로 묶어 확인한 결과, [3.2절](#32-모듈별-책임)의 배정에서는 모듈 사이 순환이 없다. 실제 상호 재귀는 하나다. 장소의 첨자가 피연산자이고 피연산자가 장소일 수 있으므로, **장소와 피연산자는 한 모듈에 둔다.**

### 2.5 외부 소비자

| 파일 | 사용하는 `lower` 항목 |
| --- | --- |
| [`lib.rs`](../../crates/avocet-codegen-mlir/src/lib.rs) | `MlirLowerOptions`, `lower_mir_to_mlir`, `ty_to_mlir`, `LlvmMapDescriptorSummary`, `llvm_map_descriptor_summary`(이상 재내보내기), `lower_mir_for_wasm` |
| [`wasm_link.rs`](../../crates/avocet-codegen-mlir/src/wasm_link.rs) | `inline_program_consts`, `lower_mir_for_wasm` |
| [`native_release.rs`](../../crates/avocet-codegen-mlir/src/native_release.rs) | `EnumDefs`, `release_layout`, `pool_elem_supported`, `lower_mir_for_native_release` |
| [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs) | `MAP_CURSOR_BYTES`, `CRecordBox` |

옮긴 항목은 `lower.rs`에서 원래 가시성 그대로 `pub use` 또는 `pub(crate) use`한다. 소비자 파일은 고치지 않는다.

### 2.6 `native_par.rs`에서 가져올 방식

`native_par.rs`는 이미 `lower`의 자식 모듈로서 `FnLowerer`의 메서드를 나눠 가진다.

- 별도 `impl FnLowerer<'_>` 블록을 자식 모듈에 둔다. 자식 모듈은 부모의 비공개 필드와 메서드에 접근할 수 있으므로 **`FnLowerer`의 필드를 공개할 필요가 없다.**
- 밖에서 부르는 메서드(`lower_native_par_producer`, `lower_native_par`)만 `pub(super)`이고 나머지는 비공개다.
- 전용 상태(`NativePar`)의 타입과 내부 필드는 그 모듈이 소유한다. 밖에서 읽는 `allocas`만 `pub(super)`다.
- 하강에 실패하면 임시 버퍼를 버리고 `allocas`를 원래 길이로 줄인다.

같은 방식을 모든 새 모듈에 적용한다. 새 trait, 제네릭 문맥, 래퍼 타입은 도입하지 않는다.

---

## 3. 목표 구조

### 3.1 파일 배치

`lower.rs`를 유지하고 `lower/`에 자식 모듈을 추가한다. 저장소가 `X.rs` + `X/*.rs`를 쓰고(예: `avocet-hir`의 `lower.rs` + `lower/`, `avocet-mir`의 `cfg_builder.rs` + `cfg_builder/`), 문서의 `lower.rs` 링크와 변경 이력도 유지되기 때문이다.

```text
crates/avocet-codegen-mlir/src/
├── lower.rs               진입점, 프로그램 조립, FnLowerer 정의, 함수 본문 조율
├── native_par.rs          실행용 std.par 커널 (기존 위치 유지)
└── lower/
    ├── consts.rs          상수 수집·인라인
    ├── descriptors.rs     ReleasePlan·Map·Pool 디스크립터 인코딩
    ├── layout.rs          타입·배치·속성 조회 (연산 방출 없음)
    ├── slots.rs           슬롯 분석, 진입 프레임
    ├── coerce.rs          MLIR 타입 맞춤
    ├── places.rs          장소 읽기·쓰기, 피연산자, 해제, COW
    ├── checked_ops.rs     검사 산술·시프트·변환
    ├── contracts.rs       계약·invariant 하강
    ├── par_kernel.rs      검사·GPU용 std.par 커널
    ├── ffi.rs             C FFI
    ├── py.rs              Python FFI
    ├── runtime_calls.rs   태스크·JSON·시간·코어 런타임 호출
    ├── promote.rs         원자 승격 도우미
    ├── rvalues.rs         MirRvalue 분배기, 스칼라·태그 암
    ├── aggregates.rs      구조체·튜플·리스트·Map·문자열 보간 생성
    ├── calls.rs           Call 분배기, 일반 호출
    ├── collection_calls.rs  컬렉션·문자열·Pool 메서드
    ├── insts.rs           MirInst
    └── terminators.rs     MirTerminator, match 분기 블록
```

### 3.2 모듈별 책임

줄 수는 옮길 함수 본문의 합으로 구한 추정치다.

| 모듈 | 추정 줄 수 | 들어갈 항목 | 두지 않을 것 |
| --- | ---: | --- | --- |
| `consts` | 220 | `literal_word`, `const_val_to_wasm_operand`, `find_const`, `collect_local_wasm_consts*`, `program_consts`, `inline_*_consts` | 연산 방출 |
| `descriptors` | 220 + 테스트 340 | `release_layout`, `fn_value_words`, `map_key_kind`, `llvm_map_descriptor_summary`, `map_descriptor_attrs`, `map_value_layout_attrs`, `pool_elem*`, `encode_release_plan` | 해제 정책 결정 |
| `layout` | 490 | `&self` 조회 메서드(`*_attrs`, `field_offset`, `payload_offset`, `field_avo_ty`, `place_avo_ty`, `zero_sized` 등), `wasm_method`(호출 이름에서 수신자 장소 해석), `int_signed`, `int_width`, `ensure_int_ty`, `*_symbolic_name` | `ops` 인자 |
| `slots` | 160 (이동) + 370 (8단계) | `direct_list_params`, `replaces_list`, `place_root_slot`, `collect_*_slot_uses`, 이후 슬롯 분석·진입 프레임 | 일반 연산 하강 |
| `coerce` | 130 | `coerce_type`, `coerce_none`, `coerce_to_field`, `coerce_int`, `normalize_wasm_signed_load` | 산술 검사 |
| `places` | 830 | `lower_place_read`, `write_place*`, `*_slot_key`, `lower_operand`, `lower_typed_operand`, `emit_value_drop`, `read_map_value`, `release_reused_fields`, `map_cursor*`, `lower_wasm_mut_arg`, `lower_wasm_make_unique` | 우변 분배 |
| `checked_ops` | 420 | `lower_binop`, `lower_wasm_narrow_binop`, `lower_checked_shift`, `check_wasm_narrow_result`, `int_range_assert`, `lower_native_numeric_convert`, `not_i1` | 계약 문맥 |
| `contracts` | 520 + `ContractCheck` 100 | `lower_invariant*`, `invariant_*`, `guard_invariant_operands`, `opaque_condition`, `int_op_may_trap` | 일반 산술 |
| `par_kernel` | 550 | `lower_par_kernel_*`, `can_speculate_kernel_expr`, `collect_par_lambdas_*`, `kernel_expr_kind` | 실행용 커널 |
| `ffi` | 350 | `CRecordBox`, `lower_native_ffi_call`, `c_record_boxes` | Python 규칙 |
| `py` | 380 | `py_kind`, `py_arg_supported`, `lower_native_py_call` | C 레코드 |
| `runtime_calls` | 710 | `lower_native_sync_call`, `json_type_layout`, `emit_rt_call_op` | 컬렉션 메서드 |
| `promote` | 180 | `emit_promote_plan_node`, `lower_promote_fn_spec` | |
| `rvalues` | 600 | `lower_rvalue` 분배기, 단항·이항·변환·태그·`try` 암, `map_value_kind`, `is_two_word_id_optional` | `Call`, 집합 생성 |
| `aggregates` | 400 | `AllocAt`, `*StructInit`, `*ListInit`, `TupleInit`, `MapInit`, `StringInterp` | |
| `calls` | 560 | `lower_call` 분배기, 클로저, clamp, enum 생성자, `std.par` 연결, 일반 호출 | |
| `collection_calls` | 500 | Map·리스트·문자열·Pool 메서드 | |
| `insts` | 400 | `lower_inst`, `Assign`, `CompoundAssign`, `ListMove`, `Dup`, `Drop` 등 | `ContractCheck` 본문 |
| `terminators` | 210 | `lower_terminator`, `lower_switch_match` | |
| `lower.rs` | 750 | 진입점, `lower_mir_with_externs`, `ty_to_mlir*`, 기반 타입, `FnLowerer`와 `new`, `fresh_val`, `slot_ty`, `emit_default_value`, `mark_inline_hint`, `lower_cfg_body` 조율 | 개별 연산 하강 |

`wasm_method`는 장소를 다루지만 `places`에 두지 않는다. 연산을 방출하지 않는 순수 함수이고, 슬롯 분석(1199)도 이를 부르므로 `places`에 두면 단계 8에서 `slots`와 `places`가 서로 의존하게 된다.

`descriptors`를 `release`로 부르지 않는 이유는 `native_release.rs`(LLVM Release 빌드)와 헷갈리기 때문이다.

### 3.3 목표 의존 방향

```mermaid
flowchart BT
    desc["descriptors"] --> layout["layout"]
    layout --> slots["slots"]
    layout --> coerce["coerce"]
    coerce --> places["places"]
    slots --> places
    places --> checked["checked_ops"]
    checked --> domain["contracts · par_kernel · native_par · ffi · py · runtime_calls"]
    domain --> rv["rvalues · aggregates · calls · collection_calls · promote"]
    rv --> it["insts · terminators"]
    it --> root["lower.rs (조율)"]
    consts["consts"] --> places
```

화살표는 아래 계층에서 이를 사용하는 위 계층으로 향한다. 같은 칸 안에서는 `native_par` → `par_kernel`, `calls` → `collection_calls`처럼 한 방향 호출만 허용한다. 두 가지를 더 구분한다.

- 모든 자식 모듈은 `lower.rs`의 기반 항목(`FnLowerer`, `SlotKey`, `Displaced`, `EnumDefs`, `ty_to_mlir`, `fresh_val`)을 쓴다. 이 항목들은 자식 모듈을 호출하지 않는다.
- `rvalues`와 `calls`는 분배 관계로 이어진다. 분배는 `lower_rvalue` → `lower_call` 한 방향이다.

### 3.4 가시성 규칙

- 필드와 모듈 안에서만 쓰는 함수는 비공개로 둔다.
- 다른 `lower` 하위 모듈이 부르는 함수만 `pub(super)`로 둔다. `pub(super)`는 `lower`와 그 하위에서만 보이므로 현재 비공개 함수의 범위와 같다.
- `pub(crate)`와 `pub`은 지금 그 가시성을 가진 항목에만 쓴다.
- 형제 모듈의 자유 함수는 `use super::consts::find_const`처럼 명시적으로 가져온다.

예상 노출 수(모듈 밖에서 부르는 함수/전체): `consts` 5/8, `descriptors` 7/10, `layout` 26/26, `slots` 4/5, `coerce` 5/5, `places` 14/15, `checked_ops` 7/7, `contracts` 2/8, `par_kernel` 3/6, `ffi` 1/2, `py` 1/3, `runtime_calls` 2/3.

### 3.5 의존과 가변 상태의 규칙

허용하는 의존은 다음과 같다. 표에 없는 방향은 금지한다. 기반 항목(`lower.rs`)은 모든 모듈이 쓸 수 있다.

| 모듈 | 부를 수 있는 모듈 |
| --- | --- |
| `consts`, `descriptors` | 없음 |
| `layout` | `descriptors` |
| `slots` | `layout` |
| `coerce` | `layout` |
| `places` | `consts`, `descriptors`, `layout`, `slots`, `coerce` |
| `checked_ops` | `layout`, `coerce`, `places` |
| `contracts`, `par_kernel`, `ffi`, `py`, `runtime_calls` | 위 전부. 서로는 부르지 않는다 |
| `native_par` | 위와 같고 `par_kernel`의 `kernel_expr_kind` |
| `promote` | `layout`, `runtime_calls` |
| `aggregates`, `collection_calls` | `checked_ops` 이하 |
| `calls` | `collection_calls`와 그 아래 전부 |
| `rvalues` | `aggregates`, `calls`와 그 아래 전부 |
| `terminators` | `places`, `coerce`, `layout` |
| `insts` | `rvalues`, `contracts`, `promote`와 그 아래 전부 |

`FnLowerer`의 가변 필드는 다음 모듈만 바꾼다. 나머지는 읽기만 한다. 생성 시 초기화는 `lower.rs`가 맡는다.

| 필드 | 바꿀 수 있는 곳 |
| --- | --- |
| `next_ssa` | `lower.rs`의 `fresh_val`. 되돌리기는 `contracts::lower_invariant_condition`만 |
| `slotted` | `slots` |
| `direct_ssa` | `slots`, `places::write_slot_key` |
| `native_par` | `native_par` |
| `extra_blocks` | `terminators`. 마지막 소비는 `lower_cfg_body` |
| `par_unsupported` | `par_kernel` |
| `invariant_record`, `invariant_guard` | `contracts` |

`ops`는 인자로 받은 함수만 추가한다. 이미 넣은 연산을 고치는 곳은 [5.1절](#51-생성-결과)의 4곳뿐이다.

규칙을 trait이나 래퍼 타입으로 강제하지 않는다. 필드는 자식 모듈에서 모두 보이므로 단계마다 다음을 확인하고 결과를 커밋 설명에 남긴다.

1. 비교 도구의 `deps` 명령([6.2절](#62-기준선-도구))이 모듈 사이의 실제 호출을 뽑아 위 표와 대조한다. 표에 없는 호출이 있으면 실패한다.
2. 같은 명령이 가변 필드의 대입과 변경 메서드 호출을 파일별로 나열한다. 표와 다르면 실패한다.
3. 이동한 함수의 `pub(super)`마다 모듈 밖 호출자가 있는지 확인한다.

이름 일치로 찾는 텍스트 검사이므로 리뷰를 대신하지 않는다. 새 의존이 필요하면 표를 먼저 고쳐 승인받는다.

### 3.6 Cranelift 계획과의 비교

[Cranelift 계획](cranelift-jit-structure.md)과 같은 책임에는 같은 이름을 쓴다. 구조는 각 백엔드의 사정에 맞춘다.

| 책임 | Cranelift | MLIR | 비고 |
| --- | --- | --- | --- |
| 장소·피연산자 | `cfg/places.rs` | `lower/places.rs` | 양쪽 모두 피연산자를 포함 |
| 검사 산술 | `checked_ops.rs` | `lower/checked_ops.rs` | 같은 이름 |
| 우변 / 호출 / 문장 | `cfg/{rvalues,calls,insts}.rs` | `lower/{rvalues,calls,insts}.rs` | 같은 이름 |
| 계약, FFI, Python | `support/{contracts,ffi,py}` | `lower/{contracts,ffi,py}.rs` | 같은 이름 |
| 종결자 | `cfg/insts.rs`에 포함 | `lower/terminators.rs` | MLIR만 `match` 분기용 블록을 따로 만들고 `extra_blocks`를 쓴다 |
| 함수 상태 | 경량 구조체로 분할 | `FnLowerer` 유지 | Cranelift는 5천 줄짜리 자유 함수와 클로저에서 출발한다. MLIR은 이미 메서드로 나뉘어 있다 |
| 상수 | `prepare.rs` | `lower/consts.rs` | native는 `prepare_native_mir`를 거친 MIR을 받는다. 여기서는 WASM·native 하강에 쓸 상수만 다룬다 |
| 런타임 ABI | `runtime_abi.rs` | 없음 | MLIR 하강은 연산 이름만 내고, ABI 바인딩은 `llvm_lower.rs`와 `wasm_emit.rs`가 맡는다 |

두 계획은 서로 기다리지 않고 진행할 수 있다.

---

## 4. 거대 함수 분해

### 4.1 `lower_rvalue`

`MirRvalue` 변형 25개를 처리한다. `Call` 암이 1,040줄로 절반을 차지한다. `lower_rvalue`는 `match`만 남기고 각 암을 메서드로 옮긴다.

| 메서드(안) | 현재 줄 | 모듈 |
| --- | --- | --- |
| `lower_convert`, `lower_unary`, `lower_binary` | 4434-4771 | `rvalues` |
| `StrAppendOwned`, `DropReuse` 암 | 4772-4808 | `rvalues` |
| `lower_alloc_at`, `lower_struct_init`, `lower_stack_struct_init` | 4809-4971 | `aggregates` |
| `lower_list_init`, `lower_stack_list_init`, `lower_tuple_init`, `lower_map_init`, `lower_string_interp` | 4972-5211 | `aggregates` |
| `Lambda`, `VariantTag`, `lower_variant_field` | 5212-5260 | `rvalues` |
| `lower_unwrap_try`, `lower_propagate_try` | 5261-5370 | `rvalues` |
| `IterNext`, `AsyncSpawn`, `FloatUnary`, `FloatMinMax` | 5371-5420 | `rvalues` |
| `lower_call` | 5421-6460 | `calls` |

몇 줄짜리 암은 메서드로 만들지 않고 분배기에 둔다.

### 4.2 `Call` 분배 순서

`Call`은 이름과 타입 가드를 위에서부터 검사하고 먼저 맞는 분기가 처리한다. **이 순서가 계약이다.** 분해 후 `lower_call`은 아래 표와 같은 순서로 `try_*` 메서드를 부른다.

| 순서 | 현재 줄 | 조건 | 목표 모듈 |
| ---: | --- | --- | --- |
| 1 | 5422-5473 | `$map_for_next`, `$map_for_advance`, `$map_for_end` | `collection_calls` |
| 2 | 5475 | native `std.par.*` | `native_par` |
| 3 | 5485 | WASM `task.is_cancelled` | `calls` |
| 4 | 5488-5538 | `$numeric_clamp:` | `calls` |
| 5 | 5539-5576 | native `__slice` | `collection_calls` |
| 6 | 5577-5721 | Map 조회·삭제·키 목록 | `collection_calls` |
| 7 | 5723-5785 | `value.__closure$`, `value.__invoke` | `calls` |
| 8 | 5788 | native 니치 `Some` | `calls` |
| 9 | 5797 | C FFI | `ffi` |
| 10 | 5803 | Python FFI | `py` |
| 11 | 5811-5836 | native enum 생성자 | `calls` |
| 12 | 5839-5936 | 리스트 `push`, `insert`, `__pop`, `__remove`, `clear` | `collection_calls` |
| 13 | 5938-6054 | `len`, UTF-8 접근, `str` 메서드, `__join` | `collection_calls` |
| 14 | 6057-6063 | native 런타임 호출 | `runtime_calls` |
| 15 | 6066-6145 | native Pool | `collection_calls` |
| 16 | 6146-6239 | WASM 시스템 호출, `len`, Pool | `calls`, `collection_calls` |
| 17 | 6240-6291 | 메서드 대상 해석, 인자 하강 | `calls` |
| 18 | 6294-6359 | 검사용 `std.par`, `task.scope`, `.spawn` | `calls`, `par_kernel` |
| 19 | 6362-6383 | `func.call` | `calls` |
| 20 | 6385-6460 | WASM 상자·출력 확장, `avocet.call_builtin` | `calls` |

17번에서 `callee`가 해석된 이름으로 바뀐다(6275). 18-20번은 해석된 이름을 비교해야 한다.

#### `try_*`의 반환 계약

`try_*`와 지금의 `lower_native_{ffi,py,sync}_call`은 `Option<(MlirValue, MlirType)>`를 돌려준다. 뜻은 다음과 같다.

- `Some(value)`: 이 분기가 호출을 처리했다. 뒤 분기를 검사하지 않는다.
- `None`: 이 분기가 호출을 **처리하지 않았다**. 다음 분기를 검사한다. **그 이상은 보장하지 않는다.** `ops`에 연산이 추가됐거나 `next_ssa`가 증가했을 수 있다.

호출자는 `None`을 받고 버퍼나 번호를 되돌리지 않는다. 되돌리면 이후 SSA 이름이 달라진다. 이 문구를 각 `try_*`의 문서 주석에 적는다.

`None`을 돌려주기 전에 상태를 바꾸는 경로는 소스 검토로 네 곳을 찾았다.

| 경로 | 남는 효과 | 도달 조건 | 제품에서의 결과 |
| --- | --- | --- | --- |
| `task.__timeout`의 `?`(3777, 3778, 3787) | 첫 인자와 캡처의 하강, 캡처의 `avocet.dup` | 오류 타입이 `str`이 아니고 `Timeout(str)` 변형도 없음 | 일반 소스로 도달한다. native는 그 전에 `check`가 `E4017`로 거부한다 |
| `Duration`·`Instant`의 알 수 없는 메서드(4097 → 4257) | 수신자 읽기와 `i64` 변환 | HIR이 허용하지 않는 메서드 이름 | HIR이 먼저 거부한다. 직접 만든 MIR로만 도달한다 |
| `__slice`(5546-5575) | 리스트와 두 인덱스의 하강 | 인덱스가 `i64`가 아님 | HIR이 인덱스를 `i64`로 검사한다. 직접 만든 MIR로만 도달한다 |
| `avocet.c_call`의 `serde_json::to_string(&sig).ok()?`(1733) | 인자 하강과 결과 번호 | C 시그니처의 JSON 변환 실패 | 도달하는 입력을 찾지 못했다 |

첫 경로는 [부록 A](#부록-a-사전-조사-기록)의 계측에서 연산 1개와 SSA 번호 1개가 남는 것을 확인했다. 단계 0b에서 앞의 세 경로에 직접 검증을 추가한다. 각 테스트는 `None` 반환, 추가된 연산, `next_ssa` 증가량을 현재 값으로 고정한다.

반대로 되돌리는 경로는 `lower_invariant_condition`과 `native_par` 둘뿐이다([5.1절](#51-생성-결과)). 이들의 `None`은 상태 불변을 뜻하며, 이 차이도 문서 주석에 적는다.

### 4.3 `lower_cfg_body`

| 구간 | 현재 줄 | 목표 |
| --- | --- | --- |
| 함수별 상수 인라인 | 8003-8020 | `lower_cfg_body`에 유지 |
| 매개변수 | 8042-8081 | `lower_cfg_body`에 유지 |
| 진입 프롤로그·비동기 프레임 | 8083-8236 | `slots`의 `EntryFrame` |
| 명령 | 8245-8644 | `insts::lower_inst`, `ContractCheck`(8431-8532)는 `contracts` |
| 종결자 | 8646-8763 | `terminators::lower_terminator` |
| 후처리·함수 속성 | 8772-8819 | `lower_cfg_body`에 유지 |

명령 루프의 `continue` 8곳(8264, 8269, 8272, 8319, 8340, 8360, 8571, 8585)은 `match` 뒤에 실행할 코드가 없어 `return`으로 바꿔도 같다.

`EntryFrame`은 지금 지역 변수로 흩어진 비동기 값(`async_poll_frame`, `async_state_offset`, `async_next_offset`, `async_param_offsets`, `async_ref_params`)을 묶은 작은 결과 구조체다. 프롤로그가 한 번 만들고 이후에는 읽기만 한다. 명령 하강 중 증가하는 `async_sleep_state`는 넣지 않고 `&mut i64` 인자로 넘긴다.

### 4.4 `FnLowerer` 상태 구조 — 별도 검토

**1-9단계에서는 필드와 정의를 바꾸지 않는다.** 검토한 변경안과 판단은 다음과 같다.

| 변경안 | 판단 | 근거 |
| --- | --- | --- |
| Cranelift식 상태 분할 | 하지 않음 | 메서드가 하나의 `&mut self`를 쓰고 대여 충돌이 없다. 나누면 호출마다 인자만 늘어난다. 가변 필드는 [2.3절](#23-공유-상태)처럼 이미 쓰는 곳이 좁다 |
| 플래그 둘을 `enum` 하나로 | 하지 않음 | 두 모드를 함께 묻는 조건이 32곳이라 표현이 짧아지지 않는다. 잘못된 조합은 진입점 세 곳에서 이미 막힌다 |
| `ops`를 `self`로 | 하지 않음 | 여러 버퍼를 동시에 쓴다([2.3절](#23-공유-상태)) |
| `foreign`을 참조로 | 단계 10b 후보 | 8035에서 함수마다 맵 전체를 복제하지만 이후 읽기만 한다. 다른 표는 이미 참조다 |
| 프로그램 수준 표를 `ProgramCtx<'a>`로 묶기 | 단계 10a 후보 | `lower_cfg_body`의 15개 인자를 네 곳(589, 617, 640, 661)에서 반복한다. 값이 프로그램 전체에서 같다 |

---

## 5. 보존해야 할 불변 조건

### 5.1 생성 결과

1. **SSA 번호**: `fresh_val` 호출 순서가 곧 이름이다. 대부분은 피연산자를 먼저 하강하지만, `Call`의 7곳(5424, 5585, 5616, 5656, 5686, 5710, 5963)은 결과 번호를 먼저 잡는다. **공용 "연산 방출" 헬퍼로 통일하지 않는다.**
2. **직전 연산 수정**: 4곳(3354, 4440, 4520, 4528)이 `ops.last_mut()`로 방금 넣은 연산에 속성을 붙인다. 그 사이에 다른 연산이 끼면 안 된다.
3. **속성 순서**: 속성은 `Vec`이고 소비자는 첫 일치를 읽는다. 순서와 중복을 유지한다.
4. **블록 순서**: `native_par.allocas`를 첫 블록 앞에 넣고 `extra_blocks`를 끝에 붙인다.
5. **임시 하강**: `lower_invariant_condition`은 실패하면 임시 버퍼를 버리고 `next_ssa`를 되돌린다. `native_par`도 실패하면 버퍼와 `allocas`를 되돌린다.

LLVM 오브젝트 캐시의 항목 키는 IR의 SHA-256이므로 IR이 같으면 키도 같다. 다만 캐시 파일의 신원에 `avocet` 실행 파일의 크기와 수정 시각이 들어가므로([객체 캐시 설계](../design/codegen/object-cache.md)) 컴파일러를 다시 빌드하면 이전 캐시를 재사용하지 않는다. 단계 전후에는 캐시 적중이 아니라 IR과 오브젝트의 해시를 비교한다.

### 5.2 소유권과 값 표현

- `ReleasePlan` 문자열 인코딩, `ValueDescriptorV1`의 값 배치 소비, 런타임 디스크립터 속성은 `descriptors`가 단독으로 맡는다. 다른 모듈에 다시 구현하지 않는다.
- `Displaced`의 세 상태(`Unknown`, `Release`, `Kept`)를 유지한다. `Unknown`은 소비자가 거부해야 한다는 신호다.
- `mut` 매개변수의 이전 값 해제(`mut_heap_params`)와 저장·해제 순서, `emit_value_drop`, `make_unique` 위치를 유지한다.
- 설계 근거: [값 배치](../architecture/value-layouts.md), [ReleasePlan 구조](../architecture/release-plan.md), [ReleasePlan 설계](../design/memory/release-plan.md), [copy-on-write](../design/memory/copy-on-write.md).

### 5.3 타깃 동작, 트랩, 진단

- WASM의 좁은 정수 정규화와 native의 범위 검사는 다른 경로다. 합치지 않는다.
- 검사 연산의 오류 코드와 `line`·`col` 속성을 유지한다.
- 연산 이름은 사용자 진단에 나온다(`operation '…'`, WASM의 `unsupported … operations`, 커널 거부 사유). 이름과 `avocet.unsupported_*`를 바꾸지 않는다.
- 런타임 ABI는 `llvm_lower.rs`가 연산 이름과 속성으로 정한다. 방출 내용이 같으면 ABI도 같다.

### 5.4 고치지 않고 기록만 하는 사항

- ~~`ListMove`가 `line`·`col` 속성을 두 번 넣는다(8423-8426).~~ 2026-12-30에 중복을 지웠다.
- `ForeignSigs`에 문서 주석이 겹쳐 있고, 7973의 clippy 속성은 `mark_inline_hint`에 남은 것으로 보인다.
- 구조체·리스트의 일반 생성과 스택 생성은 거의 같지만 `stack_promoted` 속성의 위치가 다르다. 구조체는 배치 속성 앞, 리스트는 맨 뒤다.
- 사전 조사에서 찾은 동작 문제는 [부록 A](#별도로-처리할-발견-사항)에 있다.

---

## 6. 단계별 계획

### 6.1 공통 규칙

- 이동 단계는 본문을 고치지 않는다. 허용하는 변경은 모듈 선언, `use`, `pub(super)`, 들여쓰기뿐이다. `git diff --color-moved=dimmed-zebra --color-moved-ws=allow-indentation-change`로 확인한다.
- 하위 단계(`3a`, `3b` 등) 하나가 커밋 하나다. 앞 단계만 있으면 빌드되고, 그 커밋만 되돌릴 수 있다.
- 하위 단계마다 **공통 게이트**를 통과한다.
  1. 직전 커밋과의 기준선 비교 차이 0건([6.3절](#63-기준선-정책))
  2. `deps` 검사 통과([3.5절](#35-의존과-가변-상태의-규칙))
  3. `cargo fmt --all -- --check`, `cargo clippy -p avocet-codegen-mlir --all-targets --all-features -- -D warnings`
  4. `cargo nextest run -p avocet-codegen-mlir --all-features`
- 그 밖에는 단계에 적은 관련 E2E만 실행한다. 전체 회귀는 중간 승인 지점과 마지막에 실행한다.
- LLVM E2E는 `AVOCET_TEST_REQUIRE_LLVM=1`로 실행한다. 이 변수가 없으면 LLVM 없이도 통과하는 테스트가 있다. 종료 코드를 직접 확인한다.
- 단계마다 `lower.rs`와 `lower/`를 짧게 동결한다. 시작할 때 알리고 병합하면 푼다. 단계 사이에만 hotfix를 반영하며, 그때 [6.3절](#63-기준선-정책)을 적용한다. 진행 중에 충돌하면 수동 병합하지 않고 최신 `develop`에서 이동을 다시 한다.
- 발견한 기존 버그는 고치지 않는다. [hotfix 절차](../hotfix/README.md)에 따라 따로 등록한다.

### 6.2 기준선 도구

두 파일을 저장소에 보존한다. 이번 작업 뒤의 리팩터링과 회귀 확인에도 쓴다.

| 파일 | 역할 |
| --- | --- |
| `crates/avocet-codegen-mlir/src/lower/baseline.rs` | `#[cfg(test)]` 모듈. 입력을 찾아 하강하고 결과와 `manifest.json`을 쓴다 |
| `tools/lowering-baseline.py` | `record`(하네스 실행), `compare`(두 결과 비교), `deps`(의존·상태 검사), `measure`(시간·메모리) |

**가시성을 넓히지 않는다.** 하네스는 `lower`의 자식 모듈이라 `pub(crate)` 진입점을 그대로 부른다. `prepare_native_mir`를 쓰기 위해 `avocet-codegen-cranelift`를 **dev-dependency**로 추가한다. Cranelift 크레이트는 MLIR 크레이트에 의존하지 않으므로 순환이 없고, 배포되는 크레이트의 의존성은 그대로다. 시제품으로 빌드되는 것과 하강이 실행되는 것을 확인했다([부록 A](#부록-a-사전-조사-기록)).

실행 방식은 다음과 같다.

- 환경 변수 `AVOCET_LOWERING_BASELINE`에 출력 폴더가 있을 때만 전체 입력을 처리한다. 변수가 없으면 작은 고정 입력으로 두 번 하강해 결정성만 검사한다. 그래서 일반 테스트 시간은 거의 늘지 않는다.
- `#[ignore]`는 쓰지 않는다. 이 저장소에서 `ignored` 테스트는 `--speed`가 실행하는 속도 테스트를 뜻한다.
- 입력을 여러 스레드로 나눠 처리하고 결과는 입력 순서로 정렬한다. 스레드마다 큰 스택을 준다. 단일 스레드 debug 실행은 너무 느렸다([부록 A](#부록-a-사전-조사-기록)).
- 결과는 Git이 무시하는 `target/lowering-baseline/<커밋>/`에 둔다. 한 벌이 약 1 GB 이상일 수 있으므로 비교가 끝난 하위 단계의 덤프는 지우고 `manifest.json`만 남긴다. 전체 덤프를 커밋하거나 CI에서 상시 실행하지 않는다.

입력마다 다음을 기록하고 비교한다. 하나라도 다르면 `compare`가 0이 아닌 코드로 끝난다.

| 항목 | 내용 |
| --- | --- |
| 입력 목록 | 저장소 상대 경로, SHA-256. 한쪽에만 있는 입력과 Git이 추적하지만 읽지 못한 입력을 모두 오류로 본다 |
| 단계별 상태 | 파싱, HIR, MIR, `prepare_native_mir`, 하강, 모듈 검증의 성공·진단·패닉 |
| 진단 | 코드, 심각도, 메시지, 위치. 진단으로 끝난 입력도 비교한다 |
| 하강 결과 | 검사·WASM·native 모듈의 전체 `Debug` 출력 |
| 하강 가능 여부 | native: LLVM이 맡은 함수와 Cranelift에 남은 함수, 그 이유. WASM: 컴포넌트 생성 성공 또는 거부 메시지 |
| 최종 산출물 | native LLVM IR 전문, WASM 컴포넌트 바이트의 SHA-256 |
| 파일 목록 | `manifest.json`에 적힌 파일과 폴더의 실제 파일이 정확히 같은지 |

입력은 `tests/`와 `examples/`의 모든 `.avo` 파일, 그리고 두 크레이트의 E2E 테스트에 들어 있는 원시 문자열 소스다. MIR은 `lower_and_check`와 `lower_and_check_for_codegen`으로 각각 만든다. C 헤더는 입력 파일의 폴더에서 찾으므로 `tests/ffi_data`와 `tests/ffi_callbacks`도 하강된다.

하네스는 파일 하나를 한 모듈로 다룬다. 여러 모듈로 된 `tests/workspaces`는 `record`가 두 컴파일러로 `avocet build --release --emit-llvm-ir`를 실행해 IR을 비교한다.

### 6.3 기준선 정책

**단계 비교는 항상 바로 앞 커밋과 한다.** 최초 기준선과 직접 비교하지 않는다. 그 사이에 들어온 hotfix의 변경과 섞이기 때문이다.

| 상황 | 비교 대상 | 기대 결과 | 기록 |
| --- | --- | --- | --- |
| 리팩터링 하위 단계 | 그 커밋의 부모 ↔ 그 커밋 | 차이 0건 | 단계, 두 커밋 ID, 비교 결과 |
| 단계 사이의 hotfix | hotfix 직전 ↔ 직후 | 차이가 있을 수 있음 | hotfix 문서 링크, 달라진 입력과 항목 수, 의도한 변경이라는 판단 |
| 입력·하네스 변경 | 변경 직전 ↔ 직후 | 추가된 입력 외 차이 0건 | 추가·삭제된 입력 |
| 최종 | 위 기록의 연결 | 빈 구간 없음 | 아래 설명 |

- fixture, 하네스, 소스 이동을 한 커밋에 섞지 않는다. 그래야 부모와 자식이 같은 입력을 쓴다.
- hotfix 뒤의 다음 단계는 hotfix를 포함한 커밋을 새 부모로 삼아 기준선을 다시 만든다.
- 최종 검증은 시작 커밋부터 끝 커밋까지 `git log --first-parent`의 모든 커밋이 "차이 0건" 또는 "기록된 변경"에 속하는지 확인한다. 하강에 영향을 줄 수 없는 커밋(문서 등)은 묶어서 앞뒤를 한 번 비교한다. hotfix가 하나도 없었다면 최초와 최종의 직접 비교도 0건이어야 한다.

### 6.4 재현성 기록

`docs/refactoring/mlir-lower-baseline.md`에 단계별 기록을 남긴다. 덤프 대신 `manifest.json`의 SHA-256을 적는다. `manifest.json`에는 다음을 자동으로 넣는다.

| 항목 | 단계 0에서 기록할 값의 형식 | 사전 조사 때의 값 |
| --- | --- | --- |
| 커밋 | 전체 ID와 작업 트리 변경 유무. 변경이 있으면 기준선으로 인정하지 않는다 | `5c611bc` |
| 빌드 설정 | 프로필, 타깃, `RUSTFLAGS` | `test`(debug), `x86_64-pc-windows-msvc`, 없음 |
| 기능 플래그 | 크레이트별 기능 | `avocet-codegen-mlir/mlir` |
| 도구 | `rustc -Vv`, `cargo -V`, clang, Python, Wasmtime | Windows: rustc·cargo 1.100.1, nextest 0.9.154, Python 3.13.3. WSL: rustc 1.100.1, nightly 1.103.0(2026-12-19), clang 18.1.3, nextest 0.9.152. Windows clang 버전은 기록하지 않았으므로 단계 0에서 기록한다 |
| 의존성 | `Cargo.lock`의 SHA-256 | `3da75ceb…aa278` |
| 입력 | 전체 목록과 파일별 SHA-256 | [부록 A](#부록-a-사전-조사-기록) |
| 하네스 | `baseline.rs`와 비교 도구의 SHA-256 | 시제품 |
| 명령 | 실제 실행한 명령과 환경 변수 | 부록 A |

단계 0 이후의 명령은 다음과 같다.

```sh
python tools/lowering-baseline.py record  --commit <부모>  --out target/lowering-baseline/<부모>
python tools/lowering-baseline.py record  --commit <후보>  --out target/lowering-baseline/<후보>
python tools/lowering-baseline.py compare target/lowering-baseline/<부모> target/lowering-baseline/<후보>
python tools/lowering-baseline.py deps
```

`record --commit`은 임시 worktree에서 해당 커밋을 빌드한다. 비교하는 두 결과는 같은 호스트와 같은 도구로 만든다.

### 6.5 메모리 검증

세 검사는 계측하는 코드가 서로 다르다. 특히 `AVOCET_STRICT_ALLOC_AUDIT`는 이번에 고치는 하강 코드의 산출물을 검사하지 않는다.

| 검사 | 실제 계측 범위 | `lower.rs` 산출물 | 환경과 명령 |
| --- | --- | :---: | --- |
| `AVOCET_STRICT_ALLOC_AUDIT=1` | Cranelift JIT로 실행한 `avocet test`가 끝난 뒤 남은 런타임 객체. 이 변수를 읽는 코드는 `jit.rs`뿐이다 | 아님 | Windows, WSL. 관련 E2E에 변수를 지정해 실행 |
| `run-local-tests.py asan` | Rust로 된 `avocet-rt`, `avocet-mir`, `avocet-ffi`, `avocet-hal`, `avocet-codegen-cranelift` | 아님 | Linux x86-64, Rust nightly |
| [`verify-map-asan.py`](../../tools/verify-map-asan.py) | **LLVM 생성 코드**에 `sanitize_address`를 넣고 계측한 런타임과 링크. ASAN과 LSan(`detect_leaks=1`) | **native** | Linux x86-64, Rust nightly(`rust-src`), clang |
| WASM 힙 통계 | 실행 뒤 `live_bytes == 0`과 누수 검사 | **WASM** | `wasm_wit_foreign_types_e2e`, `wasm_cli_e2e`, `AVOCET_REQUIRE_WASMTIME=1` |

- 엄격 감사는 공통 MIR과 런타임이 그대로인지 확인하는 대조군이다. 이것만으로 단계를 통과시키지 않는다.
- `avocet-codegen-mlir` 자체는 `unsafe` 코드가 없으므로 컴파일러 프로세스의 ASAN 실행은 요구하지 않는다.
- `verify-map-asan.py`는 LLVM 프로그램 28개, 타입×위치 행렬 9개, 혼합 빌드를 검사한다. FFI와 Python 하강은 포함하지 않는다. 이 부분은 관련 E2E의 출력 비교와 덤프 비교에 의존한다.

아래에서 **메모리 게이트**는 위 네 검사 중 두 번째를 뺀 셋을 뜻한다. 고위험 단계(3b, 6c, 6d, 7b, 7c, 7d, 7e, 8a, 8b, 9b)에 적용한다. 네 검사 모두를 중간 승인 지점과 최종 검증에서 실행한다.

### 6.6 성능과 결정성

생성 코드가 같으므로 실행 성능은 달라지지 않아야 한다. 달라질 수 있는 것은 컴파일러 자신의 시간과 메모리다.

| 측정 | 방법 | 허용 기준 | 기준의 출처 |
| --- | --- | --- | --- |
| MIR → MLIR 하강 시간 | Release로 빌드한 하네스의 `measure`. 전체 입력의 하강 구간만 모드별로 합산 | 중앙값 회귀 5% 이내. 5% 초과 10% 이하는 원인 분석과 검토, 10% 초과는 실패 | [ADR-0019](../adr/0019-common-iteration-semantics.md), [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md#성능-회귀-기준) |
| 전체 컴파일 시간 | `avocet build --release --verbose`. 전체 시간과 함께 `clang`, `link`를 뺀 시간을 기록 | 최초 빌드 5% 이내 | [RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#성능)의 1단계 |
| Peak RSS | 컴파일러 프로세스의 최대 메모리. Linux `ru_maxrss`, Windows `PeakWorkingSetSize` | 3% 이내 | 같은 표 |
| 실행 프로그램 | 최종 검증에서 기존 벤치마크를 한 번 비교 | 기존 5%/10% 기준, 최대 메모리 10 MiB 검사 | [성능 목표](../quality/performance-targets.md), [메모리 안전성](../quality/memory-safety.md) |
| LLVM IR 결정성 | 같은 커밋에서 두 번, 부모와 후보에서 한 번씩 만든 IR 비교 | 차이 0건 | [객체 캐시 설계](../design/codegen/object-cache.md) |
| 오브젝트 결정성 | 같은 clang으로 만든 오브젝트의 SHA-256 비교 | 차이 0건 | 같은 문서의 불변 조건 7 |
| 캐시 재사용 | `workspace_release_reuses_llvm_objects_of_unchanged_modules`, `packages_object_cache_e2e` | 통과 | 같은 문서 |

기존 기준은 실행 성능과 표준 라이브러리 이전을 위해 정한 값이다. 컴파일 시간에 쓰는 전용 기준은 없으므로 가장 가까운 기준을 그대로 적용하고 느슨하게 바꾸지 않는다.

- 예열한 뒤 부모와 후보를 번갈아 15회 측정하고 중앙값과 범위를 남긴다. 전체 입력의 하강이 짧으므로 한 표본에서 여러 번 반복한다.
- 입력은 큰 예제, FFI, 비동기, Map·Pool, `std.par`, WASM 프로그램에서 고정 목록으로 고른다. 목록은 단계 0에서 기록한다.
- 측정 시점은 단계 0, 중간 승인 지점, 단계 7·9 완료, 최종이다. 그 밖의 하위 단계는 IR 비교만 한다.
- 누적 회귀도 본다. 각 시점에서 직전 측정 시점과 단계 0의 컴파일러를 모두 비교한다. hotfix가 있었으면 hotfix 직전·직후를 따로 측정해 원인을 나눈다.

### 6.7 단계 0 — 기준선과 직접 검증

- **유형**: 테스트와 도구 추가. 제품 코드는 바꾸지 않는다.
- **선행 의존**: 이 계획의 승인

| 하위 단계 | 변경 대상 | 작업 |
| --- | --- | --- |
| 0a | `lower/baseline.rs`, `lower.rs`의 모듈 선언, `Cargo.toml`의 dev-dependency, `tools/lowering-baseline.py` | [6.2절](#62-기준선-도구)의 도구 |
| 0b | 테스트와 fixture | 아래 표의 직접 검증. `None` 경로의 단위 테스트 3개 |
| 0c | `docs/refactoring/mlir-lower-baseline.md` | 기준선, 재현 정보, 성능·메모리 기준값 기록 |

초안에서 덮지 못한 8개 연산은 다음과 같이 처리한다.

| 연산 | 도달 가능성 | 기존 테스트 | 단계 0b의 작업 |
| --- | --- | --- | --- |
| `c_call` | 도달함 | `tests/ffi_data`, `tests/ffi_callbacks`의 E2E. 초안의 하네스가 이 폴더를 빠뜨렸다 | 하네스 입력에 포함 |
| `ffi_read_field` | 도달함 | `tests/ffi_data/field_read.avo`의 E2E | 하네스 입력에 포함 |
| `c_strlen` | 도달함. `ffi.c_str_view(p).len()` | 없음 | 실행 fixture 추가. 사전 조사에서 JIT와 LLVM Release의 출력이 같았다 |
| `promote_optional_payload` | 도달함. 태스크가 옵션 필드를 가진 레코드를 캡처할 때 | 없음. 구조체·리스트 승격만 검사 | `mlir_dialect_tests`의 승격 테스트에 옵션 사례 추가 |
| `iter_next` | 도달함. `for "a" in "abc"`처럼 문자열 순회에 리터럴 패턴을 쓸 때 | 없음 | 하강 결과와 `E4017` 거부를 고정하는 테스트 추가 |
| `coalesce` | 올바른 프로그램으로는 도달하지 않음 | 없음 | 근거를 주석과 기준선 문서에 기록. 거부되는 입력의 덤프로 확인 |
| `match_pattern` | 도달하는 입력을 찾지 못함 | 없음 | 직접 만든 MIR로 `lower_switch_match`를 검사 |
| `unsupported_mutable_argument` | 도달하는 입력을 찾지 못함 | 없음 | 직접 만든 MIR로 거부 신호를 검사 |

도달하지 않는다고 본 근거는 다음과 같다.

- **`coalesce`**: `cfg_builder`가 `??`를 `SwitchTry` 분기로 만들므로 `MirRvalue::Binary`로 남지 않는다. 계약 하강은 지원 연산 목록에서 제외한다. 남은 경로는 `native_par` 커널인데, 커널은 숫자 원소와 스칼라 캡처만 허용해 옵션 값을 MIR 진단으로 거부한다. 진단을 무시하고 하강하면 이 연산이 나오는 것은 확인했다.
- **`match_pattern`**: `SwitchMatch`는 패턴 중 하나라도 `pattern_lowerable`이 거부할 때만 만들어진다. HIR 검사를 통과한 패턴은 모두 받아들여진다. 예외는 enum 정의를 찾지 못한 경우인데, 이를 일으키는 소스는 찾지 못했다.
- **`unsupported_mutable_argument`**: 장소가 아닌 `mut` 인자는 MIR이 `E2042`로 거부한다. 지역 변수와 임시 값은 슬롯 분석이 `mut` 인자마다 쓰기 횟수를 2 늘려 항상 슬롯을 만든다. 필드와 인덱스는 기반 타입을 알 수 없을 때만 해당한다.

- **위험·완화**: 하네스가 현재 버그까지 고정한다 → 목적은 동작 보존이다. hotfix가 결과를 바꾸면 [6.3절](#63-기준선-정책)에 따라 기록한다.
- **검증 범위**: 같은 커밋에서 두 번 실행해 차이 0건. 하강 결과를 일부러 한 글자 바꾼 사본, 입력을 하나 뺀 사본, 진단을 바꾼 사본을 `compare`가 모두 거부하는지 확인한다.
- **완료 기준**: 새 직접 검증이 통과한다. 기준선 문서에 [6.4절](#64-재현성-기록)의 항목이 모두 있다. 공개 API와 배포 의존성에 변경이 없다.

### 6.8 단계 1 `[이동]` — `consts`, `descriptors`

- **선행 의존**: 단계 0

| 하위 단계 | 대상 | 관련 검증 |
| --- | --- | --- |
| 1a | `consts.rs` | `wasm_cross_module_e2e` |
| 1b | `descriptors.rs`와 `map_release_plan_tests` | `memory_release_plan_e2e`, `collections_map_matrix_e2e`, `llvm_pools_and_maps_e2e` |

- **작업**: [3.2절](#32-모듈별-책임)의 항목을 옮긴다. 외부에서 쓰는 항목은 `lower`에서 원래 가시성으로 재내보낸다.
- **위험·완화**: 외부 경로 변경 → 소비자 파일을 고치지 않고 `cargo check --workspace --all-targets --all-features`를 통과시킨다.
- **완료 기준**: `encode_release_plan`과 디스크립터 속성 구성이 `descriptors`에만 있다. 단위 테스트 3개가 새 위치에서 실행된다.

### 6.9 단계 2 `[이동]` — `layout`, `coerce`

- **선행 의존**: 단계 1

| 하위 단계 | 대상 | 관련 검증 |
| --- | --- | --- |
| 2a | `layout.rs` | `memory_storage_matrix_e2e`, `llvm_recursive_enum_e2e` |
| 2b | `coerce.rs` | `numerics_sized_integer_overflow_e2e` |

- **위험·완화**: `coerce_int`의 직전 연산 수정(3354) → 본문을 고치지 않는다.
- **완료 기준**: `layout`의 어떤 함수도 `ops`나 `&mut self`를 받지 않는다.

### 6.10 단계 3 `[이동]` — `slots`, `places`, `checked_ops`

- **선행 의존**: 단계 2

| 하위 단계 | 대상 | 관련 검증 |
| --- | --- | --- |
| 3a | `slots.rs`의 자유 함수 | `language_mutable_place_arguments_e2e` |
| 3b **고위험** | `places.rs` | `language_mvs_value_semantics_e2e`, `collections_map_ownership_e2e`, `memory_heap_value_release_e2e`, `wasm_cli_e2e`, 메모리 게이트 |
| 3c | `checked_ops.rs` | `numerics_shift_and_clamp_traps_e2e`, `numerics_integer_boundary_matrix_e2e` |

- **위험·완화**: `write_place_with`, `release_reused_fields`의 저장·해제 순서 → 이동 diff를 우선 검토한다. `new` 안의 슬롯 분석은 단계 8까지 건드리지 않는다.
- **완료 기준**: 장소·피연산자 함수가 `places`에만 있고 `places`가 `checked_ops`를 부르지 않는다.

### 6.11 단계 4 `[이동]` — 도메인 모듈

- **선행 의존**: 단계 3. 4a-4e는 서로 순서를 바꿀 수 있다. 4f는 4e 다음이다.

| 하위 단계 | 대상 | 관련 검증 |
| --- | --- | --- |
| 4a | `contracts.rs` | `language_contract_conditions_e2e`, `language_contract_clause_calls_e2e`, `language_contract_old_values_e2e` |
| 4b | `par_kernel.rs`, `native_par.rs`의 `use` | `compute_llvm_std_par_e2e`, `gpu_kernel_tests`, `linalg_vector_simd_tests` |
| 4c | `ffi.rs` | `ffi_callbacks_e2e`, `ffi_lists_and_structs_e2e`, `ffi_llvm_addr_of_e2e`, `llvm_c_structs_e2e` |
| 4d | `py.rs` | `ffi_llvm_python_e2e` |
| 4e | `runtime_calls.rs` | `stdlib_json_e2e`, `stdlib_duration_div_e2e`, `async_task_scope_cancellation_e2e`, `async_frames_and_timeouts_e2e` |
| 4f | `promote.rs` | `mlir_dialect_tests`, `async_task_scope_cancellation_e2e` |

- **작업**: 큰 메서드도 내부를 나누지 않고 옮긴다. `CRecordBox`는 `lower`에서 `pub(crate) use`한다.
- **위험·완화**: 연산 이름이 섞이는 진단 문자열 → 고치지 않는다. 4e에서는 `None` 경로의 단위 테스트를 함께 확인한다.
- **완료 기준**: [3.5절](#35-의존과-가변-상태의-규칙)의 표대로 `invariant_*`는 `contracts`에서만, `par_unsupported`는 `par_kernel`에서만 바뀐다.

### 6.12 단계 5 `[이동]` — `lower_rvalue`, `lower_switch_match`

- **선행 의존**: 단계 4

| 하위 단계 | 대상 | 관련 검증 |
| --- | --- | --- |
| 5a | `lower_rvalue` 전체 → `rvalues.rs` | `llvm_values_and_traps_e2e`, `wasm_cli_e2e` |
| 5b | `lower_switch_match` → `terminators.rs` | 0b의 직접 검증, `llvm_values_and_traps_e2e` |

- **작업**: `lower_rvalue`를 한 줄도 나누지 않는다. 다음 단계의 diff가 분해만 보여 주게 하기 위해서다.
- **위험·완화**: 큰 이동에 수정이 섞일 수 있다 → 이동 표시 diff에서 옮긴 줄이 아닌 변경을 모두 확인한다.
- **완료 기준**: `lower.rs`에 `FnLowerer`의 정의, `new`, 기반 메서드 세 개와 함수 본문만 남는다.

### 6.13 중간 승인 지점

단계 5가 끝나면 **멈추고 승인을 받는다.** 승인 전에는 단계 6을 시작하지 않는다. 여기까지는 코드 이동뿐이므로 이 상태로 끝내도 모듈 경계는 완성돼 있다.

| 제출 항목 | 통과 조건 |
| --- | --- |
| 기준선 연결 | 단계 1a부터 5b까지 모든 비교가 0건이고, hotfix 변경이 따로 기록돼 있다 |
| 전체 회귀 | CI와 같은 `cargo nextest run --workspace --profile ci`가 Windows와 WSL에서 통과 |
| 메모리 | [6.5절](#65-메모리-검증)의 네 검사 통과 |
| 성능·결정성 | [6.6절](#66-성능과-결정성)의 기준 통과 |
| 구조 | 실제 의존과 [3.5절](#35-의존과-가변-상태의-규칙)의 표가 일치. 모듈별 실제 줄 수와 추정치의 비교 |
| 남은 계획 | 단계 6-9에서 바꿀 점과 그 이유 |

### 6.14 단계 6 `[분해]` — `Call` 외의 우변

- **선행 의존**: 중간 승인

| 하위 단계 | 대상 암 | 관련 검증 |
| --- | --- | --- |
| 6a | `NumericConvert`, `Unary`, `Binary`·`Shift` | `numerics_integer_boundary_matrix_e2e`, `numerics_typed_numeric_conversion_e2e` |
| 6b | `VariantField`, `UnwrapTry`, `PropagateTry`와 작은 암 | `llvm_recursive_enum_e2e`, `llvm_values_and_traps_e2e` |
| 6c **고위험** | `AllocAt`, `StructInit`, `StackStructInit` → `aggregates.rs` | `memory_storage_matrix_e2e`, `llvm_workspace_records_e2e`, 메모리 게이트 |
| 6d **고위험** | `ListInit`, `StackListInit`, `TupleInit`, `MapInit`, `StringInterp` → `aggregates.rs` | `collections_map_matrix_e2e`, `memory_storage_matrix_e2e`, 메모리 게이트 |

- **위험·완화**: `StructInit`에는 native 구조체형 enum을 먼저 처리하는 가드가 있다(4865) → `match` 순서를 유지한다. 직전 연산 수정(4440, 4520, 4528)은 같은 메서드 안에 둔다. 일반 생성과 스택 생성을 합치지 않는다.
- **완료 기준**: `Call`을 뺀 각 암이 분배기에서 짧은 본문이거나 메서드 호출 하나다.

### 6.15 단계 7 `[분해]` — `Call`

- **선행 의존**: 단계 6

| 하위 단계 | 대상([순서표](#42-call-분배-순서)의 번호) | 관련 검증 |
| --- | --- | --- |
| 7a | `Call` 암 전체를 `calls.rs`의 `lower_call`로 추출. 내부는 그대로 | `llvm_values_and_traps_e2e`, `wasm_cli_e2e` |
| 7b **고위험** | Map: 1, 6 | `collections_map_matrix_e2e`, `collections_map_borrowed_iteration_e2e`, 메모리 게이트 |
| 7c **고위험** | 리스트·문자열: 5, 12, 13 | `memory_heap_value_release_e2e`, `language_mvs_value_semantics_e2e`, `wasm_cli_e2e`, 메모리 게이트 |
| 7d **고위험** | Pool과 WASM 메서드: 15, 16 | `llvm_pools_and_maps_e2e`, `wasm_cli_e2e`, 메모리 게이트 |
| 7e **고위험** | clamp, 클로저, 니치 `Some`, enum 생성자: 4, 7, 8, 11 | `llvm_closures_and_c_calls_e2e`, `wasm_function_values_e2e`, `llvm_recursive_enum_e2e`, 메모리 게이트 |
| 7f | 대상 해석과 일반 호출: 17-20 | `wasm_cross_module_e2e`, `wasm_build_diagnostics_e2e`, `async_call_await_e2e`, `compute_llvm_std_par_e2e` |

2, 3, 9, 10, 14번은 이미 다른 모듈의 메서드를 부르는 짧은 분기라 `lower_call`에 그대로 둔다.

- **위험·완화**:
  - 분배 순서가 바뀌면 사용자 메서드가 내장 메서드로 잘못 처리될 수 있다 → 하위 단계마다 순서표와 `lower_call`을 줄 단위로 대조한다. 같은 모듈로 가는 분기라도 순서표에서 떨어져 있으면 한 함수로 합치지 않는다.
  - `None` 경로의 부수 효과 → [반환 계약](#42-call-분배-순서)을 주석에 적고 0b의 단위 테스트로 확인한다.
  - 결과 번호를 먼저 잡는 7곳 → 본문을 그대로 옮긴다.
- **완료 기준**: `lower_call`이 순서표와 같은 순서의 분배만 하고 `lower_rvalue`는 `match` 분배기다. [6.6절](#66-성능과-결정성)의 측정을 통과한다.

### 6.16 단계 8 `[분해]` — 슬롯 분석, 진입 프레임

- **선행 의존**: 단계 7. 두 하위 단계는 반드시 별도 커밋이다.

| 하위 단계 | 대상 | 관련 검증 |
| --- | --- | --- |
| 8a **고위험** | `FnLowerer::new`의 슬롯 분석(1133-1352) → `slots` | `ffi_llvm_addr_of_e2e`, `language_mutable_place_arguments_e2e`, `language_mvs_value_semantics_e2e`, 메모리 게이트 |
| 8b **고위험** | 진입 프롤로그(8083-8236) → `slots`, `EntryFrame` 반환 | `async_frame_values_e2e`, `async_frames_and_timeouts_e2e`, `async_stack_values_e2e`, 메모리 게이트 |

- **위험·완화**:
  - 슬롯 분석은 슬롯 집합 외에 타입 표도 고친다. `ffi.addr_of` 대상과 재사용 토큰이 `avo_tys`, `local_tys`, `temp_tys`를 바꾼다(1189-1193, 1304) → 분석 함수의 `&mut` 인자로 드러낸다.
  - 비동기 프레임 오프셋 → 정렬 위치와 증가 순서를 유지한다. 오프셋은 함수 속성에 나오므로 덤프로 비교된다.
- **완료 기준**: `new`는 상태 구성만 한다. `EntryFrame`은 만든 뒤 바뀌지 않는다.

### 6.17 단계 9 `[분해]` — 계약 검사, 명령, 종결자

- **선행 의존**: 단계 8. 세 하위 단계는 반드시 별도 커밋이다.

| 하위 단계 | 대상 | 관련 검증 |
| --- | --- | --- |
| 9a | `ContractCheck`(8431-8532) → `contracts` | `language_contract_conditions_e2e`, `language_contract_old_values_e2e` |
| 9b **고위험** | 나머지 명령 → `insts::lower_inst` | `numerics_compound_shift_count_e2e`, `collections_map_entry_update_order_e2e`, `language_mvs_value_semantics_e2e`, `memory_heap_value_release_e2e`, 메모리 게이트 |
| 9c | 종결자 → `terminators::lower_terminator` | `async_frames_and_timeouts_e2e`, `llvm_values_and_traps_e2e` |

- **위험·완화**: 비동기 `sleep` 상태 번호 → `async_sleep_state`를 함수 전체에서 하나만 두고 `&mut`로 넘긴다. `continue`는 `return`으로 바꾼다([4.3절](#43-lower_cfg_body)). `CompoundAssign`의 갈래는 합치지 않는다.
- **완료 기준**: `lower_cfg_body`가 상수 인라인 → 상태 생성 → 매개변수 → 진입 프레임 → 블록 반복 → 함수 속성 순서의 조율만 한다. [6.6절](#66-성능과-결정성)의 측정을 통과한다.

### 6.18 단계 10 `[선택]` — 항목마다 별도 승인

이 계획의 승인은 단계 10을 포함하지 않는다. 항목마다 근거를 제출하고 따로 승인받아 독립된 커밋으로 진행한다. 서로 선행 관계가 없다.

| 항목 | 변경 | 선행 | 위험 | 완료 기준 |
| --- | --- | --- | --- | --- |
| 10a | 프로그램 수준 표를 `ProgramCtx<'a>`로 묶어 15개 인자 정리 | 9 | 수명 표기 확산 | 비교 0건, `lower_cfg_body`의 `too_many_arguments` 허용 제거 |
| 10b | `foreign`의 함수별 복제 제거. 필드를 `&'a ForeignSigs`로 변경 | 9 | 수명 표기 | 비교 0건, FFI E2E 통과, 하강 시간 전후 기록 |
| 10c | 일반·스택 생성의 공통 부분 추출 | 6 | `stack_promoted` 속성의 위치 차이 | 비교 0건, 메모리 게이트 통과. 코드가 더 복잡해지면 하지 않는다 |
| 10d | `native_par.rs`를 `lower/`로 이동하고 `#[path]` 제거 | 4 | 문서 링크 | 비교 0건, 문서 검사 통과 |

### 6.19 최종 검증과 문서 — 필수

- **선행 의존**: 단계 9와 승인된 단계 10 항목
- **완료 조건**: 아래를 **모두** 만족해야 이 리팩터링을 완료로 표시한다.

| 항목 | 명령 또는 근거 | 환경 |
| --- | --- | --- |
| 전체 회귀 | `cargo nextest run --workspace --profile ci`와 `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1` | Windows, WSL |
| 정적 검사 | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` | Windows |
| 기준선 연결 | 시작부터 끝까지 빈 구간 없음([6.3절](#63-기준선-정책)) | 같은 호스트 |
| 메모리 | [6.5절](#65-메모리-검증)의 네 검사 | WSL, Windows |
| 성능·결정성 | [6.6절](#66-성능과-결정성) 전체. 단계 0과의 누적 비교 포함 | 같은 호스트 |
| 설계 문서 | [LLVM](../design/codegen/llvm.md), [WASM](../design/codegen/wasm.md), [ABI 하강](../design/codegen/abi-lowering.md), [ReleasePlan](../design/memory/release-plan.md), [값 배치](../architecture/value-layouts.md) 등 `lower.rs`를 가리키는 현행 문서의 링크와 설명 | |
| 목록과 검사 | [`module-list.md`](module-list.md) 갱신, `python tools/check-docs.py` 통과 | |

완료된 hotfix와 보고서는 당시 기록이므로 고치지 않는다. 중간 단계에서 설명이 틀려지는 문서는 그 단계의 커밋에서 고친다. 실행하지 못한 검사가 있으면 완료로 표시하지 않고 남은 항목을 적는다.

---

## 7. 단계 의존 및 커밋 요약

```mermaid
flowchart LR
    P0["0 기준선<br/>0a 0b 0c"] --> P1["1 이동<br/>1a 1b"] --> P2["2 이동<br/>2a 2b"] --> P3["3 이동<br/>3a 3b 3c"]
    P3 --> P4["4 이동<br/>4a-4f"] --> P5["5 이동<br/>5a 5b"] --> G{"중간 승인"}
    G --> P6["6 우변<br/>6a-6d"] --> P7["7 Call<br/>7a-7f"] --> P8["8a 슬롯 분석<br/>8b 진입 프레임"]
    P8 --> P9["9a 계약<br/>9b 명령<br/>9c 종결자"] --> PF["최종 검증·문서"]
    P9 -.->|"항목별 승인"| P10["10a 10b 10c 10d"] -.-> PF
```

| 단계 | 커밋 수 | 분류 | 리뷰 초점 |
| --- | ---: | --- | --- |
| 0 | 3 | 도구·테스트 | 비교 항목의 완전성, 제품 코드 무변경 |
| 1-5 | 15 | 이동 | 옮긴 줄 외의 변경, 가시성, 의존 표 |
| 6 | 4 | 분해 | `match` 순서, 직전 연산 수정 |
| 7 | 6 | 분해 | 분배 순서표, `None` 경로 |
| 8 | 2 | 분해 | 타입 표 갱신, 프레임 오프셋 |
| 9 | 3 | 분해 | `continue` 변환, `sleep` 상태 번호 |
| 10 | 항목별 1 | 구조 개선 | 필요성, 별도 승인 |

---

## 8. 결정 사항

### 8.1 확정

| 항목 | 결정 |
| --- | --- |
| 기준선 도구 | 저장소에 보존한다. 공개 API는 넓히지 않는다. 덤프 커밋과 상시 CI 실행은 하지 않는다 |
| 동결 방식 | 단계별 짧은 동결. 단계 사이의 hotfix에는 기준선 갱신 정책을 적용한다 |
| 중간 승인 | 단계 5 뒤에 멈춘다 |
| 단계 10 | 항목마다 별도 승인. `ProgramCtx`와 `foreign` 복제 제거는 독립된 변경이다 |
| 완료 조건 | 전체 회귀와 설계 문서 갱신은 필수다 |

### 8.2 재검토 때 확인할 사항

1. `avocet-codegen-mlir`에 `avocet-codegen-cranelift`를 dev-dependency로 추가한다. 가시성을 넓히지 않고 실제 native 경로를 재현하는 방법이다. 이 크레이트의 테스트만 빌드할 때도 Cranelift가 함께 빌드된다.
2. 컴파일 시간 전용 허용 기준이 없어 [6.6절](#66-성능과-결정성)의 기존 기준을 적용한다.

---

## 부록 A. 사전 조사 기록

구현이 아니라 계획의 근거를 얻기 위한 조사다. 저장소 밖의 `5c611bc` 사본에서 실행했으며, 이 수치는 단계 0의 기준선을 대신하지 않는다.

- **환경**: Windows 11 x86-64, rustc 1.100.1, debug 빌드, `mlir` 기능 사용
- **시제품 명령**: `AVOCET_LOWERING_SNAPSHOT=<폴더> cargo test --offline -p avocet-codegen-mlir --features mlir --lib baseline -- --nocapture`

하강 출력의 결정성과 범위를 임시 하네스로 먼저 쟀다. 입력은 UI 테스트, 예제, E2E 테스트의 소스다.

| 항목 | `lower_and_check` | `lower_and_check_for_codegen` |
| --- | ---: | ---: |
| 하강한 프로그램 | 463개 | 462개 |
| 덤프(세 모드) | 1,389개 | 1,386개 |
| 두 실행 사이 차이 | 0건 | 0건 |
| `lower.rs`의 `avocet.*` 이름 121개 중 출현 | 107개 | 106개 |

두 경로를 합치면 113개가 나왔다. 남은 8개는 [6.7절](#67-단계-0--기준선과-직접-검증)에서 다룬다. 이름 기준이므로 같은 연산을 내는 모든 분기를 덮었다는 뜻은 아니다.

그 밖에 확인한 것과 확인하지 않은 것은 다음과 같다.

| 항목 | 결과 |
| --- | --- |
| `None` 경로 | `task.timeout`의 오류 enum에 `Timeout(str)`이 없는 프로그램에서 연산 1개와 SSA 번호 1개가 남았다 |
| 크레이트 내부 하네스 시제품 | 공개 API 변경 없이 dev-dependency만으로 빌드되고 하강을 실행했다. 단일 스레드 debug 실행은 다른 빌드와 겹친 상태에서 170초 제한에 걸려 끝나지 않았고, 그때까지 약 5,700개 파일, 886 MB를 썼다 |
| 시제품의 전체 입력 비교 | 하지 않았다. 단계 0a의 검증 항목이다 |
| 기존 테스트 전체가 8개 연산을 지나는지 | 끝까지 확인하지 않았다. "기존 테스트 없음"은 소스 검색과 위 덤프에 근거한다 |

### 별도로 처리할 발견 사항

이번 작업에서 고치지 않는다.

| 현상 | 현재 결과 | 처리 |
| --- | --- | --- |
| `for "a" in "abc"`가 HIR을 통과한다 | `check`·`run`·Release·WASM 모두 `E4017`. 잘못된 실행은 없다 | hotfix 후보. 명세에서 `for`의 리터럴 패턴 규칙을 찾지 못해, 허용할지 HIR에서 거부할지 먼저 정해야 한다 |
| `task.timeout` 콜백의 오류 타입에 `Timeout(str)`이 없다 | `E4017` | [명세](../spec/avocet-spec.ko.md)에 적힌 제한이므로 버그가 아니다 |

---

## 관련 문서

- [Cranelift `jit.rs` 구조 개선 계획](cranelift-jit-structure.md)
- [LLVM 백엔드 설계](../design/codegen/llvm.md)
- [WASM 백엔드 설계](../design/codegen/wasm.md)
- [ABI 하강 설계](../design/codegen/abi-lowering.md)
- [Rust 모듈 목록](module-list.md)

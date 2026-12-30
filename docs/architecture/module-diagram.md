---
title: 모듈 의존 관계
id: ARCH-MOD-001
type: architecture
status: active
implementation: complete
since: v0.1.7
last-reviewed: 2026-12-29
related: [ARCH-SYS-001, ARCH-COMP-001, ARCH-RT-001]
---

# 모듈 의존 관계

## Overview

Cargo 패키지 17개와 그 안의 Rust 모듈 232개가 서로 무엇을 쓰는지 보인다. 먼저 패키지 사이의 관계를, 이어서 패키지마다 모듈 사이의 관계를 그린다. 패키지의 책임은 [시스템 전체 구조](system-overview.md#크레이트), 모듈별 소스 파일과 줄 수는 [Rust 모듈 목록](../refactoring/module-list.md)에 있다.

### 읽는 방법

- `A --> B`는 A가 B를 사용한다는 뜻이다. 양쪽 화살표가 있으면 서로 사용한다.
- 모듈 이름은 패키지 안의 경로다. `crate`는 `lib.rs` 또는 `main.rs`다.
- 관계는 소스의 `use`, `crate::`·`super::` 경로, 여러 파일로 나뉜 `impl`의 `self` 메서드 호출에서 뽑았다. 재내보낸 이름은 실제로 정의한 모듈로 연결했다. 테스트 코드의 참조는 뺐다.
- 모듈이 많은 패키지는 거의 모든 모듈이 쓰는 대상이나 하위 모듈을 생략하거나 묶었다. 생략한 내용은 그림 아래에 적었다.

## 패키지

```mermaid
flowchart TB
    subgraph n_g_도구["도구"]
        n_cli["avocet-cli"]
        n_lsp["avocet-lsp"]
        n_mcp["avocet-mcp"]
    end
    subgraph n_g_백엔드["백엔드"]
        n_codegen_cranelift["avocet-codegen-cranelift"]
        n_codegen_mlir["avocet-codegen-mlir"]
    end
    subgraph n_g_중간_표현["중간 표현"]
        n_mir["avocet-mir"]
    end
    subgraph n_g_프런트엔드["프런트엔드"]
        n_hir["avocet-hir"]
        n_parser["avocet-parser"]
        n_lexer["avocet-lexer"]
    end
    subgraph n_g_기반["기반"]
        n_diag["avocet-diag"]
        n_pkg["avocet-pkg"]
        n_ffi["avocet-ffi"]
        n_abi["avocet-abi"]
    end
    subgraph n_g_런타임["런타임"]
        n_rt["avocet-rt"]
        n_hal["avocet-hal"]
    end
    subgraph n_g_독립_패키지["독립 패키지"]
        n_wasi["avocet-wasi"]
        n_rust_source["avocet-rust-source"]
    end
    n_cli --> n_lsp & n_codegen_mlir
    n_lsp --> n_mcp
    n_mcp --> n_codegen_cranelift
    n_codegen_cranelift --> n_mir & n_rt
    n_codegen_mlir --> n_mir & n_rt
    n_mir --> n_hir
    n_hir --> n_parser & n_pkg & n_ffi
    n_parser --> n_lexer
    n_lexer --> n_diag
    n_ffi --> n_abi
    n_rt --> n_ffi & n_hal
```

다른 경로로 이미 이어지는 직접 의존은 그리지 않았다. 예를 들어 `avocet-cli`는 `avocet-mir`도 직접 쓰지만 백엔드를 거쳐 이어지므로 생략했다. 직접 의존 전체는 [크레이트 표](system-overview.md#크레이트)에 있다.

- `avocet-cli`의 `avocet-codegen-mlir` 의존은 `mlir` 기능으로 켜는 선택 의존이다.
- `avocet-wasi`는 루트 워크스페이스 밖에서 따로 빌드하고, `avocet-rust-source`는 `tools/transpile/rust`의 변환 도구다. 둘 다 다른 패키지에 의존하지 않는다.

## 프런트엔드와 기반

`avocet-abi`와 `avocet-rust-source`는 모듈이 `crate` 하나뿐이라 그림이 없다.

### avocet-diag

```mermaid
flowchart TB
    n_crate["crate (avocet-diag)"]
    n_ai_json["ai_json"]
    n_code["code"]
    n_ffi_patches["ffi_patches"]
    n_kernel_patches["kernel_patches"]
    n_patches["patches"]
    n_span["span"]
    n_crate --> n_ai_json & n_code & n_ffi_patches & n_kernel_patches & n_patches & n_span
    n_ai_json --> n_code
    n_code --> n_ai_json
    n_ffi_patches --> n_ai_json & n_code & n_span
    n_kernel_patches --> n_ai_json & n_code & n_span
    n_patches --> n_ai_json & n_code & n_span
    n_span --> n_ai_json
```

### avocet-lexer

```mermaid
flowchart TB
    n_crate["crate (avocet-lexer)"]
    n_token["token"]
    n_crate --> n_token
```

### avocet-parser

```mermaid
flowchart TB
    n_crate["crate (avocet-parser)"]
    n_ast["ast"]
    n_attributes["attributes"]
    n_fmt["fmt"]
    n_parser["parser"]
    n_crate --> n_ast & n_fmt & n_parser
    n_fmt --> n_crate & n_ast & n_attributes
    n_parser --> n_ast
```

`attributes`는 `fmt`와 다른 패키지가 쓴다.

### avocet-ffi

```mermaid
flowchart TB
    n_crate["crate (avocet-ffi)"]
    n_cabi["cabi"]
    n_cheader["cheader"]
    n_pystub["pystub"]
    n_query["query"]
    n_resource["resource"]
    n_dlpack["dlpack"]
    n_crate --> n_cabi & n_cheader & n_pystub & n_query & n_resource
    n_cabi --> n_cheader
    n_query --> n_cheader & n_pystub & n_resource
```

`dlpack`은 이 패키지 안에서 쓰는 모듈이 없다.

### avocet-pkg

```mermaid
flowchart TB
    n_crate["crate (avocet-pkg)"]
    n_native["native"]
    n_crate --> n_native
    n_native --> n_crate
```

### avocet-hir

```mermaid
flowchart TB
    n_attributes["attributes"]
    n_const_eval["const_eval"]
    n_exhaustiveness["exhaustiveness"]
    n_hir["hir"]
    n_incremental["incremental"]
    n_index["index"]
    n_infer["infer"]
    n_lower["lower"]
    n_modules["modules"]
    n_stdlib["stdlib"]
    n_ty["ty"]
    n_value_eq["value_eq"]
    n_value_layout["value_layout"]
    n_const_eval --> n_hir & n_ty
    n_exhaustiveness --> n_hir & n_infer & n_ty
    n_hir --> n_attributes & n_ty & n_value_eq
    n_incremental --> n_hir & n_modules
    n_index --> n_attributes & n_hir & n_ty
    n_infer --> n_ty
    n_lower --> n_attributes & n_const_eval & n_exhaustiveness & n_hir & n_infer & n_modules & n_stdlib & n_ty & n_value_eq & n_value_layout
    n_modules --> n_attributes & n_const_eval & n_hir & n_ty
    n_value_eq --> n_hir & n_ty
    n_value_layout --> n_hir & n_ty
```

`lower`는 하위 모듈 8개를 묶은 것이다. `crate`는 그리지 않았다. `lower`의 내부는 다음과 같다.

```mermaid
flowchart TB
    n_lower["lower"]
    n_lower_async_calls["lower::async_calls"]
    n_lower_contract_calls["lower::contract_calls"]
    n_lower_core_methods["lower::core_methods"]
    n_lower_ffi["lower::ffi"]
    n_lower_public_api["lower::public_api"]
    n_lower_py["lower::py"]
    n_lower_std_json["lower::std_json"]
    n_lower_std_sys["lower::std_sys"]
    n_lower_std_tensor["lower::std_tensor"]
    n_lower --> n_lower_async_calls & n_lower_contract_calls & n_lower_core_methods & n_lower_ffi & n_lower_public_api & n_lower_py & n_lower_std_json & n_lower_std_sys & n_lower_std_tensor
    n_lower_core_methods --> n_lower_std_sys & n_lower_std_tensor
    n_lower_ffi --> n_lower_py
    n_lower_py --> n_lower_ffi
    n_lower_std_sys --> n_lower_core_methods & n_lower_std_json & n_lower_std_tensor
    n_lower_std_tensor --> n_lower_core_methods & n_lower_py
```

하위 모듈은 모두 부모인 `lower`를 쓰므로 그 화살표는 생략했다.

## 중간 표현

### avocet-mir

```mermaid
flowchart TB
    subgraph n_g_표현["표현"]
        n_mir["mir"]
        n_cfg["cfg"]
        n_cfg_locals["cfg_locals"]
        n_control_flow["control_flow"]
        n_dominators["dominators"]
        n_liveness["liveness"]
        n_cross_module["cross_module"]
        n_project_types["project_types"]
    end
    subgraph n_g_구성_변환["구성·변환"]
        n_cfg_builder["cfg_builder"]
        n_merge_bounds["merge_bounds"]
        n_contracts["contracts"]
        n_inline["inline"]
        n_async_lower["async_lower"]
        n_monomorph["monomorph"]
        n_value_eq_glue["value_eq_glue"]
        n_task_outline["task_outline"]
    end
    subgraph n_g_안전성_검사["안전성 검사"]
        n_mvs["mvs"]
        n_aliasing["aliasing"]
        n_escape["escape"]
        n_ffi_safety["ffi_safety"]
        n_kernel_safety["kernel_safety"]
        n_par_kernel["par_kernel"]
        n_scoped_storage["scoped_storage"]
    end
    subgraph n_g_소유권_해제["소유권·해제"]
        n_perceus["perceus"]
        n_uniqueness["uniqueness"]
        n_fbip["fbip"]
        n_promote["promote"]
        n_release_plan["release_plan"]
        n_map_value["map_value"]
    end
    subgraph n_g_소비_인터페이스["소비 인터페이스"]
        n_codegen_support["codegen_support"]
        n_large_functions["large_functions"]
        n_incremental["incremental"]
    end
    n_cfg --> n_cfg_locals & n_control_flow & n_perceus
    n_cfg_locals --> n_cfg
    n_cfg_builder --> n_cfg & n_contracts & n_ffi_safety & n_merge_bounds & n_perceus & n_promote & n_value_eq_glue
    n_codegen_support --> n_cfg & n_kernel_safety & n_par_kernel & n_release_plan
    n_contracts --> n_cross_module & n_perceus
    n_control_flow --> n_dominators
    n_dominators --> n_control_flow
    n_escape --> n_cfg & n_liveness & n_perceus & n_uniqueness
    n_fbip --> n_cfg & n_perceus & n_uniqueness
    n_ffi_safety --> n_release_plan
    n_inline --> n_cfg_builder & n_ffi_safety & n_perceus
    n_kernel_safety --> n_par_kernel
    n_large_functions --> n_cfg & n_contracts
    n_liveness --> n_control_flow
    n_map_value --> n_release_plan
    n_merge_bounds --> n_cfg & n_control_flow
    n_mir --> n_async_lower & n_cfg & n_contracts & n_inline & n_promote
    n_monomorph --> n_contracts & n_cross_module
    n_mvs --> n_aliasing & n_cfg_builder & n_contracts & n_inline
    n_par_kernel --> n_ffi_safety & n_kernel_safety & n_promote
    n_perceus --> n_cfg & n_contracts & n_cross_module & n_liveness & n_uniqueness
    n_promote --> n_cfg & n_perceus
    n_release_plan --> n_map_value
    n_scoped_storage --> n_ffi_safety & n_release_plan
    n_task_outline --> n_async_lower & n_cfg & n_kernel_safety & n_promote
    n_uniqueness --> n_cfg & n_contracts
    n_value_eq_glue --> n_cfg & n_cfg_builder & n_ffi_safety & n_monomorph
```

`cfg_builder`는 하위 모듈 3개를, `escape`는 하위 모듈 `live_vars`를 묶은 것이다. 대부분의 모듈이 쓰는 `mir`로 가는 화살표와 `crate`는 생략했다. 화살표가 없는 `incremental`과 `project_types`는 `mir`만 쓴다.

```mermaid
flowchart LR
    n_cfg_builder["cfg_builder"]
    n_cfg_builder_evaluation_order["cfg_builder::evaluation_order"]
    n_cfg_builder_json["cfg_builder::json"]
    n_cfg_builder_string_for["cfg_builder::string_for"]
    n_cfg_builder --> n_cfg_builder_evaluation_order & n_cfg_builder_json & n_cfg_builder_string_for
    n_cfg_builder_json --> n_cfg_builder
    n_cfg_builder_string_for --> n_cfg_builder
```

## 백엔드

### avocet-codegen-cranelift

모듈 40개를 역할로 묶은 전체 관계다.

```mermaid
flowchart TB
    n_진입점_빌드["<b>진입점·빌드</b><br/>crate, jit<br/>jit::symbols, jit::far_module<br/>aot, linker<br/>incremental, object_cache"]
    n_준비_메타데이터["<b>준비·메타데이터</b><br/>prepare, meta<br/>support::project"]
    n_CFG_하강["<b>CFG 하강</b><br/>cfg, cfg::calls<br/>cfg::fbip, cfg::insts<br/>cfg::places, cfg::prepare<br/>cfg::rvalues, cfg::slots<br/>cfg::state"]
    n_연산_하강["<b>연산 하강</b><br/>checked_ops, map_ops<br/>value_ops"]
    n_지원["<b>지원</b><br/>support, support::c_abi<br/>support::contracts, support::core<br/>support::cow, support::ffi<br/>support::json, support::ownership<br/>support::par, support::py<br/>support::sys, support::task<br/>support::unused_loads, support::values"]
    n_런타임_심볼_상수["<b>런타임 심볼·상수</b><br/>runtime, runtime_abi<br/>strings"]
    n_진입점_빌드 --> n_준비_메타데이터 & n_CFG_하강 & n_연산_하강 & n_지원 & n_런타임_심볼_상수
    n_준비_메타데이터 --> n_진입점_빌드 & n_CFG_하강 & n_지원
    n_CFG_하강 --> n_준비_메타데이터 & n_연산_하강 & n_지원 & n_런타임_심볼_상수
    n_연산_하강 --> n_준비_메타데이터 & n_지원 & n_런타임_심볼_상수
    n_지원 --> n_준비_메타데이터 & n_CFG_하강 & n_연산_하강 & n_런타임_심볼_상수
```

진입점, 빌드, 준비 단계의 모듈 관계다. `cfg`는 하위 모듈을 묶은 것이다.

```mermaid
flowchart TB
    n_crate["crate (avocet-codegen-cranelift)"]
    n_aot["aot"]
    n_cfg["cfg"]
    n_incremental["incremental"]
    n_jit["jit"]
    n_jit_far_module["jit::far_module"]
    n_jit_symbols["jit::symbols"]
    n_linker["linker"]
    n_meta["meta"]
    n_object_cache["object_cache"]
    n_prepare["prepare"]
    n_support_project["support::project"]
    n_crate --> n_aot & n_incremental & n_jit & n_linker & n_meta & n_prepare & n_support_project
    n_aot --> n_cfg & n_meta & n_object_cache & n_prepare & n_support_project
    n_cfg --> n_meta
    n_incremental --> n_aot
    n_jit --> n_crate & n_cfg & n_jit_far_module & n_jit_symbols & n_meta & n_prepare & n_support_project
    n_linker --> n_aot & n_meta & n_object_cache & n_prepare & n_support_project
    n_meta --> n_support_project
    n_prepare --> n_support_project
    n_support_project --> n_cfg & n_linker & n_meta & n_prepare
```

CFG 하강 안의 관계다.

```mermaid
flowchart TB
    n_cfg["cfg"]
    n_cfg_calls["cfg::calls"]
    n_cfg_fbip["cfg::fbip"]
    n_cfg_insts["cfg::insts"]
    n_cfg_places["cfg::places"]
    n_cfg_prepare["cfg::prepare"]
    n_cfg_rvalues["cfg::rvalues"]
    n_cfg_slots["cfg::slots"]
    n_cfg_state["cfg::state"]
    n_cfg --> n_cfg_fbip & n_cfg_insts & n_cfg_prepare & n_cfg_state
    n_cfg_calls --> n_cfg_places & n_cfg_state
    n_cfg_insts --> n_cfg_calls & n_cfg_fbip & n_cfg_places & n_cfg_rvalues & n_cfg_state
    n_cfg_places --> n_cfg_slots & n_cfg_state
    n_cfg_prepare --> n_cfg_state
    n_cfg_rvalues --> n_cfg_calls & n_cfg_fbip & n_cfg_places & n_cfg_state
    n_cfg_slots --> n_cfg_insts & n_cfg_state
    n_cfg_state --> n_cfg_places & n_cfg_slots
```

연산 하강과 지원 모듈의 관계다. 대부분이 쓰는 `value_ops`, `runtime`, `runtime_abi`, `strings`로 가는 화살표는 생략했다.

```mermaid
flowchart TB
    n_checked_ops["checked_ops"]
    n_map_ops["map_ops"]
    n_runtime["runtime"]
    n_runtime_abi["runtime_abi"]
    n_strings["strings"]
    n_support["support"]
    n_support_c_abi["support::c_abi"]
    n_support_contracts["support::contracts"]
    n_support_core["support::core"]
    n_support_cow["support::cow"]
    n_support_ffi["support::ffi"]
    n_support_json["support::json"]
    n_support_ownership["support::ownership"]
    n_support_par["support::par"]
    n_support_py["support::py"]
    n_support_sys["support::sys"]
    n_support_task["support::task"]
    n_support_unused_loads["support::unused_loads"]
    n_support_values["support::values"]
    n_value_ops["value_ops"]
    n_map_ops --> n_support_ffi & n_support_ownership & n_support_values
    n_support_contracts --> n_checked_ops
    n_support_cow --> n_checked_ops & n_support_ownership
    n_support_ffi --> n_support_c_abi
    n_support_json --> n_support_values
    n_support_ownership --> n_support_core & n_support_cow & n_support_ffi & n_support_json & n_support_py & n_support_task & n_support_values
    n_support_par --> n_checked_ops
    n_support_py --> n_support_ownership
    n_support_sys --> n_support_ownership
    n_support_task --> n_support_ownership
```

### avocet-codegen-mlir

```mermaid
flowchart TB
    n_bounds_flow["bounds_flow"]
    n_contract_opt["contract_opt"]
    n_control_flow["control_flow"]
    n_dialect["dialect"]
    n_fat_binary["fat_binary"]
    n_gpu_nvptx["gpu_nvptx"]
    n_gpu_outline["gpu_outline"]
    n_gpu_spirv["gpu_spirv"]
    n_hot_opt["hot_opt"]
    n_linalg_vector_lower["linalg_vector_lower"]
    n_llvm_lower["llvm_lower"]
    n_lower["lower"]
    n_native_release["native_release"]
    n_noalias["noalias"]
    n_scf_memref_lower["scf_memref_lower"]
    n_target["target"]
    n_verifier["verifier"]
    n_wasm_canonical["wasm_canonical"]
    n_wasm_emit["wasm_emit"]
    n_wasm_link["wasm_link"]
    n_wasm_lower["wasm_lower"]
    n_wasm_runtime["wasm_runtime"]
    n_wasm_system["wasm_system"]
    n_wit["wit"]
    n_bounds_flow --> n_contract_opt & n_control_flow
    n_contract_opt --> n_bounds_flow & n_control_flow
    n_fat_binary --> n_gpu_outline & n_lower
    n_gpu_nvptx --> n_gpu_outline
    n_gpu_spirv --> n_gpu_nvptx & n_gpu_outline
    n_linalg_vector_lower --> n_noalias
    n_llvm_lower --> n_hot_opt & n_lower & n_noalias
    n_lower --> n_hot_opt & n_llvm_lower
    n_native_release --> n_bounds_flow & n_contract_opt & n_hot_opt & n_llvm_lower & n_lower & n_scf_memref_lower & n_verifier
    n_scf_memref_lower --> n_control_flow
    n_target --> n_linalg_vector_lower
    n_verifier --> n_control_flow
    n_wasm_canonical --> n_wasm_emit & n_wasm_runtime
    n_wasm_emit --> n_llvm_lower & n_verifier & n_wasm_canonical & n_wasm_runtime & n_wasm_system & n_wit
    n_wasm_link --> n_lower & n_wasm_emit
    n_wasm_lower --> n_llvm_lower & n_wit
    n_wasm_runtime --> n_wasm_emit
```

`lower`는 하위 모듈을 묶은 것이다. 대부분의 모듈이 쓰는 `dialect`로 가는 화살표와 `crate`는 생략했다.

`lower` 안의 관계는 한 방향이다. 다른 경로로 이미 이어지는 화살표와, 기반 항목을 제공하는 부모 `lower`로 가는 화살표는 생략했다. 테스트 전용인 `lower::baseline`은 뺐다. 허용하는 의존의 전체 표는 [`lower.rs` 구조 개선 계획](../refactoring/mlir-lower-structure.md#35-의존과-가변-상태의-규칙)에 있고 `tools/lowering-baseline.py deps`가 검사한다.

```mermaid
flowchart TB
    n_lower_aggregates["aggregates"]
    n_lower_calls["calls"]
    n_lower_checked_ops["checked_ops"]
    n_lower_coerce["coerce"]
    n_lower_collection_calls["collection_calls"]
    n_lower_consts["consts"]
    n_lower_contracts["contracts"]
    n_lower_descriptors["descriptors"]
    n_lower_ffi["ffi"]
    n_lower_insts["insts"]
    n_lower_layout["layout"]
    n_lower_native_par["native_par"]
    n_lower_par_kernel["par_kernel"]
    n_lower_places["places"]
    n_lower_promote["promote"]
    n_lower_py["py"]
    n_lower_runtime_calls["runtime_calls"]
    n_lower_rvalues["rvalues"]
    n_lower_slots["slots"]
    n_lower_terminators["terminators"]
    n_lower_aggregates --> n_lower_places
    n_lower_calls --> n_lower_collection_calls & n_lower_ffi & n_lower_native_par & n_lower_py & n_lower_runtime_calls
    n_lower_checked_ops --> n_lower_coerce & n_lower_layout
    n_lower_collection_calls --> n_lower_places
    n_lower_contracts --> n_lower_checked_ops & n_lower_places
    n_lower_ffi --> n_lower_places
    n_lower_insts --> n_lower_contracts & n_lower_promote & n_lower_rvalues
    n_lower_layout --> n_lower_descriptors
    n_lower_native_par --> n_lower_checked_ops & n_lower_par_kernel
    n_lower_par_kernel --> n_lower_places
    n_lower_places --> n_lower_coerce & n_lower_consts & n_lower_layout & n_lower_slots
    n_lower_promote --> n_lower_runtime_calls
    n_lower_py --> n_lower_places
    n_lower_runtime_calls --> n_lower_checked_ops & n_lower_places
    n_lower_rvalues --> n_lower_aggregates & n_lower_calls
    n_lower_terminators --> n_lower_places
```

## 런타임

### avocet-rt

```mermaid
flowchart TB
    n_alloc["alloc"]
    n_aot["aot"]
    n_arena["arena"]
    n_callback["callback"]
    n_collections["collections"]
    n_core["core"]
    n_db["db"]
    n_deferred["deferred"]
    n_header["header"]
    n_json["json"]
    n_net["net"]
    n_pin["pin"]
    n_process["process"]
    n_promote["promote"]
    n_python["python"]
    n_simd["simd"]
    n_sys["sys"]
    n_task["task"]
    n_tensor["tensor"]
    n_values["values"]
    n_alloc --> n_deferred & n_header & n_pin
    n_aot --> n_core & n_deferred & n_pin & n_promote & n_python & n_simd & n_task & n_values
    n_arena --> n_deferred & n_values
    n_callback --> n_aot & n_values
    n_collections --> n_deferred & n_header & n_pin & n_values
    n_core --> n_arena & n_callback & n_db & n_json & n_net & n_process & n_promote & n_python & n_sys & n_task & n_tensor & n_values
    n_db --> n_core & n_net & n_sys & n_task
    n_deferred --> n_header & n_pin
    n_json --> n_values
    n_net --> n_core & n_json & n_sys & n_task
    n_pin --> n_deferred & n_header
    n_process --> n_net & n_sys & n_task
    n_promote --> n_header
    n_python --> n_pin & n_promote & n_tensor
    n_sys --> n_core & n_task
    n_tensor --> n_core & n_net & n_python & n_sys
    n_values --> n_deferred & n_header & n_pin & n_python
```

`db`, `net`, `sys`, `tensor`, `python`은 하위 모듈을 묶은 것이다. 대부분의 모듈이 쓰는 `alloc`과 `collections`로 가는 화살표와 `crate`는 생략했다. 묶은 모듈의 내부는 다음과 같다.

```mermaid
flowchart LR
    n_db["db"]
    n_db_driver["db::driver"]
    n_db_driver_postgres["db::driver::postgres"]
    n_db_driver_sqlite["db::driver::sqlite"]
    n_net["net"]
    n_net_http["net::http"]
    n_net_tls["net::tls"]
    n_python["python"]
    n_python_dlpack_bridge["python::dlpack_bridge"]
    n_sys["sys"]
    n_sys_media["sys::media"]
    n_sys_media_shared["sys::media::shared"]
    n_sys_stdin["sys::stdin"]
    n_tensor["tensor"]
    n_tensor_math["tensor::math"]
    n_db --> n_db_driver
    n_db_driver --> n_db & n_db_driver_postgres & n_db_driver_sqlite
    n_db_driver_postgres --> n_db & n_db_driver
    n_db_driver_sqlite --> n_db & n_db_driver
    n_net --> n_net_http & n_net_tls
    n_net_http --> n_net & n_net_tls
    n_net_tls --> n_net
    n_python --> n_python_dlpack_bridge
    n_python_dlpack_bridge --> n_python
    n_sys --> n_sys_stdin
    n_sys_media --> n_sys & n_sys_media_shared
    n_tensor --> n_tensor_math
    n_tensor_math --> n_tensor
```

### avocet-hal

```mermaid
flowchart TB
    n_crate["crate (avocet-hal)"]
    n_buffer["buffer"]
    n_cuda["cuda"]
    n_dispatch["dispatch"]
    n_interop["interop"]
    n_interop_compute["interop::compute"]
    n_metal["metal"]
    n_probe["probe"]
    n_trace["trace"]
    n_vtable["vtable"]
    n_vulkan["vulkan"]
    n_crate --> n_buffer & n_dispatch & n_probe & n_vtable
    n_buffer --> n_dispatch
    n_cuda --> n_buffer & n_dispatch & n_probe
    n_dispatch --> n_crate & n_buffer & n_cuda & n_metal & n_probe & n_trace & n_vulkan
    n_interop --> n_buffer & n_cuda & n_dispatch & n_interop_compute
    n_interop_compute --> n_buffer & n_cuda & n_dispatch & n_interop
    n_metal --> n_buffer & n_dispatch & n_probe
    n_probe --> n_vulkan
    n_trace --> n_dispatch & n_probe
    n_vtable --> n_probe
    n_vulkan --> n_buffer & n_dispatch & n_probe
```

### avocet-wasi

```mermaid
flowchart TB
    n_crate["crate (avocet-wasi)"]
    n_media["media"]
    n_stdin["stdin"]
    n_crate --> n_media & n_stdin
```

`media`와 `stdin`은 `avocet-rt`의 소스 파일을 함께 쓴다.

## 도구

### avocet-cli

```mermaid
flowchart TB
    n_crate["crate (avocet-cli)"]
    n_docgen["docgen"]
    n_profile["profile"]
    n_siblings["siblings"]
    n_test_isolation["test_isolation"]
    n_workspace_modules["workspace_modules"]
    n_crate --> n_docgen & n_profile & n_siblings & n_test_isolation & n_workspace_modules
    n_siblings --> n_crate
    n_workspace_modules --> n_crate
```

### avocet-lsp

```mermaid
flowchart TB
    n_crate["crate (avocet-lsp)"]
    n_features["features"]
    n_protocol["protocol"]
    n_server["server"]
    n_crate --> n_protocol & n_server
    n_features --> n_protocol
    n_server --> n_features & n_protocol
```

### avocet-mcp

```mermaid
flowchart TB
    n_crate["crate (avocet-mcp)"]
    n_db["db"]
    n_guardrails["guardrails"]
    n_hal_profile["hal_profile"]
    n_http["http"]
    n_patch["patch"]
    n_server["server"]
    n_crate --> n_http & n_server
    n_http --> n_server
    n_server --> n_crate & n_db & n_guardrails & n_hal_profile & n_http & n_patch
```

## Related Documents

- [시스템 전체 구조](system-overview.md): 패키지의 책임과 의존 규칙
- [컴파일러 구조](compiler.md): 단계별 데이터 흐름
- [런타임 구조](runtime.md): 런타임의 책임과 링크 방식
- [Rust 모듈 목록](../refactoring/module-list.md): 모듈별 소스 파일

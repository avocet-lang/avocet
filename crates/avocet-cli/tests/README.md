# CLI 종단 간 테스트

배포하는 `avocet` 실행 파일로 프로그램을 검사, 빌드, 실행하는 테스트다. 작성 규칙과 전체 실행 방법은 [테스트 전략](../../../docs/quality/testing-strategy.md)에 있다.

## 파일 이름

파일 이름은 `<분류>_<확인하는 기능>_e2e.rs`다. 분류는 다음 중 하나다.

| 분류 | 확인하는 것 |
| --- | --- |
| `async` | async 함수의 상태 기계, 태스크 범위, 취소, 시간 제한 |
| `benchmark` | 벤치마크 프로그램의 결과와 속도 상한 |
| `cli` | `avocet` 명령(`check`, `build`, `fmt`, `doc`)과 LSP·MCP 서버, VS Code 확장 |
| `collections` | `Map`의 값 타입, 순회, 갱신, 소유권 |
| `compute` | `std.par`, 텐서, GPU 백엔드와 fat binary |
| `ffi` | C·Python 호출, 콜백, 네이티브 라이브러리 의존성 |
| `language` | 함수 값, 제네릭, 계약, 동등성, 기본값, 대입, 값 의미론 |
| `llvm` | Release 빌드의 LLVM·MLIR 로어링과 Debug와의 결과 일치 |
| `memory` | 힙 값의 저장 배치, 참조 횟수, 해제, `ffi.pin`, `Pool`/`Id` |
| `numerics` | 정수 경계, 오버플로, 시프트, 숫자 변환 |
| `packages` | 워크스페이스, 의존성, 모듈, 라이브러리 패키지, 빌드 캐시, 레지스트리 |
| `release` | 릴리스 게이트와 4개 타깃 교차 컴파일 |
| `stdlib` | 표준 라이브러리 모듈과 API 계약 검증 범위 |
| `wasm` | `wasm32-wasip2` 컴포넌트와 WIT |

- 이름에 주차, 마일스톤, 이슈 번호를 쓰지 않는다.
- 여러 분류에 해당하면 실패했을 때 고칠 기능을 기준으로 고른다.
- 이 폴더에 바로 둔다. Cargo는 하위 폴더의 테스트를 스스로 찾지 않는다. [`support`](support/mod.rs)는 여러 테스트가 함께 쓰는 도우미이며 테스트가 없다.
- CI에서도 실행할 테스트는 [`nextest.toml`](../../../.config/nextest.toml)의 `ci` 프로필에 추가한다.

분류 하나만 실행할 수 있다.

```sh
cargo nextest run -p avocet-cli -E "binary(/^memory_/)"
```

테스트 함수의 이름은 이전 보고서와 비교하는 기준이므로 바꾸지 않는다. 오래 걸리는 테스트를 나눌 때는 원래 함수를 남기고, 떼어 낸 함수의 이름은 `<원래 이름>_<사례>`로 한다.

## 이전 이름

2026-12-27에 다음 파일의 이름을 바꿨다. 이보다 오래된 보고서와 문서에 적힌 명령은 이전 이름을 쓴다.

| 이전 이름 | 현재 파일 |
| --- | --- |
| `aot_cli_e2e` | [`cli_aot_e2e`](cli_aot_e2e.rs) |
| `attributes_cli_e2e` | [`cli_attributes_e2e`](cli_attributes_e2e.rs) |
| `attributes_inline_semantics_e2e` | [`language_attributes_inline_semantics_e2e`](language_attributes_inline_semantics_e2e.rs) |
| `beta1_release_qa_e2e` | [`release_version_and_workspace_e2e`](release_version_and_workspace_e2e.rs) |
| `beta2_release_qa_e2e` | [`release_editor_servers_and_vsix_e2e`](release_editor_servers_and_vsix_e2e.rs) |
| `beta3_release_qa_e2e` | [`release_ffi_and_gpu_e2e`](release_ffi_and_gpu_e2e.rs) |
| `beta4_release_qa_e2e` | [`release_recipes_e2e`](release_recipes_e2e.rs) |
| `check_target_e2e` | [`cli_check_target_e2e`](cli_check_target_e2e.rs) |
| `compound_assignment_order_e2e` | [`language_compound_assignment_order_e2e`](language_compound_assignment_order_e2e.rs) |
| `compound_shift_count_e2e` | [`numerics_compound_shift_count_e2e`](numerics_compound_shift_count_e2e.rs) |
| `contract_clause_calls_e2e` | [`language_contract_clause_calls_e2e`](language_contract_clause_calls_e2e.rs) |
| `contract_conditions_e2e` | [`language_contract_conditions_e2e`](language_contract_conditions_e2e.rs) |
| `cor6_integer_e2e` | [`numerics_integer_boundary_matrix_e2e`](numerics_integer_boundary_matrix_e2e.rs) |
| `cpu_benchmarks_e2e` | [`benchmark_cpu_e2e`](benchmark_cpu_e2e.rs) |
| `cross_compile_4targets_e2e` | [`release_cross_compile_4targets_e2e`](release_cross_compile_4targets_e2e.rs) |
| `duration_div_e2e` | [`stdlib_duration_div_e2e`](stdlib_duration_div_e2e.rs) |
| `element_compound_e2e` | [`language_element_compound_assignment_e2e`](language_element_compound_assignment_e2e.rs) |
| `fat_binary_e2e` | [`compute_fat_binary_e2e`](compute_fat_binary_e2e.rs) |
| `field_index_list_write_e2e` | [`language_field_index_list_write_e2e`](language_field_index_list_write_e2e.rs) |
| `fmt_cli_e2e` | [`cli_fmt_e2e`](cli_fmt_e2e.rs) |
| `fused_dot_e2e` | [`compute_fused_dot_e2e`](compute_fused_dot_e2e.rs) |
| `impl_method_ownership_e2e` | [`memory_impl_method_ownership_e2e`](memory_impl_method_ownership_e2e.rs) |
| `imported_const_e2e` | [`language_imported_const_e2e`](language_imported_const_e2e.rs) |
| `inline_borrowed_rc_e2e` | [`memory_inline_borrowed_rc_e2e`](memory_inline_borrowed_rc_e2e.rs) |
| `lang6_llvm_eq_e2e` | [`language_structural_equality_llvm_e2e`](language_structural_equality_llvm_e2e.rs) |
| `lang6_scalar_variant_eq_e2e` | [`language_scalar_and_variant_equality_e2e`](language_scalar_and_variant_equality_e2e.rs) |
| `lang6_value_eq_functions_e2e` | [`language_generated_equality_functions_e2e`](language_generated_equality_functions_e2e.rs) |
| `library_package_build_e2e` | [`packages_library_build_e2e`](packages_library_build_e2e.rs) |
| `llvm_ffi_addr_of_e2e` | [`ffi_llvm_addr_of_e2e`](ffi_llvm_addr_of_e2e.rs) |
| `llvm_python_ffi_e2e` | [`ffi_llvm_python_e2e`](ffi_llvm_python_e2e.rs) |
| `llvm_std_par_e2e` | [`compute_llvm_std_par_e2e`](compute_llvm_std_par_e2e.rs) |
| `loop_stack_branch_reads_e2e` | [`memory_loop_stack_branch_reads_e2e`](memory_loop_stack_branch_reads_e2e.rs) |
| `lsp_cli_e2e` | [`cli_lsp_e2e`](cli_lsp_e2e.rs) |
| `map_borrowed_iteration_e2e` | [`collections_map_borrowed_iteration_e2e`](collections_map_borrowed_iteration_e2e.rs) |
| `map_cow_trivial_e2e` | [`collections_map_cow_trivial_e2e`](collections_map_cow_trivial_e2e.rs) |
| `map_entry_update_order_e2e` | [`collections_map_entry_update_order_e2e`](collections_map_entry_update_order_e2e.rs) |
| `map_matrix_e2e` | [`collections_map_matrix_e2e`](collections_map_matrix_e2e.rs) |
| `map_ownership_e2e` | [`collections_map_ownership_e2e`](collections_map_ownership_e2e.rs) |
| `mcp_stdio_e2e` | [`cli_mcp_stdio_e2e`](cli_mcp_stdio_e2e.rs) |
| `mlir_cli_e2e` | [`llvm_mlir_cli_e2e`](llvm_mlir_cli_e2e.rs) |
| `multiword_boxes_closures_e2e` | [`memory_multiword_boxes_closures_e2e`](memory_multiword_boxes_closures_e2e.rs) |
| `mutable_place_arguments_e2e` | [`language_mutable_place_arguments_e2e`](language_mutable_place_arguments_e2e.rs) |
| `mvs_value_semantics_e2e` | [`language_mvs_value_semantics_e2e`](language_mvs_value_semantics_e2e.rs) |
| `native_map_values_e2e` | [`collections_native_map_values_e2e`](collections_native_map_values_e2e.rs) |
| `numeric_w5_e2e` | [`numerics_shift_and_clamp_traps_e2e`](numerics_shift_and_clamp_traps_e2e.rs) |
| `object_cache_cli_e2e` | [`packages_object_cache_e2e`](packages_object_cache_e2e.rs) |
| `old_contracts_e2e` | [`language_contract_old_values_e2e`](language_contract_old_values_e2e.rs) |
| `optional_depth_equality_e2e` | [`language_optional_depth_equality_e2e`](language_optional_depth_equality_e2e.rs) |
| `optional_time_values_e2e` | [`memory_optional_time_values_e2e`](memory_optional_time_values_e2e.rs) |
| `pinned_release_e2e` | [`memory_pinned_release_e2e`](memory_pinned_release_e2e.rs) |
| `pkg_workspace_e2e` | [`packages_workspace_e2e`](packages_workspace_e2e.rs) |
| `pool_id_layout_e2e` | [`memory_pool_id_layout_e2e`](memory_pool_id_layout_e2e.rs) |
| `private_signature_e2e` | [`language_private_signature_e2e`](language_private_signature_e2e.rs) |
| `release_build_e2e` | [`llvm_release_build_e2e`](llvm_release_build_e2e.rs) |
| `release_plan_e2e` | [`memory_release_plan_e2e`](memory_release_plan_e2e.rs) |
| `remediation_r1_e2e` | [`language_ui_fixtures_and_native_values_e2e`](language_ui_fixtures_and_native_values_e2e.rs) |
| `remediation_r2_e2e` | [`memory_heap_value_release_e2e`](memory_heap_value_release_e2e.rs) |
| `remediation_r3_e2e` | [`async_frames_and_timeouts_e2e`](async_frames_and_timeouts_e2e.rs) |
| `remediation_r3_e2e` | [`numerics_sized_integer_overflow_e2e`](numerics_sized_integer_overflow_e2e.rs) |
| `remediation_r3_e2e` | [`language_generic_records_and_native_programs_e2e`](language_generic_records_and_native_programs_e2e.rs) |
| `remediation_r3_modules_e2e` | [`packages_modules_and_imported_invariants_e2e`](packages_modules_and_imported_invariants_e2e.rs) |
| `remediation_r4_e2e` | [`async_task_scope_cancellation_e2e`](async_task_scope_cancellation_e2e.rs) |
| `restore_revision_indexed_assignment_e2e` | [`language_indexed_record_assignment_e2e`](language_indexed_record_assignment_e2e.rs) |
| `simd_benchmarks_e2e` | [`benchmark_simd_e2e`](benchmark_simd_e2e.rs) |
| `spec_code_blocks_e2e` | [`language_spec_code_blocks_e2e`](language_spec_code_blocks_e2e.rs) |
| `std_core_arena_e2e` | [`stdlib_core_arena_e2e`](stdlib_core_arena_e2e.rs) |
| `std_db_e2e` | [`stdlib_db_e2e`](stdlib_db_e2e.rs) |
| `std_fs_time_e2e` | [`stdlib_fs_time_e2e`](stdlib_fs_time_e2e.rs) |
| `std_json_e2e` | [`stdlib_json_e2e`](stdlib_json_e2e.rs) |
| `std_math_sqrt_e2e` | [`stdlib_math_sqrt_e2e`](stdlib_math_sqrt_e2e.rs) |
| `std_net_http_e2e` | [`stdlib_net_http_e2e`](stdlib_net_http_e2e.rs) |
| `std_process_e2e` | [`stdlib_process_e2e`](stdlib_process_e2e.rs) |
| `storage_matrix_e2e` | [`memory_storage_matrix_e2e`](memory_storage_matrix_e2e.rs) |
| `typed_numeric_conversion_e2e` | [`numerics_typed_numeric_conversion_e2e`](numerics_typed_numeric_conversion_e2e.rs) |
| `vscode_extension_qa` | [`cli_vscode_extension_e2e`](cli_vscode_extension_e2e.rs) |
| `week59_values_e2e` | [`memory_ffi_and_closure_snapshots_e2e`](memory_ffi_and_closure_snapshots_e2e.rs) |
| `week66_tensor_e2e` | [`compute_tensor_backends_e2e`](compute_tensor_backends_e2e.rs) |
| `week69_docs_registry_e2e` | [`packages_docs_registry_and_build_cache_e2e`](packages_docs_registry_and_build_cache_e2e.rs) |
| `week73_stdin_e2e` | [`stdlib_stdin_e2e`](stdlib_stdin_e2e.rs) |
| `week74_process_e2e` | [`stdlib_subprocess_e2e`](stdlib_subprocess_e2e.rs) |
| `week85_check_build_parity_e2e` | [`cli_check_build_parity_e2e`](cli_check_build_parity_e2e.rs) |
| `week86_declaration_defaults_e2e` | [`language_declaration_defaults_e2e`](language_declaration_defaults_e2e.rs) |
| `week87_function_values_e2e` | [`language_function_values_e2e`](language_function_values_e2e.rs) |
| `week88_function_storage_e2e` | [`language_function_value_storage_e2e`](language_function_value_storage_e2e.rs) |
| `week89_generic_inference_e2e` | [`language_generic_inference_e2e`](language_generic_inference_e2e.rs) |
| `week90_native_deps_e2e` | [`ffi_native_dependencies_e2e`](ffi_native_dependencies_e2e.rs) |
| `week91_ffi_data_e2e` | [`ffi_lists_and_structs_e2e`](ffi_lists_and_structs_e2e.rs) |
| `week92_ffi_callbacks_e2e` | [`ffi_callbacks_e2e`](ffi_callbacks_e2e.rs) |
| `week93_llvm_values_e2e` | [`llvm_values_and_traps_e2e`](llvm_values_and_traps_e2e.rs) |
| `week94_llvm_workspace_e2e` | [`llvm_workspace_records_e2e`](llvm_workspace_records_e2e.rs) |
| `week95_llvm_closures_ffi_e2e` | [`llvm_closures_and_c_calls_e2e`](llvm_closures_and_c_calls_e2e.rs) |
| `week96_llvm_c_structs_e2e` | [`llvm_c_structs_e2e`](llvm_c_structs_e2e.rs) |
| `week97_llvm_pools_maps_e2e` | [`llvm_pools_and_maps_e2e`](llvm_pools_and_maps_e2e.rs) |
| `wit_foreign_types_e2e` | [`wasm_wit_foreign_types_e2e`](wasm_wit_foreign_types_e2e.rs) |
| `zip_map_lengths_e2e` | [`compute_zip_map_lengths_e2e`](compute_zip_map_lengths_e2e.rs) |

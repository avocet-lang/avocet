# 로컬 테스트 결과

`python tools/run-local-tests.py`가 만든 파일이다. 직접 고치지 않는다.

- **날짜:** 2026-12-27
- **기준 커밋:** 5e5c602
- **환경:** Windows 11 AMD64, 8 threads, rustc 1.100.1 (20ddd0171 2026-11-25), cargo-nextest 0.9.154 (9849ad241 2026-12-14), wasmtime 51.0.2 (64d947f7a 2026-12-17), Vulkan NVIDIA GeForce RTX 3080 Ti
- **소스 지문:** `e9ddd0373725d0b7d11fc61080c5598fa930a4636595fbf130137165977f12e4`

| 검사 | 통과 | 실패 | 건너뜀 | 시간(초) |
| --- | ---: | ---: | ---: | ---: |
| functional | 1528 | 2 | 1 | 580.0 |
| prototype-parity | 2 | 0 | 0 | 0.4 |
| speed | 21 | 0 | 0 | 121.6 |

## 실패

- `avocet-cli::release_ffi_and_gpu_e2e release6_artifacts_and_served_spec_are_synced`
- `avocet-cli::release_recipes_e2e release7_artifacts_are_synced`

## 도구가 없어 건너뛴 검사

- `avocet-cli::stdlib_db_e2e postgres_register_user_when_configured`

## 속도 측정

```text
[avocet-cli::benchmark_cpu_e2e numeric_loop::timing_against_c_o3_and_rust_o3]
  === numeric_loop (median of 5 runs; startup: release=9.36ms, Cranelift=9.51ms, C=6.77ms, Rust=7.73ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  numeric_loop   |      53.07 |      51.37 |      43.70 |      44.60 |     102.0%  (backend=LLVM, rs_net=50.18, out=2399999909)

[avocet-cli::benchmark_cpu_e2e parser_scan::timing_against_c_o3_and_rust_o3]
  === parser_scan (median of 5 runs; startup: release=9.25ms, Cranelift=8.88ms, C=7.21ms, Rust=7.40ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  parser_scan    |      34.13 |      26.29 |      24.88 |      19.08 |      76.7%  (backend=LLVM, rs_net=20.83, out=3752465280)

[avocet-cli::benchmark_cpu_e2e sort_bench::timing_against_c_o3_and_rust_o3]
  === sort_bench (median of 5 runs; startup: release=9.00ms, Cranelift=8.97ms, C=7.26ms, Rust=7.43ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  sort_bench     |      50.50 |      45.93 |      41.51 |      38.67 |      93.2%  (backend=LLVM, rs_net=49.44, out=3218632609)

[avocet-cli::benchmark_cpu_e2e tree_update::timing_against_c_o3_and_rust_o3]
  === tree_update (median of 5 runs; startup: release=9.19ms, Cranelift=9.65ms, C=7.19ms, Rust=7.58ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  tree_update    |      86.38 |      65.93 |      77.19 |      58.74 |      76.1%  (backend=LLVM, rs_net=58.94, out=199999997)

[avocet-cli::benchmark_simd_e2e dot_reduce::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=9.64ms, C=Some(6.9385)ms
  dot_reduce: LLVM calls avocet_par_dot_f64 (llvm-fns=2/2)
    dot_reduce  : avo_raw=279.56ms (net=269.91ms, 17.78 GB/s) | c_simd_raw=257.60ms (net=250.66ms, 19.15 GB/s) | parity= 92.9% | checksum=866

[avocet-cli::benchmark_simd_e2e scale_add::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=9.01ms, C=Some(7.2482)ms
  scale_add: LLVM calls avocet_par_scale_add_f64 (llvm-fns=3/3)
    scale_add   : avo_raw=107.87ms (net= 98.86ms,  8.09 GB/s) | c_simd_raw= 81.57ms (net= 74.32ms, 10.76 GB/s) | parity= 75.2% | checksum=6804

[avocet-cli::release_editor_servers_and_vsix_e2e beta2_mcp_and_lsp_latency_regression_10k]
  === Week 40 MCP/LSP 10k-Line Regression (10598 lines, 25 modules, 167 KB source) ===
    MCP: warm=164.32ms | query_symbol_median=0.027ms (first=8.355ms) | slice_context_median=0.002ms (first=0.022ms) | inc_edit_median=7.400ms
    LSP: didChange_median=6.500ms | hover_median=2.239ms

[avocet-cli::stdlib_core_arena_e2e arena_graph_benchmark_wall_time]
  arena_graph 120x120 grid, 20 BFS rounds, median of 5: debug 59.7 ms, release 55.2 ms

[avocet-codegen-cranelift tests::executes_bank_ok_natively_under_50ms]
  bank_ok.avo JIT execution: 0.000 ms (limit 50 ms)

[avocet-codegen-cranelift::incremental_10k_bench incremental_10k_line_project_single_function_edit_under_100ms]
  [BENCH 10K INCREMENTAL] lines=10079 modules=20 funcs=440 | cold=1404.09ms | noop=0.05ms | single-fn-edit=9.21ms (fe=6.49ms, cg=2.70ms, reparsed=1, hir=1, mir=1, recompiled=1, cached=439)

[avocet-mcp::ai_self_healing_bench_30 ai_self_healing_30_tasks_average_latency_under_10ms]
  === Week 36 AI Self-Healing Benchmark (30 Coding Tasks, 1st Measurement) ===
  Task  | Category             | Loops | Result | Lat (ms) | Notes
  --------------------------------------------------------------------------------
  T01   | ForbiddenSyntax      |     2 | PASS   |     9.29 | E1010 semicolons
  T02   | ForbiddenSyntax      |     2 | PASS   |     0.34 | E1012 &&/||/!
  T03   | ForbiddenSyntax      |     1 | PASS   |     0.51 | E1013 null->none
  T04   | ForbiddenSyntax      |     1 | PASS   |     0.32 | E1016 &mut->mut
  T05   | ForbiddenSyntax      |     1 | PASS   |     0.89 | E1011 ::->.
  T06   | MvsSafety            |     1 | PASS   |     0.52 | E2042 let->let mut
  T07   | MvsSafety            |     1 | FAIL   |     0.49 | E2042 param->mut param
  T08   | MvsSafety            |     1 | PASS   |     0.35 | E2042 arg->let mut
  T10   | MvsSafety            |     1 | PASS   |     1.15 | E2042 mut self receiver
  T09   | MvsSafety            |     1 | PASS   |     0.43 | E2041 aliasing conflict span
  T11   | StaticTyping         |     1 | PASS   |     0.36 | E4001 explicit f64()
  T12   | StaticTyping         |     1 | PASS   |     0.52 | E4001 propagate ?
  T13   | StaticTyping         |     1 | PASS   |     0.43 | E4001 wrap Ok(...)
  T14   | StaticTyping         |     1 | PASS   |     0.40 | E4001 option unwrap ?
  T15   | StaticTyping         |     2 | PASS   |     0.31 | E4001 3x cast/?/Ok combo
  T16   | ExhaustiveMatch      |     1 | PASS   |     0.57 | E4012 unit enum arm
  T17   | ExhaustiveMatch      |     1 | PASS   |     0.38 | E4012 multi-variant enum
  T18   | ExhaustiveMatch      |     1 | PASS   |     0.37 | E4012 Result<T, Enum>
  T19   | ExhaustiveMatch      |     1 | PASS   |     0.46 | E4012 Option missing none
  T20   | ExhaustiveMatch      |     1 | PASS   |     0.40 | E4012 bool missing false
  T21   | ContractsAndCombos   |     2 | PASS   |     0.30 | E1010 + E2042 + contracts
  T22   | ContractsAndCombos   |     1 | PASS   |     1.63 | E3012 precondition trap
  T23   | ContractsAndCombos   |     1 | PASS   |     1.37 | E3013 postcondition trap
  T24   | ContractsAndCombos   |     1 | PASS   |     1.19 | struct invariant violation
  T25   | ContractsAndCombos   |     2 | PASS   |     0.31 | 4-error syntax+MVS combo
  T26   | GuardrailsAndContext |     1 | PASS   |     0.47 | W9001 deleted requires
  T27   | GuardrailsAndContext |     1 | PASS   |     0.47 | W9001 weakened bound
  T28   | GuardrailsAndContext |     1 | PASS   |     0.44 | W9001 deleted invariant
  T29   | GuardrailsAndContext |     1 | PASS   |     4.52 | query_symbol+slice_context
  T30   | GuardrailsAndContext |     2 | PASS   |     0.83 | repeat escalation guardrail
  --------------------------------------------------------------------------------
  Total: 29/30 (96.7%) healed/guarded within <=2 loops (1-loop: 23/30) | avg=1.00ms | max=9.29ms

[avocet-mcp::mcp_symbol_and_slice_tests large_project_10k_lines_query_and_slice_under_10ms]
  [MCP WEEK 33 BENCH] lines=10222 modules=25 | check=2.56ms | query_symbol=0.05ms | slice_context=0.08ms (tokens=400/400) | post_edit_slice=1.91ms
  [MCP W7] 10k incremental avocet_check p50 wall=2.56ms server=2.56ms

[avocet-rt::rt_arena_locality_bench arena_traversal_vs_pointer_chasing]
  arena locality benchmark (N = 32768, median of 5, ns/node)
    arena_sweep        0.68
    arena_in_order     2.06
    arena_linked      10.75
    box_in_order       3.06
    box_scattered      9.90
    speedup: in-order 1.48x, sweep vs box_in_order 4.48x, random links 0.92x

[avocet-rt::rt_map_storage_tests measure_1m_memory_and_inline8_vs_inline16_throughput]
  === 0.1.5-w4 S3 Release Measurement (n=1000000) ===
  Inline8  (16B entry): cap=1835008, live=35651712B (35.65 B/entry), insert=91.61ns, get=124.12ns, copy=12.59ms, drop=2.17ms
  Inline16 (24B entry): cap=1835008, live=52428928B (52.43 B/entry), insert=103.95ns, get=126.75ns, copy=16.42ms, drop=3.12ms
  String 20B (100k):    get=89.27ns (allocs=0), borrowed=92.89ns (allocs=0), contains=59.92ns (allocs=0)

[avocet-rt::rt_map_storage_tests measure_perf5_memory_and_alloc_breakdown]
  AVOCET_PERF5_MEMORY_JSON {"entry_sizes":{"scalar_zst":8,"scalar_inline8":16,"scalar_inline16":24,"scalar_indirect":16,"string_zst":16,"string_inline8":24,"string_inline16":32,"string_indirect":24},"workloads":{"i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":2228240,"total_live_bytes":2228352,"total_bytes_per_entry":22.28},"i64_1m":{"policy":"Inline8","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":35651600,"total_live_bytes":35651712,"total_bytes_per_entry":35.65},"id16_100k":{"policy":"Inline16","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":3276928,"total_bytes_per_entry":32.77},"id16_1m":{"policy":"Inline16","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":52428816,"total_live_bytes":52428928,"total_bytes_per_entry":52.43},"unit_100k":{"policy":"ZeroSized","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":8,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":1179664,"total_live_bytes":1179776,"total_bytes_per_entry":11.80},"indirect32_100k":{"policy":"Indirect","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":100016,"bucket_live_bytes":5428240,"total_live_bytes":5428352,"total_bytes_per_entry":54.28},"str20_i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":200001,"avocet_live_bytes":4900112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":8176928,"total_bytes_per_entry":81.77,"lookup_get_allocs":0,"lookup_contains_allocs":0,"lookup_remove_allocs":0}}}

[avocet-rt::rt_perceus_profile_tests profile_deferred_drop_1m_and_frame_budget]
  [PROFILE DEFERRED] 1M_nodes=32.87ms | 10k_budget_256: slices=40, max_slice=62us

[avocet-rt::rt_perceus_profile_tests profile_fbip_reuse_vs_naive_alloc_free_100k]
  [PROFILE FBIP 100k] fbip=332us (allocs=1, reuse_hits=100000) vs naive=10585us (allocs=100001)

[avocet-rt::rt_perceus_profile_tests profile_thread_local_vs_shared_atomic_rc_200k]
  [PROFILE RC 200k] thread_local=695us vs shared_atomic=3237us

[avocet-rt::rt_task_scope_tests cancelled_sibling_wakes_under_250ms]
  sibling cancelled after 15 ms: 26 ms

[avocet-rt::rt_task_scope_tests fetch_pair_of_35ms_tasks_finishes_before_serial_time]
  two concurrent 35 ms tasks: 42 ms

[avocet-rt::rt_task_scope_tests task_timeout_of_30ms_aborts_under_250ms]
  task with a 30 ms timeout: 35 ms

```

## 가장 오래 걸린 테스트

| 테스트 | 시간(초) |
| --- | ---: |
| `avocet-cli::packages_workspace_e2e multi_package_workspace_test_build_and_release_e2e_native_executables` | 14.4 |
| `avocet-cli::packages_workspace_e2e package_submodule_exports_resolve_and_link_in_each_native_profile` | 14.2 |
| `avocet-cli::language_ui_fixtures_and_native_values_e2e checked_ui_fixtures_execute_inline_tests_3_of_4_second_half` | 13.3 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_1` | 12.6 |
| `avocet-cli::ffi_callbacks_e2e elm_acceptance_example_updates_its_model_from_c_events` | 12.6 |
| `avocet-cli::ffi_native_dependencies_e2e native_workspace_build_cache_tracks_headers_and_libraries` | 11.8 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_2` | 11.4 |
| `avocet-codegen-cranelift::incremental_10k_bench incremental_10k_line_project_recompiles_only_the_edited_function` | 11.3 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_7` | 10.8 |
| `avocet-cli::cli_check_build_parity_e2e checked_ui_fixtures_compile_in_debug_and_release` | 10.6 |
| `avocet-cli::memory_heap_value_release_e2e native_loop_releases_heap_values_and_preserves_results` | 10.3 |
| `avocet-cli::ffi_native_dependencies_e2e an_application_uses_a_wrapped_c_library_without_flags_in_built_executables` | 10.2 |
| `avocet-cli::cli_check_build_parity_e2e checked_ui_fixtures_compile_in_debug_and_release_for_release` | 10.2 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_5` | 10.1 |
| `avocet-cli::wasm_cli_e2e map_values_match_native` | 9.9 |
| `avocet-cli::llvm_release_build_e2e release_uses_llvm_for_runtime_calls_and_matches_debug_and_fallback` | 9.8 |
| `avocet-cli::language_ui_fixtures_and_native_values_e2e checked_ui_fixtures_execute_inline_tests_1_of_4` | 9.8 |
| `avocet-cli::ffi_callbacks_e2e callbacks_agree_on_every_path` | 9.7 |
| `avocet-cli::language_contract_old_values_e2e old_contracts_jit_contract_traps` | 9.7 |
| `avocet-cli::packages_workspace_e2e git_dependency_resolution_lock_test_and_build_e2e` | 9.7 |

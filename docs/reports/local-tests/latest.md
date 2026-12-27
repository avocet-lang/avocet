# 로컬 테스트 결과

`python tools/run-local-tests.py`가 만든 파일이다. 직접 고치지 않는다.

- **날짜:** 2026-12-27
- **기준 커밋:** 03b187c
- **환경:** Windows 11 AMD64, 8 threads, rustc 1.100.1 (20ddd0171 2026-11-25), cargo-nextest 0.9.154 (9849ad241 2026-12-14), wasmtime 51.0.2 (64d947f7a 2026-12-17), Vulkan NVIDIA GeForce RTX 3080 Ti
- **소스 지문:** `60bdf774de482013694567a31e0211dfec912c7b987d07679cdc848a394a5a35`

| 검사 | 통과 | 실패 | 건너뜀 | 시간(초) |
| --- | ---: | ---: | ---: | ---: |
| functional | 1499 | 0 | 1 | 1550.6 |
| prototype-parity | 2 | 0 | 0 | 0.4 |
| speed | 21 | 0 | 0 | 268.6 |

## 도구가 없어 건너뛴 검사

- `avocet-cli::stdlib_db_e2e postgres_register_user_when_configured`

## 속도 측정

```text
[avocet-cli::benchmark_cpu_e2e numeric_loop::timing_against_c_o3_and_rust_o3]
  === numeric_loop (median of 5 runs; startup: release=9.21ms, Cranelift=10.01ms, C=7.34ms, Rust=7.81ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  numeric_loop   |      52.89 |      51.33 |      43.68 |      43.99 |     100.7%  (backend=LLVM, rs_net=41.54, out=2399999909)

[avocet-cli::benchmark_cpu_e2e parser_scan::timing_against_c_o3_and_rust_o3]
  === parser_scan (median of 5 runs; startup: release=9.04ms, Cranelift=10.72ms, C=7.00ms, Rust=8.25ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  parser_scan    |      31.19 |      26.58 |      22.15 |      19.58 |      88.4%  (backend=LLVM, rs_net=19.78, out=3752465280)

[avocet-cli::benchmark_cpu_e2e sort_bench::timing_against_c_o3_and_rust_o3]
  === sort_bench (median of 5 runs; startup: release=9.98ms, Cranelift=9.84ms, C=7.49ms, Rust=7.53ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  sort_bench     |      49.62 |      45.89 |      39.64 |      38.40 |      96.9%  (backend=LLVM, rs_net=46.75, out=3218632609)

[avocet-cli::benchmark_cpu_e2e tree_update::timing_against_c_o3_and_rust_o3]
  === tree_update (median of 5 runs; startup: release=9.02ms, Cranelift=9.52ms, C=7.11ms, Rust=7.92ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  tree_update    |      87.66 |      66.44 |      78.64 |      59.32 |      75.4%  (backend=LLVM, rs_net=58.51, out=199999997)

[avocet-cli::benchmark_simd_e2e dot_reduce::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=8.93ms, C=Some(7.4477)ms
  dot_reduce: LLVM calls avocet_par_dot_f64 (llvm-fns=2/2)
    dot_reduce  : avo_raw=320.13ms (net=311.20ms, 15.42 GB/s) | c_simd_raw=360.75ms (net=353.30ms, 13.59 GB/s) | parity=113.5% | checksum=866

[avocet-cli::benchmark_simd_e2e scale_add::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=9.38ms, C=Some(7.061)ms
  scale_add: LLVM calls avocet_par_scale_add_f64 (llvm-fns=3/3)
    scale_add   : avo_raw=108.23ms (net= 98.85ms,  8.09 GB/s) | c_simd_raw= 91.89ms (net= 84.83ms,  9.43 GB/s) | parity= 85.8% | checksum=6804

[avocet-cli::release_editor_servers_and_vsix_e2e beta2_mcp_and_lsp_latency_regression_10k]
  === Week 40 MCP/LSP 10k-Line Regression (10598 lines, 25 modules, 167 KB source) ===
    MCP: warm=161.89ms | query_symbol_median=0.027ms (first=8.224ms) | slice_context_median=0.002ms (first=0.021ms) | inc_edit_median=6.925ms
    LSP: didChange_median=6.493ms | hover_median=2.240ms

[avocet-cli::stdlib_core_arena_e2e arena_graph_benchmark_wall_time]
  arena_graph 120x120 grid, 20 BFS rounds, median of 5: debug 59.3 ms, release 58.1 ms

[avocet-codegen-cranelift tests::executes_bank_ok_natively_under_50ms]
  bank_ok.avo JIT execution: 0.000 ms (limit 50 ms)

[avocet-codegen-cranelift::incremental_10k_bench incremental_10k_line_project_single_function_edit_under_100ms]
  [BENCH 10K INCREMENTAL] lines=10079 modules=20 funcs=440 | cold=1292.78ms | noop=0.05ms | single-fn-edit=7.44ms (fe=4.53ms, cg=2.90ms, reparsed=1, hir=1, mir=1, recompiled=1, cached=439)

[avocet-mcp::ai_self_healing_bench_30 ai_self_healing_30_tasks_average_latency_under_10ms]
  === Week 36 AI Self-Healing Benchmark (30 Coding Tasks, 1st Measurement) ===
  Task  | Category             | Loops | Result | Lat (ms) | Notes
  --------------------------------------------------------------------------------
  T01   | ForbiddenSyntax      |     2 | PASS   |     0.71 | E1010 semicolons
  T02   | ForbiddenSyntax      |     2 | PASS   |     0.32 | E1012 &&/||/!
  T03   | ForbiddenSyntax      |     1 | PASS   |     0.32 | E1013 null->none
  T04   | ForbiddenSyntax      |     1 | PASS   |     0.30 | E1016 &mut->mut
  T05   | ForbiddenSyntax      |     1 | PASS   |     0.36 | E1011 ::->.
  T06   | MvsSafety            |     1 | PASS   |     0.34 | E2042 let->let mut
  T07   | MvsSafety            |     1 | FAIL   |     0.39 | E2042 param->mut param
  T08   | MvsSafety            |     1 | PASS   |     0.36 | E2042 arg->let mut
  T10   | MvsSafety            |     1 | PASS   |     0.51 | E2042 mut self receiver
  T09   | MvsSafety            |     1 | PASS   |     0.45 | E2041 aliasing conflict span
  T11   | StaticTyping         |     1 | PASS   |     0.35 | E4001 explicit f64()
  T12   | StaticTyping         |     1 | PASS   |     0.38 | E4001 propagate ?
  T13   | StaticTyping         |     1 | PASS   |     0.34 | E4001 wrap Ok(...)
  T14   | StaticTyping         |     1 | PASS   |     0.37 | E4001 option unwrap ?
  T15   | StaticTyping         |     2 | PASS   |     0.31 | E4001 3x cast/?/Ok combo
  T16   | ExhaustiveMatch      |     1 | PASS   |     0.38 | E4012 unit enum arm
  T17   | ExhaustiveMatch      |     1 | PASS   |     0.38 | E4012 multi-variant enum
  T18   | ExhaustiveMatch      |     1 | PASS   |     0.38 | E4012 Result<T, Enum>
  T19   | ExhaustiveMatch      |     1 | PASS   |     0.35 | E4012 Option missing none
  T20   | ExhaustiveMatch      |     1 | PASS   |     0.33 | E4012 bool missing false
  T21   | ContractsAndCombos   |     2 | PASS   |     0.29 | E1010 + E2042 + contracts
  T22   | ContractsAndCombos   |     1 | PASS   |     1.67 | E3012 precondition trap
  T23   | ContractsAndCombos   |     1 | PASS   |     1.56 | E3013 postcondition trap
  T24   | ContractsAndCombos   |     1 | PASS   |     1.24 | struct invariant violation
  T25   | ContractsAndCombos   |     2 | PASS   |     0.27 | 4-error syntax+MVS combo
  T26   | GuardrailsAndContext |     1 | PASS   |     0.41 | W9001 deleted requires
  T27   | GuardrailsAndContext |     1 | PASS   |     0.45 | W9001 weakened bound
  T28   | GuardrailsAndContext |     1 | PASS   |     0.50 | W9001 deleted invariant
  T29   | GuardrailsAndContext |     1 | PASS   |     1.74 | query_symbol+slice_context
  T30   | GuardrailsAndContext |     2 | PASS   |     0.65 | repeat escalation guardrail
  --------------------------------------------------------------------------------
  Total: 29/30 (96.7%) healed/guarded within <=2 loops (1-loop: 23/30) | avg=0.55ms | max=1.74ms

[avocet-mcp::mcp_symbol_and_slice_tests large_project_10k_lines_query_and_slice_under_10ms]
  [MCP WEEK 33 BENCH] lines=10222 modules=25 | check=2.58ms | query_symbol=0.06ms | slice_context=0.08ms (tokens=400/400) | post_edit_slice=1.64ms
  [MCP W7] 10k incremental avocet_check p50 wall=2.58ms server=2.57ms

[avocet-rt::rt_arena_locality_bench arena_traversal_vs_pointer_chasing]
  arena locality benchmark (N = 32768, median of 5, ns/node)
    arena_sweep        0.72
    arena_in_order     2.11
    arena_linked      11.16
    box_in_order       3.26
    box_scattered     10.31
    speedup: in-order 1.55x, sweep vs box_in_order 4.51x, random links 0.92x

[avocet-rt::rt_map_storage_tests measure_1m_memory_and_inline8_vs_inline16_throughput]
  === 0.1.5-w4 S3 Release Measurement (n=1000000) ===
  Inline8  (16B entry): cap=1835008, live=35651712B (35.65 B/entry), insert=94.60ns, get=128.57ns, copy=11.73ms, drop=2.51ms
  Inline16 (24B entry): cap=1835008, live=52428928B (52.43 B/entry), insert=109.54ns, get=133.06ns, copy=17.52ms, drop=3.81ms
  String 20B (100k):    get=85.74ns (allocs=0), borrowed=99.20ns (allocs=0), contains=69.84ns (allocs=0)

[avocet-rt::rt_map_storage_tests measure_perf5_memory_and_alloc_breakdown]
  AVOCET_PERF5_MEMORY_JSON {"entry_sizes":{"scalar_zst":8,"scalar_inline8":16,"scalar_inline16":24,"scalar_indirect":16,"string_zst":16,"string_inline8":24,"string_inline16":32,"string_indirect":24},"workloads":{"i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":2228240,"total_live_bytes":2228352,"total_bytes_per_entry":22.28},"i64_1m":{"policy":"Inline8","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":35651600,"total_live_bytes":35651712,"total_bytes_per_entry":35.65},"id16_100k":{"policy":"Inline16","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":3276928,"total_bytes_per_entry":32.77},"id16_1m":{"policy":"Inline16","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":52428816,"total_live_bytes":52428928,"total_bytes_per_entry":52.43},"unit_100k":{"policy":"ZeroSized","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":8,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":1179664,"total_live_bytes":1179776,"total_bytes_per_entry":11.80},"indirect32_100k":{"policy":"Indirect","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":100016,"bucket_live_bytes":5428240,"total_live_bytes":5428352,"total_bytes_per_entry":54.28},"str20_i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":100001,"avocet_live_bytes":4900112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":8176928,"total_bytes_per_entry":81.77,"lookup_get_allocs":0,"lookup_contains_allocs":0,"lookup_remove_allocs":0}}}

[avocet-rt::rt_perceus_profile_tests profile_deferred_drop_1m_and_frame_budget]
  [PROFILE DEFERRED] 1M_nodes=33.03ms | 10k_budget_256: slices=40, max_slice=28us

[avocet-rt::rt_perceus_profile_tests profile_fbip_reuse_vs_naive_alloc_free_100k]
  [PROFILE FBIP 100k] fbip=333us (allocs=1, reuse_hits=100000) vs naive=10694us (allocs=100001)

[avocet-rt::rt_perceus_profile_tests profile_thread_local_vs_shared_atomic_rc_200k]
  [PROFILE RC 200k] thread_local=695us vs shared_atomic=3410us

[avocet-rt::rt_task_scope_tests cancelled_sibling_wakes_under_250ms]
  sibling cancelled after 15 ms: 20 ms

[avocet-rt::rt_task_scope_tests fetch_pair_of_35ms_tasks_finishes_before_serial_time]
  two concurrent 35 ms tasks: 39 ms

[avocet-rt::rt_task_scope_tests task_timeout_of_30ms_aborts_under_250ms]
  task with a 30 ms timeout: 33 ms

```

## 가장 오래 걸린 테스트

| 테스트 | 시간(초) |
| --- | ---: |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_1` | 39.7 |
| `avocet-cli::ffi_callbacks_e2e elm_acceptance_example_updates_its_model_from_c_events` | 37.7 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_2` | 33.2 |
| `avocet-cli::memory_heap_value_release_e2e std_collections_are_released` | 32.4 |
| `avocet-cli::memory_heap_value_release_e2e methods_and_invariant_records_are_released` | 31.9 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_5` | 31.1 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_6` | 30.7 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_4` | 29.9 |
| `avocet-cli::ffi_native_dependencies_e2e native_workspace_build_cache_tracks_headers_and_libraries` | 29.4 |
| `avocet-cli::llvm_release_build_e2e release_uses_llvm_for_runtime_calls_and_matches_debug_and_fallback` | 29.4 |
| `avocet-cli::language_contract_old_values_e2e old_contracts_jit_contract_traps` | 29.1 |
| `avocet-cli::memory_heap_value_release_e2e std_paths_and_times_are_released` | 28.4 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_7` | 27.9 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_3` | 26.9 |
| `avocet-cli::language_generic_records_and_native_programs_e2e generic_record_invariants_trap_on_construction_and_assignment` | 26.1 |
| `avocet-cli::memory_heap_value_release_e2e character_loops_and_checked_field_updates_are_released` | 25.9 |
| `avocet-cli::llvm_pools_and_maps_e2e fbip_keeps_values_read_by_receiver_methods_alive` | 25.4 |
| `avocet-cli::llvm_pools_and_maps_e2e missing_map_keys_trap_in_jit_debug_and_llvm` | 25.3 |
| `avocet-cli::llvm_pools_and_maps_e2e map_contracts_borrowed_projections_and_direct_time_compile_with_llvm` | 25.0 |
| `avocet-cli::language_generic_records_and_native_programs_e2e week51_programs_print_the_same_lines_in_debug_and_release` | 25.0 |

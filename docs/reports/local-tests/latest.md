# 로컬 테스트 결과

`python tools/run-local-tests.py`가 만든 파일이다. 직접 고치지 않는다.

- **날짜:** 2026-12-27
- **기준 커밋:** 6e596ee
- **환경:** Windows 11 AMD64, 8 threads, rustc 1.100.1 (20ddd0171 2026-11-25), cargo-nextest 0.9.154 (9849ad241 2026-12-14), wasmtime 51.0.2 (64d947f7a 2026-12-17), Vulkan NVIDIA GeForce RTX 3080 Ti
- **소스 지문:** `b946c58c41aa5d3b47b9f59246d86b9a8aa4b60b5dedfb9c95c21b3f48aa081d`

| 검사 | 통과 | 실패 | 건너뜀 | 시간(초) |
| --- | ---: | ---: | ---: | ---: |
| functional | 1488 | 0 | 1 | 519.6 |
| prototype-parity | 2 | 0 | 0 | 0.4 |
| speed | 21 | 0 | 0 | 45.5 |

## 도구가 없어 건너뛴 검사

- `avocet-cli::stdlib_db_e2e postgres_register_user_when_configured`

## 속도 측정

```text
[avocet-cli::benchmark_cpu_e2e numeric_loop::timing_against_c_o3_and_rust_o3]
  === numeric_loop (median of 5 runs; startup: release=9.15ms, Cranelift=9.06ms, C=7.13ms, Rust=7.65ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  numeric_loop   |      52.68 |      51.12 |      43.53 |      43.99 |     101.1%  (backend=LLVM, rs_net=41.25, out=2399999909)

[avocet-cli::benchmark_cpu_e2e parser_scan::timing_against_c_o3_and_rust_o3]
  === parser_scan (median of 5 runs; startup: release=9.01ms, Cranelift=8.74ms, C=6.85ms, Rust=7.51ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  parser_scan    |      31.38 |      26.25 |      22.37 |      19.41 |      86.8%  (backend=LLVM, rs_net=20.41, out=3752465280)

[avocet-cli::benchmark_cpu_e2e sort_bench::timing_against_c_o3_and_rust_o3]
  === sort_bench (median of 5 runs; startup: release=9.76ms, Cranelift=9.84ms, C=7.27ms, Rust=7.64ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  sort_bench     |      51.17 |      51.67 |      41.41 |      44.40 |     107.2%  (backend=LLVM, rs_net=49.25, out=3218632609)

[avocet-cli::benchmark_cpu_e2e tree_update::timing_against_c_o3_and_rust_o3]
  === tree_update (median of 5 runs; startup: release=9.38ms, Cranelift=9.36ms, C=7.51ms, Rust=7.69ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  tree_update    |      87.30 |      66.79 |      77.92 |      59.28 |      76.1%  (backend=LLVM, rs_net=59.16, out=199999997)

[avocet-cli::benchmark_simd_e2e dot_reduce::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=9.06ms, C=Some(6.7933)ms
  dot_reduce: LLVM calls avocet_par_dot_f64 (llvm-fns=2/2)
    dot_reduce  : avo_raw=281.08ms (net=272.02ms, 17.65 GB/s) | c_simd_raw=276.87ms (net=270.07ms, 17.77 GB/s) | parity= 99.3% | checksum=866

[avocet-cli::benchmark_simd_e2e scale_add::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=9.38ms, C=Some(7.5708)ms
  scale_add: LLVM calls avocet_par_scale_add_f64 (llvm-fns=3/3)
    scale_add   : avo_raw=121.83ms (net=112.45ms,  7.11 GB/s) | c_simd_raw= 92.28ms (net= 84.71ms,  9.44 GB/s) | parity= 75.3% | checksum=6804

[avocet-cli::release_editor_servers_and_vsix_e2e beta2_mcp_and_lsp_latency_regression_10k]
  === Week 40 MCP/LSP 10k-Line Regression (10598 lines, 25 modules, 167 KB source) ===
    MCP: warm=185.06ms | query_symbol_median=0.026ms (first=7.251ms) | slice_context_median=0.002ms (first=0.011ms) | inc_edit_median=7.246ms
    LSP: didChange_median=6.678ms | hover_median=2.291ms

[avocet-cli::stdlib_core_arena_e2e arena_graph_benchmark_wall_time]
  arena_graph 120x120 grid, 20 BFS rounds, median of 5: debug 71.5 ms, release 54.0 ms

[avocet-codegen-cranelift tests::executes_bank_ok_natively_under_50ms]
  bank_ok.avo JIT execution: 0.000 ms (limit 50 ms)

[avocet-codegen-cranelift::incremental_10k_bench incremental_10k_line_project_single_function_edit_under_100ms]
  [BENCH 10K INCREMENTAL] lines=10079 modules=20 funcs=440 | cold=1407.53ms | noop=0.06ms | single-fn-edit=8.57ms (fe=5.61ms, cg=2.95ms, reparsed=1, hir=1, mir=1, recompiled=1, cached=439)

[avocet-mcp::ai_self_healing_bench_30 ai_self_healing_30_tasks_average_latency_under_10ms]
  === Week 36 AI Self-Healing Benchmark (30 Coding Tasks, 1st Measurement) ===
  Task  | Category             | Loops | Result | Lat (ms) | Notes
  --------------------------------------------------------------------------------
  T01   | ForbiddenSyntax      |     2 | PASS   |     0.53 | E1010 semicolons
  T02   | ForbiddenSyntax      |     2 | PASS   |     0.32 | E1012 &&/||/!
  T03   | ForbiddenSyntax      |     1 | PASS   |     0.37 | E1013 null->none
  T04   | ForbiddenSyntax      |     1 | PASS   |     0.35 | E1016 &mut->mut
  T05   | ForbiddenSyntax      |     1 | PASS   |     0.41 | E1011 ::->.
  T06   | MvsSafety            |     1 | PASS   |     0.43 | E2042 let->let mut
  T07   | MvsSafety            |     1 | FAIL   |     0.44 | E2042 param->mut param
  T08   | MvsSafety            |     1 | PASS   |     0.34 | E2042 arg->let mut
  T10   | MvsSafety            |     1 | PASS   |     0.46 | E2042 mut self receiver
  T09   | MvsSafety            |     1 | PASS   |     0.45 | E2041 aliasing conflict span
  T11   | StaticTyping         |     1 | PASS   |     0.36 | E4001 explicit f64()
  T12   | StaticTyping         |     1 | PASS   |     0.42 | E4001 propagate ?
  T13   | StaticTyping         |     1 | PASS   |     0.44 | E4001 wrap Ok(...)
  T14   | StaticTyping         |     1 | PASS   |     0.44 | E4001 option unwrap ?
  T15   | StaticTyping         |     2 | PASS   |     0.34 | E4001 3x cast/?/Ok combo
  T16   | ExhaustiveMatch      |     1 | PASS   |     0.44 | E4012 unit enum arm
  T17   | ExhaustiveMatch      |     1 | PASS   |     0.40 | E4012 multi-variant enum
  T18   | ExhaustiveMatch      |     1 | PASS   |     0.39 | E4012 Result<T, Enum>
  T19   | ExhaustiveMatch      |     1 | PASS   |     0.42 | E4012 Option missing none
  T20   | ExhaustiveMatch      |     1 | PASS   |     0.41 | E4012 bool missing false
  T21   | ContractsAndCombos   |     2 | PASS   |     0.30 | E1010 + E2042 + contracts
  T22   | ContractsAndCombos   |     1 | PASS   |     1.31 | E3012 precondition trap
  T23   | ContractsAndCombos   |     1 | PASS   |     1.50 | E3013 postcondition trap
  T24   | ContractsAndCombos   |     1 | PASS   |     1.29 | struct invariant violation
  T25   | ContractsAndCombos   |     2 | PASS   |     0.29 | 4-error syntax+MVS combo
  T26   | GuardrailsAndContext |     1 | PASS   |     0.46 | W9001 deleted requires
  T27   | GuardrailsAndContext |     1 | PASS   |     0.45 | W9001 weakened bound
  T28   | GuardrailsAndContext |     1 | PASS   |     0.44 | W9001 deleted invariant
  T29   | GuardrailsAndContext |     1 | PASS   |     1.83 | query_symbol+slice_context
  T30   | GuardrailsAndContext |     2 | PASS   |     0.69 | repeat escalation guardrail
  --------------------------------------------------------------------------------
  Total: 29/30 (96.7%) healed/guarded within <=2 loops (1-loop: 23/30) | avg=0.56ms | max=1.83ms

[avocet-mcp::mcp_symbol_and_slice_tests large_project_10k_lines_query_and_slice_under_10ms]
  [MCP WEEK 33 BENCH] lines=10222 modules=25 | check=2.34ms | query_symbol=0.05ms | slice_context=0.07ms (tokens=400/400) | post_edit_slice=1.39ms
  [MCP W7] 10k incremental avocet_check p50 wall=2.34ms server=2.34ms

[avocet-rt::rt_arena_locality_bench arena_traversal_vs_pointer_chasing]
  arena locality benchmark (N = 32768, median of 5, ns/node)
    arena_sweep        0.72
    arena_in_order     2.08
    arena_linked      11.23
    box_in_order       3.00
    box_scattered     10.21
    speedup: in-order 1.45x, sweep vs box_in_order 4.17x, random links 0.91x

[avocet-rt::rt_map_storage_tests measure_1m_memory_and_inline8_vs_inline16_throughput]
  === 0.1.5-w4 S3 Release Measurement (n=1000000) ===
  Inline8  (16B entry): cap=1835008, live=35651712B (35.65 B/entry), insert=89.91ns, get=110.38ns, copy=12.43ms, drop=2.24ms
  Inline16 (24B entry): cap=1835008, live=52428928B (52.43 B/entry), insert=103.34ns, get=117.20ns, copy=17.70ms, drop=3.39ms
  String 20B (100k):    get=72.93ns (allocs=0), borrowed=86.44ns (allocs=0), contains=57.58ns (allocs=0)

[avocet-rt::rt_map_storage_tests measure_perf5_memory_and_alloc_breakdown]
  AVOCET_PERF5_MEMORY_JSON {"entry_sizes":{"scalar_zst":8,"scalar_inline8":16,"scalar_inline16":24,"scalar_indirect":16,"string_zst":16,"string_inline8":24,"string_inline16":32,"string_indirect":24},"workloads":{"i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":2228240,"total_live_bytes":2228352,"total_bytes_per_entry":22.28},"i64_1m":{"policy":"Inline8","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":35651600,"total_live_bytes":35651712,"total_bytes_per_entry":35.65},"id16_100k":{"policy":"Inline16","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":3276928,"total_bytes_per_entry":32.77},"id16_1m":{"policy":"Inline16","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":52428816,"total_live_bytes":52428928,"total_bytes_per_entry":52.43},"unit_100k":{"policy":"ZeroSized","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":8,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":1179664,"total_live_bytes":1179776,"total_bytes_per_entry":11.80},"indirect32_100k":{"policy":"Indirect","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":100016,"bucket_live_bytes":5428240,"total_live_bytes":5428352,"total_bytes_per_entry":54.28},"str20_i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":200001,"avocet_live_bytes":4900112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":8176928,"total_bytes_per_entry":81.77,"lookup_get_allocs":0,"lookup_contains_allocs":0,"lookup_remove_allocs":0}}}

[avocet-rt::rt_perceus_profile_tests profile_deferred_drop_1m_and_frame_budget]
  [PROFILE DEFERRED] 1M_nodes=32.50ms | 10k_budget_256: slices=40, max_slice=86us

[avocet-rt::rt_perceus_profile_tests profile_fbip_reuse_vs_naive_alloc_free_100k]
  [PROFILE FBIP 100k] fbip=333us (allocs=1, reuse_hits=100000) vs naive=10319us (allocs=100001)

[avocet-rt::rt_perceus_profile_tests profile_thread_local_vs_shared_atomic_rc_200k]
  [PROFILE RC 200k] thread_local=708us vs shared_atomic=3347us

[avocet-rt::rt_task_scope_tests cancelled_sibling_wakes_under_250ms]
  sibling cancelled after 15 ms: 18 ms

[avocet-rt::rt_task_scope_tests fetch_pair_of_35ms_tasks_finishes_before_serial_time]
  two concurrent 35 ms tasks: 50 ms

[avocet-rt::rt_task_scope_tests task_timeout_of_30ms_aborts_under_250ms]
  task with a 30 ms timeout: 34 ms

```

## 가장 오래 걸린 테스트

| 테스트 | 시간(초) |
| --- | ---: |
| `avocet-cli::packages_workspace_e2e package_submodule_exports_resolve_and_link_in_each_native_profile` | 13.7 |
| `avocet-cli::packages_workspace_e2e multi_package_workspace_test_build_and_release_e2e_native_executables` | 13.6 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_1` | 13.5 |
| `avocet-cli::language_ui_fixtures_and_native_values_e2e checked_ui_fixtures_execute_inline_tests_3_of_4_second_half` | 12.0 |
| `avocet-codegen-cranelift::incremental_10k_bench incremental_10k_line_project_recompiles_only_the_edited_function` | 11.7 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_3` | 11.4 |
| `avocet-cli::ffi_callbacks_e2e elm_acceptance_example_updates_its_model_from_c_events` | 11.2 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_2` | 11.0 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_7` | 10.8 |
| `avocet-cli::ffi_native_dependencies_e2e native_workspace_build_cache_tracks_headers_and_libraries` | 10.7 |
| `avocet-cli::memory_heap_value_release_e2e native_loop_releases_heap_values_and_preserves_results` | 10.2 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_6_second_half` | 10.1 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_5_second_half` | 9.8 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_5` | 9.8 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_4` | 9.5 |
| `avocet-cli::llvm_release_build_e2e release_uses_llvm_for_runtime_calls_and_matches_debug_and_fallback` | 9.4 |
| `avocet-cli::language_ui_fixtures_and_native_values_e2e checked_ui_fixtures_execute_inline_tests_1_of_4` | 9.3 |
| `avocet-cli::wasm_wit_foreign_types_e2e foreign_types_parity_and_component_canonical_abi` | 9.3 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_6` | 9.2 |
| `avocet-cli::language_contract_old_values_e2e old_contracts_jit_contract_traps` | 9.2 |

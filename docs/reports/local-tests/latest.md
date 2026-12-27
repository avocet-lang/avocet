# 로컬 테스트 결과

`python tools/run-local-tests.py`가 만든 파일이다. 직접 고치지 않는다.

- **날짜:** 2026-12-27
- **기준 커밋:** 3600c45
- **환경:** Windows 11 AMD64, 8 threads, rustc 1.100.1 (20ddd0171 2026-11-25), cargo-nextest 0.9.154 (9849ad241 2026-12-14), wasmtime 51.0.2 (64d947f7a 2026-12-17), Vulkan NVIDIA GeForce RTX 3080 Ti
- **소스 지문:** `e280c45ae7640d73bba57a576eeaf4a77cdb31366e2f73edbdc63b4c953dcab6`

| 검사 | 통과 | 실패 | 건너뜀 | 시간(초) |
| --- | ---: | ---: | ---: | ---: |
| functional | 1438 | 1 | 1 | 1567.3 |
| prototype-parity | 2 | 0 | 0 | 0.4 |
| speed | 21 | 0 | 0 | 218.1 |

## 실패

- `avocet-cli::week87_function_values_e2e u64_function_values_trap_consistently_and_cross_cranelift_llvm_boundary`

## 도구가 없어 건너뛴 검사

- `avocet-cli::std_db_e2e postgres_register_user_when_configured`

## 속도 측정

```text
[avocet-cli::beta2_release_qa_e2e beta2_mcp_and_lsp_latency_regression_10k]
  === Week 40 MCP/LSP 10k-Line Regression (10598 lines, 25 modules, 167 KB source) ===
    MCP: warm=153.44ms | query_symbol_median=0.027ms (first=7.645ms) | slice_context_median=0.002ms (first=0.024ms) | inc_edit_median=6.799ms
    LSP: didChange_median=6.283ms | hover_median=2.324ms

[avocet-cli::cpu_benchmarks_e2e numeric_loop::timing_against_c_o3_and_rust_o3]
  === numeric_loop (median of 5 runs; startup: release=9.78ms, Cranelift=9.23ms, C=7.10ms, Rust=7.42ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  numeric_loop   |      53.26 |      51.11 |      43.48 |      44.01 |     101.2%  (backend=LLVM, rs_net=41.68, out=2399999909)

[avocet-cli::cpu_benchmarks_e2e parser_scan::timing_against_c_o3_and_rust_o3]
  === parser_scan (median of 5 runs; startup: release=9.02ms, Cranelift=9.02ms, C=7.00ms, Rust=7.49ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  parser_scan    |      32.25 |      26.74 |      23.22 |      19.74 |      85.0%  (backend=LLVM, rs_net=20.78, out=3752465280)

[avocet-cli::cpu_benchmarks_e2e sort_bench::timing_against_c_o3_and_rust_o3]
  === sort_bench (median of 5 runs; startup: release=9.18ms, Cranelift=9.49ms, C=7.12ms, Rust=7.64ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  sort_bench     |      50.50 |      69.70 |      41.32 |      62.59 |     151.5%  (backend=LLVM, rs_net=57.34, out=3218632609)

[avocet-cli::cpu_benchmarks_e2e tree_update::timing_against_c_o3_and_rust_o3]
  === tree_update (median of 5 runs; startup: release=9.22ms, Cranelift=9.21ms, C=6.83ms, Rust=7.51ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  tree_update    |      86.87 |      66.68 |      77.65 |      59.85 |      77.1%  (backend=LLVM, rs_net=59.73, out=199999997)

[avocet-cli::simd_benchmarks_e2e dot_reduce::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=9.20ms, C=Some(7.1425)ms
  dot_reduce: LLVM calls avocet_par_dot_f64 (llvm-fns=2/2)
    dot_reduce  : avo_raw=297.41ms (net=288.20ms, 16.65 GB/s) | c_simd_raw=266.44ms (net=259.30ms, 18.51 GB/s) | parity= 90.0% | checksum=866

[avocet-cli::simd_benchmarks_e2e scale_add::throughput_against_manual_c_simd]
  SIMD process startup: Avocet=9.10ms, C=Some(7.1203)ms
  scale_add: LLVM calls avocet_par_scale_add_f64 (llvm-fns=3/3)
    scale_add   : avo_raw=100.84ms (net= 91.74ms,  8.72 GB/s) | c_simd_raw= 85.05ms (net= 77.93ms, 10.27 GB/s) | parity= 84.9% | checksum=6804

[avocet-cli::std_core_arena_e2e arena_graph_benchmark_wall_time]
  arena_graph 120x120 grid, 20 BFS rounds, median of 5: debug 59.8 ms, release 53.4 ms

[avocet-codegen-cranelift tests::executes_bank_ok_natively_under_50ms]
  bank_ok.avo JIT execution: 0.000 ms (limit 50 ms)

[avocet-codegen-cranelift::incremental_10k_bench incremental_10k_line_project_single_function_edit_under_100ms]
  [BENCH 10K INCREMENTAL] lines=10079 modules=20 funcs=440 | cold=1287.81ms | noop=0.05ms | single-fn-edit=7.72ms (fe=4.45ms, cg=3.26ms, reparsed=1, hir=1, mir=1, recompiled=1, cached=439)

[avocet-mcp::ai_self_healing_bench_30 ai_self_healing_30_tasks_average_latency_under_10ms]
  === Week 36 AI Self-Healing Benchmark (30 Coding Tasks, 1st Measurement) ===
  Task  | Category             | Loops | Result | Lat (ms) | Notes
  --------------------------------------------------------------------------------
  T01   | ForbiddenSyntax      |     2 | PASS   |     0.78 | E1010 semicolons
  T02   | ForbiddenSyntax      |     2 | PASS   |     0.37 | E1012 &&/||/!
  T03   | ForbiddenSyntax      |     1 | PASS   |     0.34 | E1013 null->none
  T04   | ForbiddenSyntax      |     1 | PASS   |     0.32 | E1016 &mut->mut
  T05   | ForbiddenSyntax      |     1 | PASS   |     0.38 | E1011 ::->.
  T06   | MvsSafety            |     1 | PASS   |     0.45 | E2042 let->let mut
  T07   | MvsSafety            |     1 | FAIL   |     0.66 | E2042 param->mut param
  T08   | MvsSafety            |     1 | PASS   |     0.38 | E2042 arg->let mut
  T10   | MvsSafety            |     1 | PASS   |     0.48 | E2042 mut self receiver
  T09   | MvsSafety            |     1 | PASS   |     0.52 | E2041 aliasing conflict span
  T11   | StaticTyping         |     1 | PASS   |     0.36 | E4001 explicit f64()
  T12   | StaticTyping         |     1 | PASS   |     0.41 | E4001 propagate ?
  T13   | StaticTyping         |     1 | PASS   |     0.39 | E4001 wrap Ok(...)
  T14   | StaticTyping         |     1 | PASS   |     0.44 | E4001 option unwrap ?
  T15   | StaticTyping         |     2 | PASS   |     0.35 | E4001 3x cast/?/Ok combo
  T16   | ExhaustiveMatch      |     1 | PASS   |     0.38 | E4012 unit enum arm
  T17   | ExhaustiveMatch      |     1 | PASS   |     0.40 | E4012 multi-variant enum
  T18   | ExhaustiveMatch      |     1 | PASS   |     0.38 | E4012 Result<T, Enum>
  T19   | ExhaustiveMatch      |     1 | PASS   |     0.36 | E4012 Option missing none
  T20   | ExhaustiveMatch      |     1 | PASS   |     0.34 | E4012 bool missing false
  T21   | ContractsAndCombos   |     2 | PASS   |     0.34 | E1010 + E2042 + contracts
  T22   | ContractsAndCombos   |     1 | PASS   |     1.59 | E3012 precondition trap
  T23   | ContractsAndCombos   |     1 | PASS   |     1.44 | E3013 postcondition trap
  T24   | ContractsAndCombos   |     1 | PASS   |     1.23 | struct invariant violation
  T25   | ContractsAndCombos   |     2 | PASS   |     0.29 | 4-error syntax+MVS combo
  T26   | GuardrailsAndContext |     1 | PASS   |     0.52 | W9001 deleted requires
  T27   | GuardrailsAndContext |     1 | PASS   |     0.54 | W9001 weakened bound
  T28   | GuardrailsAndContext |     1 | PASS   |     0.62 | W9001 deleted invariant
  T29   | GuardrailsAndContext |     1 | PASS   |     1.75 | query_symbol+slice_context
  T30   | GuardrailsAndContext |     2 | PASS   |     0.72 | repeat escalation guardrail
  --------------------------------------------------------------------------------
  Total: 29/30 (96.7%) healed/guarded within <=2 loops (1-loop: 23/30) | avg=0.58ms | max=1.75ms

[avocet-mcp::mcp_symbol_and_slice_tests large_project_10k_lines_query_and_slice_under_10ms]
  [MCP WEEK 33 BENCH] lines=10222 modules=25 | check=2.41ms | query_symbol=0.06ms | slice_context=0.09ms (tokens=400/400) | post_edit_slice=1.69ms
  [MCP W7] 10k incremental avocet_check p50 wall=2.41ms server=2.41ms

[avocet-rt::rt_arena_locality_bench arena_traversal_vs_pointer_chasing]
  arena locality benchmark (N = 32768, median of 5, ns/node)
    arena_sweep        0.70
    arena_in_order     2.03
    arena_linked      10.72
    box_in_order       3.11
    box_scattered     10.52
    speedup: in-order 1.53x, sweep vs box_in_order 4.45x, random links 0.98x

[avocet-rt::rt_map_storage_tests measure_1m_memory_and_inline8_vs_inline16_throughput]
  === 0.1.5-w4 S3 Release Measurement (n=1000000) ===
  Inline8  (16B entry): cap=1835008, live=35651712B (35.65 B/entry), insert=91.89ns, get=116.47ns, copy=11.23ms, drop=2.22ms
  Inline16 (24B entry): cap=1835008, live=52428928B (52.43 B/entry), insert=102.92ns, get=115.71ns, copy=17.76ms, drop=3.15ms
  String 20B (100k):    get=88.39ns (allocs=0), borrowed=95.04ns (allocs=0), contains=61.23ns (allocs=0)

[avocet-rt::rt_map_storage_tests measure_perf5_memory_and_alloc_breakdown]
  AVOCET_PERF5_MEMORY_JSON {"entry_sizes":{"scalar_zst":8,"scalar_inline8":16,"scalar_inline16":24,"scalar_indirect":16,"string_zst":16,"string_inline8":24,"string_inline16":32,"string_indirect":24},"workloads":{"i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":2228240,"total_live_bytes":2228352,"total_bytes_per_entry":22.28},"i64_1m":{"policy":"Inline8","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":35651600,"total_live_bytes":35651712,"total_bytes_per_entry":35.65},"id16_100k":{"policy":"Inline16","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":3276928,"total_bytes_per_entry":32.77},"id16_1m":{"policy":"Inline16","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":52428816,"total_live_bytes":52428928,"total_bytes_per_entry":52.43},"unit_100k":{"policy":"ZeroSized","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":8,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":1179664,"total_live_bytes":1179776,"total_bytes_per_entry":11.80},"indirect32_100k":{"policy":"Indirect","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":100016,"bucket_live_bytes":5428240,"total_live_bytes":5428352,"total_bytes_per_entry":54.28},"str20_i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":200001,"avocet_live_bytes":4900112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":8176928,"total_bytes_per_entry":81.77,"lookup_get_allocs":0,"lookup_contains_allocs":0,"lookup_remove_allocs":0}}}

[avocet-rt::rt_perceus_profile_tests profile_deferred_drop_1m_and_frame_budget]
  [PROFILE DEFERRED] 1M_nodes=33.08ms | 10k_budget_256: slices=40, max_slice=29us

[avocet-rt::rt_perceus_profile_tests profile_fbip_reuse_vs_naive_alloc_free_100k]
  [PROFILE FBIP 100k] fbip=332us (allocs=1, reuse_hits=100000) vs naive=10351us (allocs=100001)

[avocet-rt::rt_perceus_profile_tests profile_thread_local_vs_shared_atomic_rc_200k]
  [PROFILE RC 200k] thread_local=709us vs shared_atomic=3223us

[avocet-rt::rt_task_scope_tests cancelled_sibling_wakes_under_250ms]
  sibling cancelled after 15 ms: 29 ms

[avocet-rt::rt_task_scope_tests fetch_pair_of_35ms_tasks_finishes_before_serial_time]
  two concurrent 35 ms tasks: 43 ms

[avocet-rt::rt_task_scope_tests task_timeout_of_30ms_aborts_under_250ms]
  task with a 30 ms timeout: 34 ms

```

## 가장 오래 걸린 테스트

| 테스트 | 시간(초) |
| --- | ---: |
| `avocet-cli::week87_function_values_e2e u64_function_values_trap_consistently_and_cross_cranelift_llvm_boundary` | 60.1 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_1` | 59.8 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_5` | 58.0 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_2` | 54.4 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_4` | 53.4 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_3` | 52.0 |
| `avocet-cli::old_contracts_e2e old_contracts_jit` | 51.7 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_7` | 51.4 |
| `avocet-cli::remediation_r2_e2e character_loops_and_checked_field_updates_are_released` | 51.1 |
| `avocet-cli::week92_ffi_callbacks_e2e callbacks_agree_on_every_path` | 49.4 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_6` | 48.2 |
| `avocet-cli::wasm_cli_e2e wasm_fixtures_match_native_and_release_their_heap::part_8` | 45.2 |
| `avocet-cli::duration_div_e2e duration_division_in_llvm_release` | 44.7 |
| `avocet-cli::duration_div_e2e duration_division_in_debug` | 43.7 |
| `avocet-cli::remediation_r2_e2e tuples_and_boxed_lists_are_released` | 43.2 |
| `avocet-cli::week91_ffi_data_e2e lists_and_structs_agree_on_every_path` | 41.0 |
| `avocet-cli::remediation_r3_e2e sized_integer_conversion_and_field_overflow_trap_in_executables` | 39.1 |
| `avocet-cli::week92_ffi_callbacks_e2e elm_acceptance_example_updates_its_model_from_c_events` | 38.4 |
| `avocet-cli::remediation_r3_modules_e2e transitive_package_invariant_change_reaches_root` | 36.8 |
| `avocet-cli::week93_llvm_values_e2e llvm_traps_report_the_runtime_errors_cranelift_reports` | 34.4 |

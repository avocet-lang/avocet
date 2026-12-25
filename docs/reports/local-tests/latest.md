# 로컬 테스트 결과

`python tools/run-local-tests.py`가 만든 파일이다. 직접 고치지 않는다.

- **날짜:** 2026-12-25
- **기준 커밋:** f3e8b6e
- **환경:** Windows 11 AMD64, 8 threads, rustc 1.100.1 (20ddd0171 2026-11-25), cargo-nextest 0.9.154 (9849ad241 2026-12-14), wasmtime 51.0.2 (64d947f7a 2026-12-17), Vulkan NVIDIA GeForce RTX 3080 Ti
- **소스 지문:** `f24cd8cb80ef4747b7c528493cc37a65e312cf4d22ee55ca65bab922e418d6e6`

| 검사 | 통과 | 실패 | 건너뜀 | 시간(초) |
| --- | ---: | ---: | ---: | ---: |
| functional | 1131 | 0 | 1 | 1208.7 |
| prototype-parity | 2 | 0 | 0 | 0.5 |
| speed | 21 | 0 | 0 | 169.2 |

## 도구가 없어 건너뛴 검사

- `avocet-cli::std_db_e2e postgres_register_user_when_configured`

## 속도 측정

```text
[avocet-cli::beta2_release_qa_e2e beta2_mcp_and_lsp_latency_regression_10k]
  === Week 40 MCP/LSP 10k-Line Regression (10598 lines, 25 modules, 167 KB source) ===
    MCP: warm=167.75ms | query_symbol_median=0.027ms (first=8.109ms) | slice_context_median=0.002ms (first=0.012ms) | inc_edit_median=6.182ms
    LSP: didChange_median=58.507ms | hover_median=6.754ms

[avocet-cli::cpu_benchmarks_e2e numeric_loop::timing_against_c_o3_and_rust_o3]
  === numeric_loop (median of 5 runs; startup: release=10.04ms, Cranelift=9.97ms, C=7.49ms, Rust=9.25ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  numeric_loop   |      64.36 |      53.10 |      54.32 |      45.61 |      84.0%  (backend=LLVM, rs_net=40.88, out=2399999909)

[avocet-cli::cpu_benchmarks_e2e parser_scan::timing_against_c_o3_and_rust_o3]
  === parser_scan (median of 5 runs; startup: release=9.89ms, Cranelift=23.79ms, C=9.80ms, Rust=9.23ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  parser_scan    |      59.10 |      30.75 |      49.21 |      20.95 |      42.6%  (backend=LLVM, rs_net=21.18, out=3752465280)

[avocet-cli::cpu_benchmarks_e2e sort_bench::timing_against_c_o3_and_rust_o3]
  === sort_bench (median of 5 runs; startup: release=9.55ms, Cranelift=10.75ms, C=8.01ms, Rust=7.84ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  sort_bench     |      52.47 |      47.35 |      42.92 |      39.34 |      91.7%  (backend=LLVM, rs_net=52.05, out=3218632609)

[avocet-cli::cpu_benchmarks_e2e tree_update::timing_against_c_o3_and_rust_o3]
  === tree_update (median of 5 runs; startup: release=9.64ms, Cranelift=9.25ms, C=12.84ms, Rust=8.16ms) ===
  Benchmark      |    Avo raw |  C -O3 raw |    Avo net |      C net |   Net vs C
  ----------------------------------------------------------------------------------
  tree_update    |      87.34 |      68.02 |      77.70 |      55.18 |      71.0%  (backend=LLVM, rs_net=77.54, out=199999997)

[avocet-cli::simd_benchmarks_e2e dot_reduce::throughput_against_manual_c_simd]
  SIMD process startup: Cranelift=10.08ms, C=Some(7.6552)ms
  dot_reduce: Cranelift calls avocet_par_dot_f64
    dot_reduce  : avo_raw=336.95ms (net=326.87ms, 14.68 GB/s) | c_simd_raw=310.74ms (net=303.08ms, 15.84 GB/s) | parity= 92.7% | checksum=866

[avocet-cli::simd_benchmarks_e2e scale_add::throughput_against_manual_c_simd]
  SIMD process startup: Cranelift=9.29ms, C=Some(8.198)ms
  scale_add: Cranelift calls avocet_par_scale_add_f64
    scale_add   : avo_raw=121.74ms (net=112.45ms,  7.11 GB/s) | c_simd_raw=116.91ms (net=108.71ms,  7.36 GB/s) | parity= 96.7% | checksum=6804

[avocet-cli::std_core_arena_e2e arena_graph_benchmark_wall_time]
  arena_graph 120x120 grid, 20 BFS rounds, median of 5: debug 74.9 ms, release 69.4 ms

[avocet-codegen-cranelift tests::executes_bank_ok_natively_under_50ms]
  bank_ok.avo JIT execution: 0.000 ms (limit 50 ms)

[avocet-codegen-cranelift::incremental_10k_bench incremental_10k_line_project_single_function_edit_under_100ms]
  [BENCH 10K INCREMENTAL] lines=10079 modules=20 funcs=440 | cold=1641.54ms | noop=0.07ms | single-fn-edit=8.14ms (fe=5.09ms, cg=3.03ms, reparsed=1, hir=1, mir=1, recompiled=1, cached=439)

[avocet-mcp::ai_self_healing_bench_30 ai_self_healing_30_tasks_average_latency_under_10ms]
  === Week 36 AI Self-Healing Benchmark (30 Coding Tasks, 1st Measurement) ===
  Task  | Category             | Loops | Result | Lat (ms) | Notes
  --------------------------------------------------------------------------------
  T01   | ForbiddenSyntax      |     2 | PASS   |     0.67 | E1010 semicolons
  T02   | ForbiddenSyntax      |     2 | PASS   |     0.39 | E1012 &&/||/!
  T03   | ForbiddenSyntax      |     1 | PASS   |     0.39 | E1013 null->none
  T04   | ForbiddenSyntax      |     1 | PASS   |     0.42 | E1016 &mut->mut
  T05   | ForbiddenSyntax      |     1 | PASS   |     0.43 | E1011 ::->.
  T06   | MvsSafety            |     1 | PASS   |     0.41 | E2042 let->let mut
  T07   | MvsSafety            |     1 | FAIL   |     0.48 | E2042 param->mut param
  T08   | MvsSafety            |     1 | PASS   |     0.34 | E2042 arg->let mut
  T10   | MvsSafety            |     1 | PASS   |     0.71 | E2042 mut self receiver
  T09   | MvsSafety            |     1 | PASS   |     0.61 | E2041 aliasing conflict span
  T11   | StaticTyping         |     1 | PASS   |     0.40 | E4001 explicit f64()
  T12   | StaticTyping         |     1 | PASS   |     0.44 | E4001 propagate ?
  T13   | StaticTyping         |     1 | PASS   |     0.40 | E4001 wrap Ok(...)
  T14   | StaticTyping         |     1 | PASS   |     0.45 | E4001 option unwrap ?
  T15   | StaticTyping         |     2 | PASS   |     0.39 | E4001 3x cast/?/Ok combo
  T16   | ExhaustiveMatch      |     1 | PASS   |     0.42 | E4012 unit enum arm
  T17   | ExhaustiveMatch      |     1 | PASS   |     0.46 | E4012 multi-variant enum
  T18   | ExhaustiveMatch      |     1 | PASS   |     0.41 | E4012 Result<T, Enum>
  T19   | ExhaustiveMatch      |     1 | PASS   |     0.35 | E4012 Option missing none
  T20   | ExhaustiveMatch      |     1 | PASS   |     0.37 | E4012 bool missing false
  T21   | ContractsAndCombos   |     2 | PASS   |     0.37 | E1010 + E2042 + contracts
  T22   | ContractsAndCombos   |     1 | PASS   |     2.20 | E3012 precondition trap
  T23   | ContractsAndCombos   |     1 | PASS   |     1.69 | E3013 postcondition trap
  T24   | ContractsAndCombos   |     1 | PASS   |     1.40 | struct invariant violation
  T25   | ContractsAndCombos   |     2 | PASS   |     0.28 | 4-error syntax+MVS combo
  T26   | GuardrailsAndContext |     1 | PASS   |     0.42 | W9001 deleted requires
  T27   | GuardrailsAndContext |     1 | PASS   |     0.45 | W9001 weakened bound
  T28   | GuardrailsAndContext |     1 | PASS   |     0.43 | W9001 deleted invariant
  T29   | GuardrailsAndContext |     1 | PASS   |     1.62 | query_symbol+slice_context
  T30   | GuardrailsAndContext |     2 | PASS   |     0.67 | repeat escalation guardrail
  --------------------------------------------------------------------------------
  Total: 29/30 (96.7%) healed/guarded within <=2 loops (1-loop: 23/30) | avg=0.62ms | max=2.20ms

[avocet-mcp::mcp_symbol_and_slice_tests large_project_10k_lines_query_and_slice_under_10ms]
  [MCP WEEK 33 BENCH] lines=10222 modules=25 | check=2.36ms | query_symbol=0.07ms | slice_context=0.09ms (tokens=400/400) | post_edit_slice=1.77ms
  [MCP W7] 10k incremental avocet_check p50 wall=2.36ms server=2.35ms

[avocet-rt::rt_arena_locality_bench arena_traversal_vs_pointer_chasing]
  arena locality benchmark (N = 32768, median of 5, ns/node)
    arena_sweep        1.14
    arena_in_order     3.07
    arena_linked      12.31
    box_in_order       3.50
    box_scattered     10.56
    speedup: in-order 1.14x, sweep vs box_in_order 3.06x, random links 0.86x

[avocet-rt::rt_map_storage_tests measure_1m_memory_and_inline8_vs_inline16_throughput]
  === 0.1.5-w4 S3 Release Measurement (n=1000000) ===
  Inline8  (16B entry): cap=1835008, live=35651712B (35.65 B/entry), insert=106.26ns, get=171.53ns, copy=77.48ms, drop=3.39ms
  Inline16 (24B entry): cap=1835008, live=52428928B (52.43 B/entry), insert=123.81ns, get=161.25ns, copy=97.57ms, drop=3.84ms
  String 20B (100k):    get=103.10ns (allocs=0), borrowed=73.48ns (allocs=0), contains=94.22ns (allocs=0)

[avocet-rt::rt_map_storage_tests measure_perf5_memory_and_alloc_breakdown]
  AVOCET_PERF5_MEMORY_JSON {"entry_sizes":{"scalar_zst":8,"scalar_inline8":16,"scalar_inline16":24,"scalar_indirect":16,"string_zst":16,"string_inline8":24,"string_inline16":32,"string_indirect":24},"workloads":{"i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":2228240,"total_live_bytes":2228352,"total_bytes_per_entry":22.28},"i64_1m":{"policy":"Inline8","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":35651600,"total_live_bytes":35651712,"total_bytes_per_entry":35.65},"id16_100k":{"policy":"Inline16","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":3276816,"total_live_bytes":3276928,"total_bytes_per_entry":32.77},"id16_1m":{"policy":"Inline16","len":1000000,"capacity":1835008,"load_factor":0.5450,"entry_bytes":24,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":20,"bucket_live_bytes":52428816,"total_live_bytes":52428928,"total_bytes_per_entry":52.43},"unit_100k":{"policy":"ZeroSized","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":8,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":16,"bucket_live_bytes":1179664,"total_live_bytes":1179776,"total_bytes_per_entry":11.80},"indirect32_100k":{"policy":"Indirect","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":16,"avocet_allocs":1,"avocet_live_bytes":112,"bucket_allocs":100016,"bucket_live_bytes":5428240,"total_live_bytes":5428352,"total_bytes_per_entry":54.28},"str20_i64_100k":{"policy":"Inline8","len":100000,"capacity":114688,"load_factor":0.8719,"entry_bytes":24,"avocet_allocs":100001,"avocet_live_bytes":112,"bucket_allocs":100016,"bucket_live_bytes":5276816,"total_live_bytes":5276928,"total_bytes_per_entry":52.77,"lookup_get_allocs":0,"lookup_contains_allocs":0,"lookup_remove_allocs":0}}}

[avocet-rt::rt_perceus_profile_tests profile_deferred_drop_1m_and_frame_budget]
  [PROFILE DEFERRED] 1M_nodes=33.58ms | 10k_budget_256: slices=40, max_slice=26us

[avocet-rt::rt_perceus_profile_tests profile_fbip_reuse_vs_naive_alloc_free_100k]
  [PROFILE FBIP 100k] fbip=287us (allocs=1, reuse_hits=100000) vs naive=10249us (allocs=100001)

[avocet-rt::rt_perceus_profile_tests profile_thread_local_vs_shared_atomic_rc_200k]
  [PROFILE RC 200k] thread_local=837us vs shared_atomic=3185us

[avocet-rt::rt_task_scope_tests cancelled_sibling_wakes_under_250ms]
  sibling cancelled after 15 ms: 25 ms

[avocet-rt::rt_task_scope_tests fetch_pair_of_35ms_tasks_finishes_before_serial_time]
  two concurrent 35 ms tasks: 36 ms

[avocet-rt::rt_task_scope_tests task_timeout_of_30ms_aborts_under_250ms]
  task with a 30 ms timeout: 40 ms

```

## 가장 오래 걸린 테스트

| 테스트 | 시간(초) |
| --- | ---: |
| `avocet-cli::remediation_r2_e2e tuples_and_boxed_lists_are_released` | 63.1 |
| `avocet-cli::remediation_r2_e2e character_loops_and_checked_field_updates_are_released` | 61.1 |
| `avocet-cli::remediation_r3_e2e sized_integer_conversion_and_field_overflow_trap_in_executables` | 54.6 |
| `avocet-cli::week93_llvm_values_e2e llvm_traps_report_the_runtime_errors_cranelift_reports` | 52.6 |
| `avocet-cli::remediation_r2_e2e std_collections_are_released` | 47.0 |
| `avocet-cli::remediation_r2_e2e methods_and_invariant_records_are_released` | 45.7 |
| `avocet-cli::remediation_r2_e2e std_paths_and_times_are_released` | 39.2 |
| `avocet-cli::multiword_boxes_closures_e2e llvm_and_cranelift_share_closure_environments` | 37.7 |
| `avocet-cli::object_cache_cli_e2e a_cached_build_matches_a_clean_build` | 36.2 |
| `avocet-cli::remediation_r3_e2e week51_programs_print_the_same_lines_in_debug_and_release` | 36.2 |
| `avocet-cli::remediation_r2_e2e native_loop_releases_heap_values_and_preserves_results` | 36.0 |
| `avocet-cli::multiword_boxes_closures_e2e closures_capture_every_width` | 35.9 |
| `avocet-cli::multiword_boxes_closures_e2e llvm_and_cranelift_share_boxes` | 35.1 |
| `avocet-cli::remediation_r2_e2e refutable_loops_are_released` | 34.7 |
| `avocet-cli::multiword_boxes_closures_e2e lists_of_optional_ids_work_in_every_operation` | 34.7 |
| `avocet-cli::multiword_boxes_closures_e2e enum_and_tuple_boxes_hold_two_word_payloads` | 34.3 |
| `avocet-cli::lang6_scalar_variant_eq_e2e scalars_and_variants_compare_by_value_in_llvm_release` | 33.6 |
| `avocet-cli::remediation_r3_e2e generic_record_invariants_trap_on_construction_and_assignment` | 33.6 |
| `avocet-cli::remediation_r2_e2e nested_records_are_released` | 33.4 |
| `avocet-cli::remediation_r2_e2e list_loops_and_reused_records_are_released` | 32.6 |

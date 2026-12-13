# Week 82 Value Layout: Cross Backend, Ownership, and Performance Gate

## Scope and result

Week 82 adds one shared nested graph fixture exercised by Cranelift JIT, Cranelift AOT Debug, the Release build path, and a Wasmtime WASI Component. The fixture stores `Id<Node>` in records and lists, stores `Id<Node>?` in both record and list payloads, and relays IDs through a user function. The same assertions run under JIT and both native binaries; their printed output is compared with Wasmtime.

The gate also found and fixed a Cranelift JIT ownership/layout mismatch: `StackListInit` with a 16-byte stride had been emitted as a heap list even though MIR treated it as stack storage, leaving one allocation for teardown. The list initializer also wrote an untyped `none` as a 32-bit zero into a 16-byte optional-ID slot, leaving the high lane uninitialized. Wide `StackListInit` values now remain in their MIR stack lifetime, and `none` is zeroed using the element carrier type. The strict allocation audit and optional-ID list checks pass.

The LLVM IR emitter's structural and layout tests pass, but this host has no `clang`, `llc`, or `llvm-as` installed (nor under `/usr/lib/llvm-*`). Release builds therefore use the documented Cranelift fallback here. LLVM object creation, execution, and LLVM-versus-Cranelift result comparison remain unverified; this report does not count Week 82's all-backend gate as complete.

## Validation

| Area | Command or fixture | Result |
| --- | --- | --- |
| JIT and strict Perceus audit | `AVOCET_STRICT_ALLOC_AUDIT=1 avocet test tests/wasm/week81-multiword-id.avo` | Pass; no allocations reclaimed at teardown |
| Native AOT | `avocet build` and `avocet build --release` on the graph fixture | Both pass and print the same `week81-id-ok` output |
| WASI Component | Wasmtime 48.0.11 CLI, `wasi:cli/run.run@0.2.3()` | Pass; output matches native |
| Compiler and runtime regressions | `cargo test -p avocet-codegen-cranelift`, `cargo test -p avocet-codegen-mlir`, `cargo test -p avocet-rt` | Pass |
| WASM CLI regressions | `PATH=/home/doosik/.wasmtime/bin:$PATH XDG_CACHE_HOME=/tmp/avocet-wasmtime-cache cargo test -p avocet-cli --test wasm_cli_e2e` | Pass, including Wasmtime graph output comparison |
| LLVM layout IR | `cargo test -p avocet-codegen-mlir --test llvm_noalias_and_release_tests` | Pass; external LLVM code generation and execution unavailable |

## Performance observations

Measurements were taken on 2026-12-13 in WSL2 x86_64 on an Intel Core i7-9700KF, with the same `numeric_loop.avo` and `arena_graph.avo` sources at baseline commit `7ed2acf` and the Week 82 worktree. Each executable was timed as a separate process. Scalar and graph output checksums matched at both revisions.

| Workload | Baseline `7ed2acf` | Week 82 | Change |
| --- | ---: | ---: | ---: |
| 50M-iteration `numeric_loop`, Release, median of 5 | 53.23 ms | 52.60 ms | -1.2% |
| 14,400-node / 57,120-edge `arena_graph`, Debug, median of 3 | 288.5 ms | 271.4 ms | -5.9% |
| `arena_graph`, Release, median of 3 | 256.8 ms | 265.8 ms | +3.5% |

The scalar-only sample shows no measurable regression; its 0.63 ms change is within ordinary process and host noise. The ID graph Release sample is 9.0 ms slower, while Debug is 17.1 ms faster, so these short runs do not establish a throughput change. The selected ID representation doubles each stored ID payload from 8 to 16 bytes. For this graph, the edge arrays, the 14,400-entry ID vector, and a full BFS queue add about 687,360 bytes of live payload versus the former 8-byte ID representation; this is a calculated payload delta and excludes list headers, allocator rounding, and other temporaries. A longer repeated benchmark and peak-memory measurement remain useful before freeze.

## Freeze status

Cranelift JIT/AOT and WASI graph behavior agree, and the JIT strict allocation audit passes. Week 82 remains open until an LLVM toolchain can compile and execute the same graph fixture, LLVM results can be compared with Cranelift/WASI, and the graph memory/throughput measurements can be repeated with stable peak-memory data.

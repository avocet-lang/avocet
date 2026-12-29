# Hotfix: LLVM의 Python FFI 동적 브리지

상태: `completed` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 재현과 원인

Windows x86-64의 격리 worktree(CPython 3.13.3, NumPy·PyTorch 설치)에서 현재 소스로 `cargo build --offline -p avocet-cli --bin avocet`을 실행해 재현했다.

- `examples/ffi/writable_buffer.avo`: `avocet test`와 Debug AOT는 `writable snapshot passed`로 통과했지만, 기본 `avocet build --release`는 4개 중 3개 함수(`edit_snapshot`, `read_into_snapshot`의 `.as_writable_buffer`, `verify_snapshot`의 `.type_name`)를 하강하지 못해 종료 코드 2로 실패했다.
- `examples/ffi/numpy_normalize.avo`: 기본 `avocet build --release`는 6개 중 4개 함수(`normalize_with_python`, `shares_memory`의 `py.as_buffer`, `reshape_error`의 `py.__call$numpy$reshape`, `main`의 `py.version`)를 하강하지 못해 종료 코드 2로 실패했다.
- WASM(`--target=wasm32-wasip2`)은 수정 전에도 `check`가 `E4017`(종료 코드 1), `build`가 하강 오류(종료 코드 2)로 Python FFI를 거부했다.

원인은 네 가지였다.

1. `avocet-codegen-mlir`에는 `py.Object`와 `PyError`의 `ReleasePlan` 해제(`avocet_py_object_drop`·`avocet_py_error_drop`)만 이미 구현되어 있었고, `use py` 모듈 호출(`py.__call$<mod>$<path>`), 속성 읽기(`.<attr>`), `py.eval`, `py.available`/`free_threaded`/`version`, `py.as_buffer`/`as_writable_buffer`, `py.to_dlpack`/`from_dlpack`/`dlpack_to_list`, `py.Object`/`PyError` 메서드의 MLIR·LLVM 하강과 `native_release` 지원 검사가 전혀 없었다.
2. CLI의 호스트 Release 경로가 `avocet_codegen_cranelift::prepare_native_mir`를 먼저 실행해 `py.as_buffer`/`py.as_writable_buffer`에 원소 kind 상수 인자를 덧붙이고 좁은 정수 바인딩을 `i64`로 넓혔다.
3. Cranelift의 `jit_py`는 좁은 정수 반환(`Result<i32, PyError>` 등)의 kind를 넓히기 전에 보존하지 않아 `py.eval("5000000000")`을 `i32`로 받을 때 `OverflowError` 없이 `5000000000`을 통과시켰고, `argument_supported`가 `u64` 및 좁은 정수 리스트 인자를 누락해 `E4017`로 거부했다.
4. `avocet-rt/src/python.rs`의 `from_python`은 `PY_KIND_U64` 반환 시 부호 있는 `PyLong_AsLongLong`을 사용해 음수를 거부하지 못했고, 리스트 변환 도중 원소 변환이 실패하면 이미 할당한 리스트와 앞선 `str`/`py.Object` 원소를 해제하지 않고 반환해 누수가 발생했다.

## 수정

- **LLVM Release Python FFI 하강:** `avocet-codegen-mlir`에 `avocet.py_call`과 `avocet.py_runtime` 하강·검증·LLVM IR 방출을 추가했다. `use py` 모듈 호출·속성 읽기·`py.eval`, `py.available`/`free_threaded`/`version`, `py.as_buffer`/`as_writable_buffer`(1인자 및 `prepare_native_mir`가 보존한 2인자 형식 모두), `py.to_dlpack`/`from_dlpack`/`dlpack_to_list`, `py.Object` 메서드(`.attr`, `.len`, `.to_*`), `PyError` 메서드(`.type_name`, `.message`)를 Cranelift와 동일한 `avocet_py_*` 런타임 ABI로 직접 호출한다. 지역 변수 `py`가 내장 이름 공간을 가리는 경우는 기존 일반 메서드 호출을 유지한다. [MLIR 하강](../../../crates/avocet-codegen-mlir/src/lower.rs) · [지원 검사](../../../crates/avocet-codegen-mlir/src/native_release.rs) · [LLVM 방출](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)
- **Cranelift 좁은 정수·`u64` 일치:** `jit_py::preserve_buffer_element_kinds`가 `widen_int_types` 이전에 `py.eval`과 `py.__call$...`의 좁은 정수 반환 kind를 `py.__ret$<kind>$` 접두사로 보존해 Cranelift와 LLVM 모두 동일한 `PY_KIND_*` 범위 검사(`OverflowError`)를 수행하도록 맞췄고, `jit_py::argument_supported`에 좁은 정수와 `u64`를 추가했다. [Cranelift Python 헬퍼](../../../crates/avocet-codegen-cranelift/src/support/py.rs) · [Cranelift 코드 생성](../../../crates/avocet-codegen-cranelift/src/cfg/calls.rs)
- **런타임 `u64` 반환 및 부분 변환 누수 수정:** `avocet-rt/src/python.rs`에 `PyLong_AsUnsignedLongLong` 기반 `PY_KIND_U64` 변환을 추가하고(NumPy 정수처럼 `__index__`만 있는 객체도 `i64`와 같이 받도록 `PyNumber_Index`를 거친다), Python 시퀀스→Avocet 리스트 변환 중 실패 시 부분 할당된 리스트와 이미 변환된 `str`/`py.Object` 원소를 해제하도록 고쳤다. [Python 런타임](../../../runtime/avocet-rt/src/python.rs)
- **문서 갱신:** [LLVM 설계](../../design/codegen/llvm.md)의 `Interfaces and Contracts`, `Implementation Status`, `Known Limitations`와 [변경 기록](../../../CHANGELOG.md)을 갱신했다.

## 검증 결과

모든 명령은 Windows x86-64(CPython 3.13.3, LLVM `clang` 설치, Wasmtime 설치)에서 `CARGO_BUILD_JOBS=6`으로 실행했다.

| 항목 | 명령 또는 입력 | 결과 |
| --- | --- | --- |
| 수정 전 재현 | `avocet build examples/ffi/writable_buffer.avo --release`, `avocet build examples/ffi/numpy_normalize.avo --release` | 종료 코드 2 (`writable_buffer` 3/4 미지원, `numpy_normalize` 4/6 미지원) |
| 수정 후 예제 재현 (폴백 없음) | `avocet build --release` 후 실행: `writable_buffer.avo`, `numpy_normalize.avo`, `torch_dlpack.avo`(`AVOCET_BACKEND=cpu`), `locals_named_value_task_py.avo` | 모두 종료 코드 0. `writable_buffer` `llvm-fns=4/4` (`writable snapshot passed`), `numpy_normalize` `llvm-modules=2/2, llvm-fns=6/6`, `torch_dlpack` `llvm-fns=4/4` (`DLPack GELU round-trip passed`), `locals_named_value_task_py` `llvm-fns=6/6` |
| 기존 JIT 픽스처 엄격 감사 | `AVOCET_STRICT_ALLOC_AUDIT=1 avocet test tests/ui/pass/jit_ffi_python.avo -I tests/ui/include` | 5 passed, 0 failed, 종료 코드 0 |
| 신규 종단 간 테스트 및 소유권 | `AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_REQUIRE_WASMTIME=1 cargo build --offline -p avocet-rt --features map-counters && cargo test --offline -p avocet-cli --features map-counters --test ffi_llvm_python_e2e` | 3개 통과(16.83초). `python_ffi.avo` `llvm-modules=1/1, llvm-fns=31/31`, 17개 `@avocet_py_*` 심볼 LLVM IR 직접 방출 확인. JIT 엄격 할당 감사 통과, Debug·Release AOT 모두 `alloc_count == free_count`, `live_objects == 0`, `live_bytes == 0`. 정상·예외(`ValueError`/`ZeroDivisionError`/`SyntaxError`/`AttributeError`/`TypeError`/`OverflowError`/`ModuleNotFoundError`/`BufferError`)·부분 변환 오류·`py.as_buffer` 핀 COW·`py.as_writable_buffer`·DLPack·`__del__` 결정적 해제·`async`/`task.scope` GIL 동시 호출·`E3012`/`E3020`/`E3021` 트랩 일치 확인 |
| WASM 거부 | 위 테스트의 `python_ffi_wasm_rejection_e4017` (`check`/`build --target=wasm32-wasip2`) | `check`는 `E4017`과 종료 코드 1, `build`는 하강 오류와 종료 코드 2(파일 미생성) |
| 정적 검사 | `cargo fmt --all --check`, `cargo clippy --offline -p avocet-rt -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-cli --all-targets -- -D warnings`, `python tools/check-docs.py` | 모두 종료 코드 0. Clippy 경고 0건, Markdown 385개에서 문제 0건 |
| 검토용 프로그램 | 레코드 필드·리스트 원소·`mut` 인자로 넘긴 좁은 정수와 `u64`, 범위 초과, 조기 반환 | JIT·Debug·Release 출력이 같고 Debug·Release의 살아 있는 객체와 바이트가 0. 회귀 테스트에는 `__index__` 사례만 추가 |
| 기존 회귀 | 기존 테스트 스위트(`ffi_py_tests`, `release_ffi_and_gpu_e2e`, `memory_ffi_and_closure_snapshots_e2e` 등), 전체 workspace nextest, `tools/run-local-tests.py` | 관련 범위 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |

신규 테스트는 [공통 픽스처](../../../tests/llvm_values/python_ffi.avo)와 [`ffi_llvm_python_e2e.rs`](../../../crates/avocet-cli/tests/ffi_llvm_python_e2e.rs)에 있다.

## 남은 제한

- `py.Object`의 직접 메서드 호출과 Python 키워드 인자는 명세 7.2절의 기존 미지원 범위다.
- `py.dlpack_to_list`는 HIR의 `is_contextual_py_expr`에 포함되지 않아 `?` 문맥 추론 대신 `let r: Result<[T], PyError> = py.dlpack_to_list(x)` 형태가 필요하다(기존 프런트엔드 동작 유지).
- 이번 검증은 Windows x86-64(CPython 3.13.3 GIL 활성화 빌드)에서 수행했다. Linux·macOS, free-threaded CPython(3.13t+), AOT ASan·LSan은 이 검증에서 실행하지 않았다.

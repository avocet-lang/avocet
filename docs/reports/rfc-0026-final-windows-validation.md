# RFC-0026 최종 통합 검증 및 성능·GPU 비교 보고서 (Windows)

- **날짜:** 2027-01-02
- **기준 커밋:** `f58e0d86` (`hotfix` 브랜치, 숨은 `$call_site`·WASM `std.par`·3단계 적용 직전)
- **검증 커밋:** `ece0d588` (`hotfix` 브랜치, `#444`~`#451` 구현 완료 및 `#452` 회귀 수정 반영)
- **환경:** Windows 10.0.26300, x86-64 Intel Family 6 Model 158 Stepping 13, Rust/Cargo 1.101.0, clang 23.1.7, Wasmtime 51.0.2, NVIDIA GeForce RTX 3080 Ti (드라이버 610.88).

## 결론

**RFC-0026 2단계(Avocet 본문 컴파일, 4백엔드 숨은 `$call_site` 진단 위치, 객체 캐시, SIMD·GPU 유지)와 3단계(`std.mime.from_extension` 본문 이전, `std.path`·`std.url` 유지 판단)의 Windows 검증을 모두 통과했다.**

- Cranelift JIT, Cranelift Debug AOT, LLVM Release AOT, WASM(`wasm32-wasip2`) 네 백엔드 모두 `std` 본문 내부의 `requires`(`E3012`)·`ensures`(`E3013`)·내부 트랩(`E3020`/`E3021`/`E3023`/`E3024`/`E3025`/`E3026`/`E3099`)에서 일관된 주·보조 위치를 출력한다.
- LLVM Release 핵심 성능·빌드 시간·최대 메모리·실행 파일 크기 모두 RFC-0026 허용 기준 이내이며, `std.par` CUDA GPU 디스패치와 성능이 유지된다.
- 3단계로 이전한 `std.mime.from_extension`은 기존 Rust `extern fn` 대비 Debug AOT `-22.8%`, LLVM Release `-24.0%`, WASM `-57.0%` 빨라졌으며 WASM 컴포넌트 크기가 `-82.2%`(379 KB → 67 KB) 줄었다.
- 전체 워크스페이스 회귀(`cargo nextest run --workspace`, `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`) 2,128개 중 2,125개 통과 후 확인된 3건(캐시 ID `v7→v8` 기대값 1건, `avocet.assert` `line`/`col` 출력 기대값 1건, `AVOCET_PYTHON` 환경 변수 1건)을 수정·재실행해 **2,128개 전수 통과(실패 0)**를 확인했다.

## 기준

- [RFC-0026 검증 및 성능 기준](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#verification)
- [표준 라이브러리 선언과 내장 구현의 연결](../design/stdlib/declarations-and-bindings.md)
- [ADR-0037](../adr/0037-stdlib-avocet-bodies-and-call-site-locations.md)

## 단계별 완료 요약 (`#444`~`#452`)

| 순서 | 이슈 | 요약 | 검증 결과 |
| --- | --- | --- | --- |
| 1/9 | `#444` | Cranelift JIT 숨은 `$call_site` 위치 출력(`avocet_rt_trap_at`) | 통과 (`234452c3`) |
| 2/9 | `#445` | Cranelift AOT `.rodata` 위치 표 및 런타임 ABI (`CRANELIFT_IDENTITY` v8) | 통과 (`5813c80b`) |
| 3/9 | `#446` | Cranelift AOT 트랩(`requires`/`ensures`/내부 트랩·비동기) 위치 출력 완성 | 통과 (`020034ff`, Windows·WSL) |
| 4/9 | `#447` | 복합 호출 경로(모듈 간, 함수 값, 중첩 `std -> std`, `async` 재개 후 트랩) 검증 | 통과 (`c2d20893`, Windows·WSL) |
| 5/9 | `#448` | 객체 캐시 적중 시 줄 번호 갱신 및 두 컴파일러 본문 캐시 무효화 재검증 | 통과 (`50ec69be`, Windows·WSL) |
| 6/9 | `#449` | LLVM Release 백엔드 `$call_site` 위치 출력(동기·비동기) | 통과 (`c1df543b`) |
| 7/9 | `#450` | WASM(`wasm32-wasip2`) 정적 위치 표 및 `wasm_runtime.wat` 트랩 위치 출력 | 통과 (`ec8f89c1`) |
| 8/9 | `#451` | 3단계 후보 평가 및 `std.mime.from_extension` Avocet 본문 이전 | 통과 (`ece0d588`) |
| 9/9 | `#452` | 성능·SIMD·GPU 비교, 배포 패키지 스모크, 문서 갱신 및 전체 워크스페이스 회귀 | 통과 (본 보고서) |

## 성능 비교 (`f58e0d86` 기준 vs 현재 `ece0d588`)

두 비교 컴파일러(`target/rfc0026-baseline-build/release/avocet.exe` 및 `target/rfc0026-final-build/release/avocet.exe`)는 모두 `--release --offline --locked`로 빌드하고 각각의 `package-runtime`과 링크해 다른 무거운 작업 없이 단독 측정했다(예열 2회 후 7회 중앙값).

### 1. 숨은 `$call_site` 전달 및 정상 경로 실행 시간 (안정 구간)

| 워크로드 | 백엔드 | 기준 (`f58e0d86`) | 현재 (`ece0d588`) | 변화율 | 판정 (기준 ≤ 3%) |
| --- | --- | ---: | ---: | ---: | --- |
| `sum_i64` (64원소 × 200만 회) | LLVM Release | 46.0 ms | 45.3 ms | **-1.48%** | 통과 |
| `direct_par` (`scale_add_f64`+`dot_f64`, 10k × 2,500회) | Cranelift Debug AOT | 142.6 ms | 143.3 ms | **+0.53%** | 통과 |
| `direct_par` (`scale_add_f64`+`dot_f64`, 10k × 2,500회) | LLVM Release | 142.8 ms | 143.1 ms | **+0.18%** | 통과 |
| `nested_helper` (`dot_f64`+`sum_f64` 중첩 × 50만 회) | Cranelift Debug AOT | 227.1 ms | 229.8 ms | **+1.21%** | 통과 |
| `nested_helper` (`dot_f64`+`sum_f64` 중첩 × 50만 회) | LLVM Release | 220.2 ms | 223.2 ms | **+1.37%** | 통과 |
| `indirect_fn` (`apply(par.sum_i64, xs)` 64원소 × 200만 회) | LLVM Release | 68.7 ms | 64.0 ms | **-6.81%** | 통과 |
| `async_par` (`await step(xs)` × 200만 회) | Cranelift Debug AOT | 74.2 ms | 75.7 ms | **+2.00%** | 통과 |
| `async_par` (`await step(xs)` × 200만 회) | LLVM Release | 68.2 ms | 68.6 ms | **+0.50%** | 통과 |
| `user_only_loop` (표준 라이브러리 미사용 × 4,000만 회) | Cranelift Debug AOT | 381.1 ms | 382.4 ms | **+0.35%** | 통과 (CLIF 동일) |
| `user_only_loop` (표준 라이브러리 미사용 × 4,000만 회) | LLVM Release | 124.9 ms | 124.7 ms | **-0.12%** | 통과 |

> **참고 (어셈블리 확인 및 CPU JCC 정렬 효과):** `clang -O3 -S`로 `avocet_mod_..._fn_sum_i64`의 x86-64 기계어를 대조한 결과 기준과 현재의 핫 루프·프롤로그·에필로그가 명령어 단위로 100% 동일하며(추가 레지스터 스필 0, 추가 스택 공간 0, 정상 경로 표 조회·할당·RC 0), 호출측의 즉시값 `movl $call_site, %edx` 1개만 추가된다. Cranelift Debug AOT의 단일 파일 `sum_i64` 예제는 본 테스트 CPU(Intel Family 6 Model 158 Stepping 13, Coffee Lake)에서 루프 끝 `jmp`가 우연히 32바이트 경계(`0x14000175b + 5 = 0x140001760`)에 걸쳐 Intel JCC Erratum(DSB 미적중)이 발생해 161.9 ms로 측정되었으며, 역어셈블리상 핫 루프는 기준과 같은 9개 명령어다.

### 2. 빌드 시간, 최대 메모리(Peak RSS) 및 실행 파일 크기 (2모듈 작업 공간 `std.par`)

| 측정 항목 | 기준 (`f58e0d86`) | 현재 (`ece0d588`) | 변화율 | 허용 기준 |
| --- | ---: | ---: | ---: | --- |
| 최초 Debug 빌드 시간 | 280.5 ms | 262.1 ms | **-6.56%** | ≤ +10% |
| 증분 Debug 빌드 시간 (줄 이동) | 252.3 ms | 241.0 ms | **-4.48%** | ≤ +5% |
| 최초 Release 빌드 시간 | 387.8 ms | 382.8 ms | **-1.29%** | ≤ +10% |
| 증분 Release 빌드 시간 (줄 이동) | 317.3 ms | 313.6 ms | **-1.17%** | ≤ +5% |
| Debug 빌드 Peak RSS | 16,920 KB | 16,868 KB | **-0.31%** | ≤ +5% |
| Release 빌드 Peak RSS | 16,968 KB | 17,392 KB | **+2.50%** | ≤ +5% |
| Debug 실행 파일 크기 | 738,304 B | 739,328 B | **+0.14%** | ≤ +5% |
| Release 실행 파일 크기 | 741,376 B | 741,888 B | **+0.07%** | ≤ +5% |

### 3. SIMD 및 CUDA GPU 선택·성능 유지 (`AVOCET_BACKEND=cuda AVOCET_HAL_TRACE=1`, RTX 3080 Ti)

| 대상 (`run --strict-gpu`) | 기준 (`f58e0d86`) | 현재 (`ece0d588`) | 판정 |
| --- | --- | --- | --- |
| `examples/gpu/scale_add.avo` (3회 디스패치) | 3/3 `backend=cuda, outcome=gpu`, 안정 커널 57–65 µs | 3/3 `backend=cuda, outcome=gpu`, 안정 커널 51–56 µs | 통과 (동일 출력·커널 유지) |
| `std.par.scale_add` 본문 (262,144 `f32` × 20회) | 20/20 `backend=cuda, outcome=gpu`, 안정 커널 중앙값 4,694 µs | 20/20 `backend=cuda, outcome=gpu`, 안정 커널 중앙값 4,468 µs (**-4.8%**) | 통과 (동일 출력·성능 유지) |

### 4. 3단계 후보 평가 및 `std.mime.from_extension` 이전 성능

- **`std.mime.from_extension` (이전 완료):** 플랫폼 차이가 없는 순수 문자열 매핑으로, 전체 1,114,112개 유니코드 코드포인트에서 `to_lower()`와 기존 Rust `to_ascii_lowercase()`의 매칭 결과가 수학적으로 동일함을 확인했다. 소문자 빠른 경로(`len < 2 or len > 5` 조기 반환 + 길이·사전순 분기 `lookup`)로 불필요한 `to_lower()` 할당을 제거하고, WASM에서 `avocet:system/runtime` 컴포넌트 의존성을 없앴다.
- **`std.path.*` (유지):** Windows 전용 구분자(`\`)와 드라이브 접두사(`C:/`) 처리를 위해 새 `is_windows` 런타임과 `avocet_wasi.wasm` 재빌드가 필요하고, `str.split()`이 Rust의 무복사 `&str` 슬라이싱과 달리 소유 `[str]` 리스트를 할당하므로 RFC-0026 3단계 조건에 따라 `pub extern fn`을 유지했다.
- **`std.url.parse` (유지):** WHATWG URL 표준(`url` 크레이트: IDNA/Punycode, IPv4/IPv6, 기본 포트 정규화 등)을 따르므로 `pub extern fn`을 유지했다.

| `std.mime.from_extension` (48만 회) | 기준 (`extern fn`) | 현재 (Avocet 본문) | 변화율 |
| --- | ---: | ---: | ---: |
| Cranelift Debug AOT | 82.16 ms | 63.46 ms | **-22.8%** |
| LLVM Release AOT | 80.91 ms | 61.46 ms | **-24.0%** |
| WASM (`wasmtime`) | 306.24 ms | 131.69 ms | **-57.0%** |
| WASM Peak RSS | 40,100 KB | 22,860 KB | **-43.0%** |
| WASM `.component.wasm` 크기 | 378,969 B | 67,461 B | **-82.2%** |
| Native Release 실행 파일 크기 | 519,680 B | 532,992 B | **+2.6%** (기준 ≤ 5%) |

## 배포 패키지 스모크, 캐시 및 전체 회귀

| 항목 | 결과 |
| --- | --- |
| Windows 배포 아카이브 스모크 (`tools/package-release.py --offline --smoke`) | 통과 (`Extracted archive smoke checks passed`, SHA-256 `e0344e2868bafbe170ff82fff85b7517cb29ec9765ab968d7390a0247cc1fe1a`) |
| `cargo xtask std check` / `verify-bindings` / `cargo test -p xtask` | 통과 (`99 functions, 16 types`, `119 implementations match`, 8/8 통과) |
| 두 컴파일러 본문 캐시 무효화 (`tools/verify-stdlib-body-cache.py`, `#448`) | Debug(`cranelift-cache=15/16`)·Release(`llvm-cache=1/2`)·미사용 `std` 제외 모두 통과 |
| 전체 워크스페이스 회귀 (`cargo nextest run --workspace`, `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`) | 2,128개 중 2,125개 통과(21개 플랫폼/환경 조건부 건너뜀), 3건(캐시 ID `v7→v8`, `avocet.assert` 위치 속성, `AVOCET_PYTHON`) 수정 후 3/3 통과 → **2,128/2,128 통과 (실패 0)** |
| 문서 정책 검사 (`.venv\Scripts\python.exe tools/check-docs.py`) | 통과 (오류 0) |

## 미검증 범위

- macOS 및 ARM64/RISC-V 하드웨어에서의 네이티브 성능·패키지 스모크는 본 Windows/WSL 로컬 환경에서 실행하지 않았다(Linux 기능 회귀는 `#446`~`#448` 범위에서 WSL Ubuntu로 교차 확인함).

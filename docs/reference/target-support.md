# 타깃 지원표

0.1.5 기준이다. ●는 지원, ○는 제한적 지원, —는 미지원이다. 0.1.4 기능의 검증 근거는 [0.1.4 릴리스 게이트](../reports/release-validation/v0.1.4-release-gate.md), 0.1.5 공통 Map 구현의 검증 근거는 [0.1.5 릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md), [범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md)와 [0.1.5-w9 메모리 안전성 감사](../reports/memory-audits/0.1.5-w9-map-memory-safety.md)에 있다.

## 플랫폼

| 타깃 | 배포 아카이브 | CI 검증 |
| --- | :---: | --- |
| `x86_64-unknown-linux-gnu` | ● | 전체 테스트, 새니타이저 |
| `x86_64-pc-windows-msvc` | ● | 전체 테스트 |
| `aarch64-apple-darwin` | ● | 전체 테스트 |
| `aarch64-unknown-linux-gnu` | ● | 교차 컴파일, QEMU 실행 |
| `riscv64gc-unknown-linux-gnu` | ● | 교차 컴파일, QEMU 실행 |
| `wasm32-wasip2` | 해당 없음 | Wasmtime 실행 |

## 실행 방식

| 방식 | 백엔드 |
| --- | --- |
| `avocet test` | Cranelift JIT |
| `avocet build`, `avocet run` | Cranelift |
| `--release` | 호스트 실행 파일은 LLVM `-O3` 전용(기본값: 미지원 시 실패, `--allow-cranelift-fallback`으로 혼합·대체 허용). 비호스트 `--target`·`--emit-obj`·GPU는 Cranelift |
| `--target wasm32-wasip2` | 자체 WASM 방출기 |
| `--fat`, `--strict-gpu` | 호스트 백엔드와 PTX·SPIR-V·MSL 커널 |

## 언어 기능

| 기능 | 네이티브 | WASM |
| --- | :---: | :---: |
| 값 의미론, 리스트, 레코드, 열거형 | ● | ● |
| `Pool`/`Id` 기본 연산 | ● | ● |
| `Pool<Id<T>>`, `Pool<Id<T>?>` 원소 | ● | — |
| 튜플·enum·`Result`의 `Id<T>`, `Id<T>?` | ● | ● |
| `Pool` generation 소진 slot 폐기와 `E3026` | ● (`E3026`, source span, `kind`/`operation` 포함) | ● (`u32::MAX` slot 폐기, monotonic `u64` pool ID, `avocet.trap.code = 3026`) |
| 문자열 | ● | ○ 네이티브 `str` 메서드 전체(보간·연결·`split`·`lines`·`chars`·`trim` 계열·`replace`·검색·`slice`·`repeat`·`join`·비교·`to_upper`·`to_lower`·`pad_left`·`pad_right`·`parse_int`·`parse_float`) 지원. 명시적 형식 지정(`"{x:.2}"`)은 미지원 |
| 제네릭 | ● | ○ 직접·제네릭 트레이트 메서드(`mut self`·다중 바운드 포함)와 제네릭 `impl` 지원. 제네릭 타입의 WIT 노출은 미지원 |
| 계약 | ● | ○ 아래 설명 참고 |
| 구조적 `==`/`!=` | ● | ● |
| `?` 전파, `defer`, 전역·지역 `const` | ● | ○ `Option`·`Result` `?` 전파, `defer`(반복문·중첩 블록·조기 전파), 같은 모듈과 다른 모듈의 `const`(비유한 실수·가리기 포함) 지원 |
| 맵 생성, 조회, 변경 | ○ 공통 `MapValuePlan` 지원 타입 | ○ 지원하는 게스트 값 타입에 함수 값 포함. WIT 노출은 미지원 |
| 맵 `contains`, `get`, `remove`, `keys` (LANG-1) | ○ 공통 `MapValuePlan` 지원 타입 | ○ 지원하는 게스트 값 타입에 함수 값 포함. WIT 노출은 미지원 |
| 맵 순회 (LANG-1) | ○ 공통 `MapValuePlan` 지원 타입 | ○ 지원하는 게스트 값 타입에 함수 값 포함. WIT 노출은 미지원 |
| 리스트 `pop`, `insert`, `remove`, `clear` (LANG-3) | ● | ● |
| 수치 연산과 메서드 (LANG-4, [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)) | ● | ○ 아래 설명 참고 |
| 정수 범위와 `enumerate()` (LANG-5) | ● | ● |
| `@inline`, `@deprecated`, `@experimental` (LANG-6) | ● | ● |
| 함수 값과 클로저(`Id<T>`, `Id<T>?` 캡처 포함) | ● | ● 게스트 내부 지원. 공개 WIT 시그니처는 `E4017` ([WASM 함수 값](../design/codegen/wasm.md#wasm-함수-값)) |
| 다른 모듈의 함수·메서드·제네릭 호출 | ● | ● 진입 모듈 공개 시그니처에서 직접·간접으로 쓰는 다른 모듈의 공개 레코드·enum을 정규 모듈 경로 기반 WIT 이름으로 내보냄([WASM 설계](../design/codegen/wasm.md#interfaces-and-contracts)) |
| `async fn`과 `await` | ● | ● |
| `task.scope`, `task.timeout`, `task.sleep_ms` | ● | — |
| C와 Python FFI | ● | — |
| GPU 디스패치 | ● | — |

네이티브 C FFI의 동기 함수는 `ffi.addr_of` 지역 변수 출력 매개변수를 Cranelift와 LLVM Release에서 지원한다. 비동기 함수의 해당 사용은 아직 거부한다. 상세 제한은 [LLVM 설계](../design/codegen/llvm.md#known-limitations)를 따른다.

네이티브 맵(Cranelift JIT·Debug AOT, LLVM Release 및 양방향 혼합 모듈)은 `i64`·`bool`·`str` 키와 공통 [`MapValuePlan`](../design/memory/generic-map-value-storage.md)이 저장·해제를 기술할 수 있는 모든 구체 값 타입을 지원한다. 대표 타입 행렬(`T1`~`T22` 26개 구체 타입: `unit`, 모든 폭 정수·실수·`bool`, `time.Duration`, `str`, 레코드·튜플·제네릭/재귀 레코드, enum, `Option`, 중첩 `Option`, `Result`, 리스트·중첩 문자열 리스트·중첩 Map, 함수 값, `Id<T>`, `Id<T>?`)의 생성·삽입·`[]`·`get`·`contains`·교체·`remove`·`keys`·`len`·COW·해제·재배치와 `Id<T>?` Map의 `get`/`remove`(`none`·`Some(none)`·`Some(Some(id))` 3상태 구분, 24B 태그 상자)를 `avocet_map_*_v1` 공통 ABI로 검증했다([`collections_map_matrix_e2e.rs`](../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs), [`collections_map_ownership_e2e.rs`](../../crates/avocet-cli/tests/collections_map_ownership_e2e.rs), [`llvm_pools_and_maps_e2e.rs`](../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs), [`llvm_workspace_records_e2e.rs`](../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs)). 함수 값의 간접 호출 규약은 시그니처 안의 구체 레코드 필드와 enum payload까지 검사한다. 지원하지 않는 키 타입을 사용하는 시그니처는 네이티브 `check`·`run`·`build`에서 `E4017`이다. `wasm32-wasip2`는 [선형 메모리 Map](../design/codegen/wasm.md#wasm-map)의 값으로 게스트 내부 함수 값을 저장한다. 게스트가 해제할 수 없는 런타임 자원(예를 들어 `py.Object`, DB 핸들)을 맵에 담거나 호출 규약을 위반하면 `check`와 `build`가 소스 위치에 `E4017`을 보고한다. [맵 값 검증](../hotfix/completed/2026-12-26-native-map-unsupported-values.md) · [WASM 함수 값 검증](../hotfix/completed/2026-12-26-wasm-function-values.md)

엄격 LLVM Release는 직접 Map 순회와 `Map.enumerate()`에서 [빌린 순회 커서](../design/mir/iteration-plan.md#native-llvm-map-cursor)를 쓴다. JIT·Debug·WASM의 방문 집합과 COW 계약은 같다. WASM에서 실제 태스크 정지와 취소를 요구하는 `task.sleep_ms`와 `task.timeout`은 빌드에서 거부된다. [실행 및 할당 검증](../hotfix/completed/2026-12-26-llvm-map-borrowed-iteration.md)

Map 복사와 COW의 백엔드별 경로, 소유권 검사 및 성능 측정은 [Map COW trivial 값 복제](../hotfix/completed/2026-12-26-map-cow-trivial-clone.md)에 기록한다.

LANG-6 equality는 concrete 타입마다 생성한 MIR 비교 함수로 모든 backend에서 같은 결과를 낸다([DESIGN-FE-003](../design/frontend/structural-equality-lowering.md)). native(Cranelift JIT·AOT, LLVM Release)는 RFC-0019의 모든 비교 가능 타입과 직접 재귀 Record(`T?` field)를 지원한다. `wasm32-wasip2`도 Map을 포함해 같은 타입을 지원한다. 모든 비교 가능 scalar와 이를 담은 Enum·Optional·Result, 중첩 Record·Tuple·List, 단일·다중 재귀 Record, `Pool`/`Id` 핸들의 결과·평가 순서·진단 일치와 무할당·무RC 변경을 네 실행 경로에서 검증했고([`language_scalar_and_variant_equality_e2e.rs`](../../crates/avocet-cli/tests/language_scalar_and_variant_equality_e2e.rs), [`language_generated_equality_functions_e2e.rs`](../../crates/avocet-cli/tests/language_generated_equality_functions_e2e.rs)), Map은 네 실행 경로와 네이티브 다중 모듈 워크스페이스에서 검증했다. 7개 `value_eq_*.avo` 픽스처의 Nightly ASAN·LSan·LLVM `sanitize_address`와 `0.1.6` 대비 24개 동등 비교·18개 언어 기능 성능 및 최대 메모리 기준선은 [0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md)에 있다. Windows의 결과는 [Windows 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality-windows.md)에 있다. 자세한 설계·한계는 [`LANG-6 계획`](../design/mir/value-equality-plan.md#implementation-status)을 따른다.

`ffi.View<T>`, `ffi.PinGuard<T>`, `TaskHandle<T>`, `TaskScope`를 옵션·`Result`·튜플·레코드·enum·컬렉션·제네릭 값 안에 저장하는 것은 언어 규칙으로 금지되어, 모든 타깃(WASM 포함)에서 코드 생성 전에 `E6010`/`E2044`로 거부한다(`0.1.6-w6`, [명세 3장 규칙 8](../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)). 이전에는 네이티브만 `E4017`로 막았다.

Map 밖의 값 저장도 같은 방식의 행렬로 검증한다([`memory_storage_matrix_e2e.rs`](../../crates/avocet-cli/tests/memory_storage_matrix_e2e.rs), `0.1.6-w7`). 18개 대표 타입(스칼라, 좁은 정수, `f32`·`f64`, `bool`, `()`, `str`, `time.Duration`, `Id<T>`, 레코드, 제네릭 레코드, 튜플, enum, 리스트, 맵, 풀, 함수 값)과 그 옵션·`Result` 54개 타입을 지역 변수, 매개변수, 반환값, 레코드 필드, 튜플, enum payload, 리스트, 풀, 클로저 캡처 9개 위치에 두는 486칸 모두가 Cranelift JIT(엄격 할당 감사), Debug AOT, LLVM Release에서 같은 결과를 내고 거부되는 칸은 없다. LLVM Release는 모든 칸 함수를 직접 만든다. 크기가 0인 원소의 리스트(`[()]`)와 `[bool]`의 `push`도 LLVM이 하강한다. `()` 타입의 레코드·튜플 필드는 LLVM Release와 WASM에서 메모리를 쓰지 않는다. 이전에는 한 워드를 저장해 이웃 필드를 덮었다([`zero_sized_fields.avo`](../../tests/llvm_values/zero_sized_fields.avo)).

## 표준 라이브러리

| 모듈 | 네이티브 | WASI |
| --- | :---: | :---: |
| `std.fs`, `std.path`, `std.time`, `std.url`, `std.mime`, `std.math` | ● | ● |
| `std.io`의 `read_line`, `print`, `println` | ● | ● |
| `std.io`의 `eprint`, `eprintln` | ● | — |
| 비동기 파일 I/O | ● | — |
| `std.net`, `std.http`, `std.process`, `std.env` | ● | — |
| `std.par` | ● | ● 공통 MIR 반복문으로 실행 |
| `std.json`, `std.db`, `std.tensor` | ● | — |

함수마다의 지원 여부는 [연결 표](../../crates/avocet-hir/src/stdlib/bindings.rs)에 있고 `cargo xtask std verify-bindings`가 구현과 비교한다.

WASM 열은 0.1.1 이후 실행 픽스처와 예제를 `--target=wasm32-wasip2`로 검증한 결과다. 소스 위치를 찾을 수 있는 미지원 하강과 WIT 컴포넌트 ABI가 실을 수 없는 공개 시그니처 타입은 `build --target=wasm32-wasip2`와 `check --target wasm32-wasip2` 모두 소스 위치와 함께 `E4017`(human·AI-JSON)로 보고한다. WIT 공개 이름 충돌은 두 명령에서 `E4027`로 진단한다([WASM 설계](../design/codegen/wasm.md#interfaces-and-contracts)). 소스 위치가 없는 내부 오류와 도구 실패는 별도 오류로 남는다. `--target`을 생략한 `check`는 호스트 네이티브 타깃을 검사한다.

WASM의 트랩은 네이티브 실행 파일과 같은 메시지를 표준 오류에 쓰고 실행을 중단한다. 예를 들어 잘못된 시프트는 `avocet runtime error: E3024 invalid_shift_count at 2:18: 9 (i64) for u8 (8-bit operand)`다. 네이티브 메시지 끝의 `(trap_id=…, call_site=…)`는 없다. 소스 위치는 수치 트랩(`E3020`, `E3021`, `E3024`, `E3025`)과 경계 초과(`E3023`)에 있다. `main`과 `print`가 없는 라이브러리 모듈은 WASI를 요구하지 않도록 메시지를 쓰지 않으며, 호스트 backtrace의 함수 이름과 코어 모듈의 전역으로 코드를 확인한다. 안전하게 하강하지 못하는 불변식 조건은 빌드 전에 거부한다. [WASM 트랩 진단](../design/codegen/wasm.md#wasm-트랩-진단)

WASM의 RFC-0022 수치 연산은 모든 정수 폭의 검사 산술, `~`·`&`·`^`·`|`·`<<`·`>>`와 복합 대입, `abs`·`min`·`max`·`clamp`, 부동소수점 `sqrt`, 부동소수점 산술·비교와 특수값, `i64`·`u64`·`f32`·`f64`를 포함한 명시적 변환이 네이티브와 같은 결과와 트랩 코드를 낸다. 모든 수치 타입의 출력과 보간, `to_str`, `to_fixed`의 문자열도 네이티브와 같다. 보간의 명시적 형식 지정(`"{x:.2}"`, `"{n:5}"`)은 모든 타입에서 빌드 오류로 거부한다.

백엔드별 이유는 [LLVM](../design/codegen/llvm.md), [WASM](../design/codegen/wasm.md) 설계에 있다.

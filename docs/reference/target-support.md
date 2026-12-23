# 타깃 지원표

0.1.4 기준이다. ●는 지원, ○는 제한적 지원, —는 미지원이다. 0.1.4 기능의 검증 근거는 [0.1.4 릴리스 게이트](../reports/release-validation/v0.1.4-release-gate.md)에 있다.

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
| `--release` | LLVM. 지원하지 않는 함수는 Cranelift |
| `--target wasm32-wasip2` | 자체 WASM 방출기 |
| `--fat`, `--strict-gpu` | 호스트 백엔드와 PTX·SPIR-V·MSL 커널 |

## 언어 기능

| 기능 | 네이티브 | WASM |
| --- | :---: | :---: |
| 값 의미론, 리스트, 레코드, 열거형 | ● | ● |
| `Pool`/`Id` 기본 연산 | ● | ● |
| `Pool` generation 소진 slot 폐기와 `E3026` | — 구현 예정 | — 구현 예정 |
| 문자열 | ● | ○ 보간과 연결. `split`, `trim`, `chars` 같은 메서드와 실수·`u64` 형식화는 미지원 |
| 제네릭 | ● | ○ 트레이트 메서드 호출 미지원 |
| 계약 | ● | ○ 아래 설명 참고 |
| 구조적 `==`/`!=` | ○ 지원된 native plan 유형 | ○ scalar·Record/Tuple 일부; Map 미지원 |
| `?` 전파, `defer`, 전역 `const` | ● | — |
| 맵 생성, 조회, 변경 | ○ 값 타입 제한 | — |
| 맵 `contains`, `get`, `remove`, `keys` (LANG-1) | ○ 값 타입 제한 | — |
| 맵 순회 (LANG-1) | ○ 값 타입 제한 | — `E4017` |
| 리스트 `pop`, `insert`, `remove`, `clear` (LANG-3) | ● | — `E4017` |
| 수치 연산과 메서드 (LANG-4, [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)) | ● | ○ 아래 설명 참고 |
| 정수 범위와 `enumerate()` (LANG-5) | ● | ○ 리스트와 범위. 맵과 `str.chars()`는 미지원 |
| `@inline`, `@deprecated`, `@experimental` (LANG-6) | ● | ● |
| 함수 값과 클로저 | ● | — |
| `task.scope`와 비동기 | ● | — |
| C와 Python FFI | ● | — |
| GPU 디스패치 | ● | — |

네이티브 맵의 값은 단어 크기 스칼라, `str`, 스칼라와 `str`의 리스트, 맵, 함수 값, Python 핸들이다.

LANG-6 equality는 concrete 타입마다 생성한 MIR 비교 함수로 모든 backend에서 같은 결과를 낸다([DESIGN-FE-003](../design/frontend/structural-equality-lowering.md)). native(Cranelift JIT·AOT, LLVM Release)는 RFC-0019의 모든 비교 가능 타입과 직접 재귀 Record(`T?` field)를 지원한다. `wasm32-wasip2`는 Map equality와 재귀 field가 여럿인 Record의 비교에서 비교 위치에 `E4017`을 낸다. ownership/performance instrumentation은 아직 완료되지 않았다. 자세한 테스트 범위는 [`LANG-6 계획`](../design/mir/value-equality-plan.md#implementation-status)을 따른다.

0.1.4-w9 기준으로 LLVM Release는 스칼라·문자열·스칼라/문자열 리스트·중첩 Map, `str?`, `Id<T>` 및 niche `Id<T>?` Map 값에 v1 Map 런타임 ABI를 사용한다. LLVM 인덱스 조회, `get`, `contains`, `keys`, `len`, `remove`, COW 및 drop은 해당 lowering이 지원하는 레이아웃에서 검증했다. `get`은 `Entry?`에서 hit, 저장된 `none`, missing key를 구분한다. `Id<T>?` Map의 `get`은 결과 타입 `Id<T>??`가 현재 native lowering에서 `E4017`로 거부되어 미지원이다. 전체 복합 연산 행렬도 미완료다. Id 값은 trivial 16-byte descriptor를 사용한다. 새 공통 descriptor 경로의 `Entry?`, direct `Entry`, `(i64, str)`, `Result<i64, str>`, fixture enum, `Map<i64, List<str>>`, `Map<i64, Map<i64, str>>`는 지원되는 각 fixture 연산을 strict JIT audit와 실제 LLVM Release에서 검사한다. direct/optional Record·tuple·Result·enum·`List<str>`·nested Map 값의 owned `get`/`remove` 결과도 회귀에 포함한다. 지원된 LLVM 경로와 혼합 Cranelift/LLVM workspace 경계는 [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs) 및 [`week94_llvm_workspace_e2e.rs`](../../crates/avocet-cli/tests/week94_llvm_workspace_e2e.rs)에서 추적한다. Map 순회는 WASM에서 계속 미지원이며 iterable source에 `E4017`을 보고한다.

## 표준 라이브러리

| 모듈 | 네이티브 | WASI |
| --- | :---: | :---: |
| `std.fs`, `std.path`, `std.time`, `std.url`, `std.mime` | ● | ● |
| `std.io.read_line` | ● | ● |
| 비동기 파일 I/O | ● | — |
| `std.net`, `std.http`, `std.process`, `std.env` | ● | — |
| JSON, DB | ● | — |

WASM 열은 0.1.1의 실행 픽스처와 예제를 `--target=wasm32-wasip2`로 빌드한 결과다. 지원하지 않는 함수 값은 `E4017`로, 나머지는 함수와 연산의 이름을 담은 빌드 오류로 보고한다. `check`는 타깃을 받지 않으므로 이 오류는 `build`에서만 보인다.

WASM의 트랩은 소스 위치와 진단 필드 없이 실행을 중단한다. `requires`·`ensures`·`assert` 위반(`E3012`), 0으로 나누기(`E3020`), 정수 오버플로(`E3021`), 경계 초과(`E3023`), 잘못된 시프트 횟수(`E3024`), 잘못된 `clamp` 경계(`E3025`)는 코드 이름을 가진 함수에서 종료하므로 호스트 backtrace로 코드를 확인할 수 있다. `E3023`만 실패한 값과 위치를 전역에 남긴다. `old(...)`, `invariant`, 실수 조건이 있는 계약은 빌드에 실패한다. [기술 부채](../roadmap/technical-debt.md)

WASM의 RFC-0022 수치 연산은 모든 정수 폭의 검사 산술, `~`·`&`·`^`·`|`·`<<`·`>>`와 복합 대입, `abs`·`min`·`max`·`clamp`, 부동소수점 산술·비교와 특수값, `i64`·`u64`·`f32`·`f64`를 포함한 명시적 변환이 네이티브와 같은 결과와 트랩 코드를 낸다. `f32`·`f64`·`u64`의 출력과 보간, `to_fixed`, 실수 `to_str`, 전역 `const` 참조는 빌드 오류로 거부한다.

백엔드별 이유는 [LLVM](../design/codegen/llvm.md), [WASM](../design/codegen/wasm.md) 설계에 있다.

---
title: Cranelift 백엔드
id: DESIGN-CG-003
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-30
related: [ARCH-COMP-001, DESIGN-CG-002, ADR-0003]
---

# Cranelift 백엔드

## Overview

[리스트 읽기·쓰기 범위 위반](../../adr/0014-list-index-write-bounds.md)은 공통 CFG의 원본 대괄호 위치와 인덱스·길이를 전달한다. AOT 헬퍼는 101로 종료한다. JIT는 기존 트랩 전파 경로로 호스트에 복귀하고, 모든 테스트가 끝난 뒤 [진단](../../../crates/avocet-codegen-cranelift/src/runtime.rs)을 만든다. [회귀 테스트](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)

`test`의 JIT와 Debug의 AOT를 담당하고, Release에서 LLVM이 하강하지 못하는 함수를 만든다. JIT와 AOT는 같은 하강 코드를 사용하며 결과를 메모리에 올리는지 오브젝트로 쓰는지만 다르다.

## Algorithms

- **소유권 CFG 단일 경로.** 모든 사용자 함수·메서드·`test` 본문을 소유권 분석이 끝난 CFG MIR로만 하강한다. `requires`/`ensures`/`old(...)`도 [MIR 함수](../mir/contract-clauses.md)로 하강하고, `std.par`의 SIMD·GPU·스칼라 커널은 CFG 안에서 직접 하강한다([`support/par.rs`](../../../crates/avocet-codegen-cranelift/src/support/par.rs)). 레거시 트리 방출기는 제거했다. 내장 함수 `std.par.zip_map`의 `requires`는 래퍼 없이 호출 앞의 MIR `check_requires`로 검사한다.
- **계약 래퍼.** `requires`만 있고 인자를 제자리에서 갱신하는 함수는 호출이 없는 본문 경로를 쓴다. [`support/contracts.rs`](../../../crates/avocet-codegen-cranelift/src/support/contracts.rs)의 래퍼가 본문 앞에서 `requires`를 검사한다. 다른 계약은 모두 CFG에서 검사한다.
- **JIT.** `test` 블록을 실행한다. 런타임 함수는 프로세스 안의 심볼로 등록하고([`jit/symbols.rs`](../../../crates/avocet-codegen-cranelift/src/jit/symbols.rs)), C 라이브러리는 실행할 때 연다. JIT 코드 할당은 서로 가까운 주소를 보장하지 않으므로 함수 참조를 근접 배치로 취급하지 않는다. x86-64에서는 주소 크기 재배치를 사용해 32비트 상대 호출의 거리 제한을 피한다. [재배치 회귀 테스트](../../../crates/avocet-codegen-cranelift/src/jit/far_module.rs)
- **AOT.** 재배치 가능한 오브젝트와 문자열 구역을 만들고 시스템 링커로 런타임과 묶는다.
- **Windows AOT 링크.** Debug와 LLVM 혼합 Release, 단일 파일과 작업 공간 빌드는 같은 [`linker.rs`](../../../crates/avocet-codegen-cranelift/src/linker.rs) 경로에서 [`msvc.rs`](../../../crates/avocet-codegen-cranelift/src/msvc.rs)가 찾은 SDK와 CRT 라이브러리를 사용한다. 링커는 LLVM의 `lld-link`를 찾으면 그것을 쓰고, 없으면 MSVC `link.exe`를 쓴다. `AVOCET_LINKER`의 `lld`와 `msvc`는 하나를 강제하며, `lld`인데 찾지 못하거나 다른 값이면 오류다. 두 링커에 같은 인수를 넘긴다. 생성한 C ABI `main`은 `avocet_user_main`의 64비트 결과를 32비트 종료 코드로 돌려주며, MSVC CRT 시작 코드가 이를 호출한다. 개발 트리와 배포 패키지 모두 `avocet_rt.lib` 정적 라이브러리를 링크하며 Windows에서 `rustc`로 대체하지 않는다. 패키지는 실행 파일 옆 `avocet-runtime/avocet_rt.lib`를 포함한다. `LIB`는 도구 탐색 결과를 쓰고 `[native]`와 `-L`, `-l`, `[[native.build]]`의 라이브러리를 전달한다. 경로와 긴 인수 목록은 UTF-16 응답 파일로 넘긴다.
- **Windows 런타임의 시스템 라이브러리와 CRT.** [`windows-native-static-libs.txt`](../../../crates/avocet-codegen-cranelift/src/windows-native-static-libs.txt)는 `cargo rustc -p avocet-rt --release --lib -- --print native-static-libs`의 출력 순서를 보존한다. Rust 1.101.0 MSVC에서 `bcrypt`, `advapi32`, `kernel32`, `ntdll`, `userenv`, `ws2_32`, `dbghelp`, `synchronization`과 `/defaultlib:msvcrt`가 나왔다. `msvcrt`는 동적 MSVC CRT를 선택한다. 배포 스크립트는 해당 도구체인으로 목록을 다시 조회해 불일치하면 패키징을 중단한다. 도구체인이나 런타임 의존성을 바꾸면 출력과 CRT를 다시 확인해야 한다.
- **Windows 이름 기반 라이브러리.** 기존 `rustc -l`과 같이 각 `-L native` 디렉터리를 순서대로 살피고, 각 디렉터리에서 `<이름>.lib`, `lib<이름>.dll.a`, `lib<이름>.a` 순으로 찾는다. 기준은 [rustc의 `try_find_native_dynamic_library`](https://github.com/rust-lang/rust/blob/main/compiler/rustc_codegen_ssa/src/back/link.rs)이며 Rust 1.101.0의 실제 링커 인수로 디렉터리 우선순위와 확장자가 붙은 이름도 확인했다. `-l foo.lib`는 `foo.lib.lib`를 찾는다. 찾지 못하면 `<이름>.lib`를 링커에 넘겨 SDK와 `LIB`에서 찾게 한다. 중복 이름은 기존 `NativeLibs`가 처음 한 번만 남기며, `[[native.build]]`의 명시적 파일은 이름 탐색 없이 입력 파일로 뒤에 전달한다. `rustc`가 사용하던 `/NXCOMPAT`, `/OPT:REF,NOICF`를 유지한다. 이전 Rust shim은 Avocet 오브젝트를 `link-arg`로 뒤에 넘겼지만 직접 링크는 C `main`이 있는 오브젝트를 런타임과 라이브러리보다 앞에 둔다. 이전 Rust 진입점의 `force_link`는 전체 런타임 심볼을 유지했지만 직접 링크는 오브젝트가 참조한 심볼을 정적 라이브러리에서 읽는다. C·C++ 패키지와 FFI의 Debug·Release 회귀로 이 순서를 검증한다.
- **호스트 런타임 선택.** `AVOCET_RT_DIR`을 지정하면 그 디렉터리만 쓰며 찾지 못하면 오류다. 실행 파일 옆 `avocet-runtime`은 Debug·Release가 공유하는 배포용 런타임이다. 그 밖에는 실행 파일이 속한 Cargo 타깃 디렉터리, `CARGO_TARGET_DIR`, 현재 디렉터리의 가장 가까운 `target` 순으로 하나를 고르고 다른 타깃과 섞지 않는다. 선택한 타깃에서 요청한 프로그램 프로필을 먼저 찾고 없으면 같은 타깃의 다른 프로필로 대체한다. 프로필 사이의 선택에는 수정 시각을 쓰지 않는다. 한 프로필 안에서는 가장 최근에 수정된 런타임을 고른다. 런타임을 고친 뒤 테스트만 빌드하면 Cargo가 해시 이름의 파일만 갱신하기 때문이다. 시각이 같으면 해시 없는 이름, 프로필 루트·정렬된 `build/avocet-rt/*/out`·`deps`의 순서, 이름의 사전순으로 정한다. 명시 경로와 배포본은 공통 런타임이므로 프로필 대체로 표시하지 않는다. 런타임의 선택과 대체는 `--verbose`에 표시하고 작업 공간 캐시의 입력에도 포함한다.
- **사용하지 않는 런타임의 제외.** 런타임에는 HTTP, TLS, GPU처럼 대부분의 프로그램이 부르지 않는 코드도 있다. Windows는 `/OPT:REF`, Linux와 비호스트 ELF 타깃은 `-Wl,--gc-sections`, macOS는 `-Wl,-dead_strip`으로 참조하지 않는 구역을 뺀다.
- **배포용 런타임.** [`package-release.py`](../../../tools/package-release.py)는 정적 라이브러리만 Cargo 프로필 `package-runtime`(fat LTO, 코드 생성 단위 1개)으로 빌드한다. 같은 크레이트를 `rlib`로도 만들면 Cargo가 LTO를 적용하지 않으므로 따로 빌드한다. Linux에서는 `strip --strip-debug`로 Rust 라이브러리의 디버그 정보를 뺀다. 함수 이름은 남고, Avocet이 만드는 코드에는 원래 디버그 정보가 없다. 개발 트리의 런타임에는 둘 다 적용하지 않으므로 실행 파일이 더 크다. 배포 스모크는 `println` 실행 파일이 1,000,000바이트를 넘으면 실패한다. [측정](../../reports/benchmarks/0.1.8-w12-native-link.md)
- **작업 공간 오브젝트.** 빌드 전 네이티브 검사가 구한 내보내기(`native_codegen_selection`)를 `BuildOptions::native_exports`로 받으면, 모든 모듈이 수렴한 내보내기를 보므로 모듈을 한 번씩 CPU 수만큼 병렬로 컴파일한다. 받지 않으면(명시한 네이티브 타깃 등) 의존 순서대로 컴파일하고, 뒤 모듈의 내보내기를 부르는 모듈을 수렴할 때까지 다시 컴파일한다. 두 방식의 오브젝트는 미정의 심볼의 선언 순서만 다르다.
- **네이티브 검사의 고정점.** 제네릭 본문이 있으면 내보내기가 바뀌지 않을 때까지 모든 모듈을 다시 선택한다. 두 번째 패스부터는 호출하는 이름들의 가져온 내보내기·함수·메서드가 지난 선택과 같은 모듈을 다시 선택하지 않는다. 선택은 가져온 항목을 호출 대상 이름으로만 읽는다.
- **값 슬롯.** 지역 변수와 임시 값마다 [`cfg/slots.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/slots.rs)의 슬롯을 하나 둔다. 쓰기가 한 번이고 그 쓰기가 모든 읽기를 지배하면 SSA `Value`를 그대로 보관하고, 나머지만 Cranelift `Variable`로 만든다. Cranelift 0.116은 변수마다 블록 번호까지의 표를 가지므로, 중간 결과를 모두 변수로 만들면 긴 함수의 시간과 메모리가 길이의 제곱으로 는다([측정](../../reports/benchmarks/large-function-policy-windows.md)). 대입 밖에서 값을 바꾸는 곳(복합 대입, 쓰기 시 복사, 호출 뒤에 다시 읽는 `mut` 인자, 합친 재사용 토큰)은 모두 두 번째 쓰기로 센다. 비동기 본문은 중단할 때 모든 값을 프레임에 저장하고 되읽으므로 전부 변수다.
- **쓰지 않는 결과의 적재 제거.** 런타임 함수가 out 슬롯에 돌려준 값을 프로그램이 버려도 하강 코드는 그 값을 읽고, Cranelift 0.116은 결과를 쓰지 않는 적재도 기계어로 만든다. 그래서 CFG 본문의 CLIF를 완성한 뒤 [`support/unused_loads.rs`](../../../crates/avocet-codegen-cranelift/src/support/unused_loads.rs)가 쓰이지 않는 적재와 그 결과만 쓰던 순수 명령을 제거한다. 대상은 함수 자신의 스택 슬롯 범위 안을 읽는 적재뿐이다. 다른 메모리의 적재는 트랩할 수 있으므로 남긴다. 함수 캐시의 키는 제거한 뒤의 CLIF로 계산하므로 캐시 신원은 바뀌지 않는다. LLVM은 `-O3`가 같은 적재를 제거한다.
- **풀 호출 지점과 쓰기 시 복사의 본 경로.** Cranelift 0.116은 분기 확률을 모르므로 드문 경로를 cold 블록으로 표시해 본 경로가 점프 없이 이어지게 한다. 풀 ID 검사는 상태가 0이 아닐 때만 cold 블록으로 가고, 결과 `bool`은 분기 전에 계산해 합류 블록에 매개변수를 두지 않는다. 쓰기 시 복사는 공유된 객체를 복사하는 경로 전체(성공·실패)가 cold이고, 실패하면 합류하지 않고 트랩으로 반환하며, 이전 객체를 먼저 놓은 뒤 복사본을 읽어 두 값이 함께 살아 있지 않게 한다. 128비트 ID는 `isplit`으로 두 워드로 나눈다. trivial 1-word 원소의 `Pool.set`은 [단어 진입점](../memory/pool-and-handle.md#performance-considerations)을 부르고 `ARENA_INVALID`만 트랩으로 보낸다. [hotfix](../../hotfix/completed/2026-12-25-value-storage-performance-regressions.md)
- **증분 컴파일.** 함수마다 위치를 제외한 MIR의 지문을 계산하고, `(모듈, 심볼, 지문)`으로 오브젝트를 기억한다. 바뀐 함수만 다시 만든다.

## Invariants

- MIR의 소유권 명령을 그대로 옮긴다. 별도로 해제를 추가하지 않는다.
- 쓰지 않는 적재를 제거해도 호출, 저장, 상태 검사 분기, 트랩은 남긴다. 해제할 값은 해제 호출의 인자이므로 그 적재도 남는다.
- 정수 산술은 [공통 검사 하강 계약](value-representation.md)을 따르며 계약식, FBIP 고유 인자 경로 및 `std.par` 정수 합에도 검사를 보존한다.
- `u64`는 소유권 CFG에서도 한 워드로 전달하며 값의 타입을 유지해 64비트 리터럴과 부호 없는 출력 형식을 보존한다.
- 옵션과 `Result`는 레코드 필드, 튜플 원소, 리스트 원소, enum 페이로드, 다른 옵션·`Result`의 페이로드에서도 자신의 상자(payload가 한 워드면 16바이트, 두 워드면 24바이트)를 가리키는 한 워드다(`none`은 0). `Id<T>?`는 상자 없이 두 워드를 차지한다. 소유자의 스캐너는 그 상자를 상자 타입의 스캐너로 해제한다.
- 레코드·튜플·태그 상자는 필드 정렬과 관계없이 8바이트 정렬로 할당하고 해제한다. 쓰기 시 복사도 같다.
- 레코드의 튜플 필드는 바인딩이 만든 워드 튜플을 가리킨다. 좁은 정수 원소도 워드로 저장하고 읽는다.
- 값을 바꾸는 하강 코드를 추가하면 `cfg/slots.rs`의 `for_each_update`에도 추가한다. 빠뜨리면 `Value` 슬롯의 두 번째 쓰기에서 컴파일러가 중단되고, 지배하지 않는 읽기는 Cranelift 검증기가 거부한다.
- JIT와 AOT의 관찰 가능한 결과가 같다.
- JIT 트랩은 진단에 쓸 실행 시점의 값(호출 위치, 리스트 인덱스·길이·위치, 시프트 횟수, `clamp` 경계)을 `Trap` 하나에 담는다. 트랩이 난 스레드가 그 자리에서 담고, 태스크와 테스트의 경계에서는 `Trap` 전체를 넘긴다. 진단은 다른 스레드에서 다른 테스트가 끝난 뒤 만들므로 스레드 지역 상태를 읽지 않는다. [회귀 테스트](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)
- 수치 트랩 `E3020`, `E3021`, `E3024`, `E3025`의 위치는 함수별 데이터 표에 둔다. 기계어는 트랩 번호로 표를 조회하므로 줄만 이동해도 함수 캐시를 재사용하면서 새 위치를 보고한다. [`trap_sites.rs`](../../../crates/avocet-codegen-cranelift/src/support/trap_sites.rs) · [회귀 테스트](../../../crates/avocet-cli/tests/packages_object_cache_e2e.rs)
- 지문에는 코드에 영향을 주는 모든 입력이 들어간다. 소스 위치는 들어가지 않는다.
- 호스트 대상의 `check`, `run`, `build`는 [공통 사전 검사](../../../crates/avocet-codegen-cranelift/src/support/project.rs)에서 모듈별 선택 결과가 안정될 때까지 분석한다. 지원되는 FBIP 경로를 포함해 사용할 수 있는 경로가 없는 본문은 [ADR-0008](../../adr/0008-native-check-rejected-bodies.md)에 따라 `E4017`로 보고한다.

## Testing and Verification

[`crates/avocet-codegen-cranelift/tests`](../../../crates/avocet-codegen-cranelift/tests)가 JIT, AOT, FFI, 증분 빌드를 검사한다. CI는 같은 테스트 일부를 ASAN에서 실행한다. [`language_ui_fixtures_and_native_values_e2e.rs`](../../../crates/avocet-cli/tests/language_ui_fixtures_and_native_values_e2e.rs)는 `tests/ui/pass`의 모든 픽스처를 엄격 할당 감사로 실행하고, 리터럴 패턴과 중첩 옵션·`Result` 픽스처를 `run`·Debug·Release에서 비교한다. 버린 결과의 부작용·오류 검사·해제는 [`memory_pool_id_layout_e2e.rs`](../../../crates/avocet-cli/tests/memory_pool_id_layout_e2e.rs)와 [`discarded_results.avo`](../../../tests/llvm_values/discarded_results.avo)가 검사한다. 어떤 값이 변수로 남는지는 `cfg/slots.rs`의 단위 테스트가 확인한다.

## Implementation Status

네이티브에서 지원하는 모든 언어 기능을 실행한다.

## Known Limitations

- `Map.get`·`remove`, `Pool.get`·`remove`, `List.pop`의 결과는 버려도 `Optional`을 만드는 데 쓰이므로 적재와 상자 할당이 남는다.
- 여러 번 쓰는 변수는 여전히 변수×블록 크기의 표를 만든다. 반복문이 많은 함수는 반복문마다 유도 변수가 하나 남는다.
- 반복문 머리를 정렬하지 않고 Intel JCC erratum(32바이트 경계를 걸치는 분기)도 피하지 않는다. 그래서 그 영향을 받는 CPU(예: Coffee Lake)에서는 같은 반복문이 함수 위치만 바뀌어도 6~15% 느려지거나 빨라진다. Cranelift 측정은 위치를 바꾼 여러 빌드로 판단한다.
- 작업 공간 빌드 캐시의 키, 무효화, 경고 재출력은 [DESIGN-TOOL-005](../tooling/workspace-build-cache.md)가 정한다. 빌드 사이에 유지되는 함수 캐시는 [DESIGN-CG-007](object-cache.md)이 정한다.
- Linux의 `cc` 링크는 `AVOCET_CC`가 없고 `ld.lld`가 있으면 `-fuse-ld=lld`를 쓴다. 개발 트리의 55MB 정적 런타임을 GNU ld보다 몇 배 빨리 링크한다.

## Related Documents

[ABI 하강](abi-lowering.md) · [LLVM Release](llvm.md) · [증분 빌드 측정](../../reports/benchmarks/week24-incremental-build-10k-lines.md)

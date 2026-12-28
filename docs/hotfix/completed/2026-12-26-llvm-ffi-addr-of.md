# Hotfix: LLVM의 ffi.addr_of 하강

상태: `complete` | 담당: `Codex` | 작성일: `2026-12-26`

## 문제

### 현재 동작

`ffi.addr_of`를 쓰는 함수를 LLVM이 하강하지 못해 기본 `--release` 빌드가 실패한다.

### 기대 동작

C 출력 매개변수에 `ffi.addr_of`를 쓰는 프로그램이 `--allow-cranelift-fallback` 없이 `--release`로 빌드되고 Debug와 같은 결과를 낸다.

### 재현

Windows SDK의 `um/winsqlite/winsqlite3.h`를 임의의 폴더에 `sqlite3.h`로 복사한 뒤 실행한다.

```sh
avocet run --release examples/ffi/sqlite_query.avo -I <폴더> -l winsqlite3
```

```text
error: AOT build failed: LLVM Release cannot lower 4 of 9 functions:
  4  operation 'ffi.addr_of': total_score, top_player, run_query, +1 more
```

`--allow-cranelift-fallback`을 붙이면 `total score = 100`, `best player = grace`를 출력한다.

2026-12-26 현재 작업 트리에서 `cargo build -p avocet-cli --bin avocet`으로 다시 빌드한 후 Windows SDK 헤더를 임시 `sqlite3.h`로 복사해 재현했다. Debug는 `sqlite 3.53.4`, `total score = 100`, `best player = grace`를 출력했고, Release는 위와 같이 종료 코드 2로 실패했다.

## 영향과 원인

- 영향: 출력 매개변수를 쓰는 C FFI의 LLVM Release 빌드. JIT과 Debug는 정상이다.
- 원인: [`avocet-codegen-mlir`](../../../crates/avocet-codegen-mlir/src/lower.rs)에 `ffi.addr_of` 처리가 없다. Cranelift는 [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/places.rs)에서 대상 지역 변수를 스택 슬롯에 두고 그 주소를 넘긴다.
- 두 번째 원인: LLVM의 C 호출 인자 타입 판정이 문자열 리터럴 `MirOperand::ConstStr`를 빠뜨려 `"42".as_c_str()`가 있는 `atoi` 호출도 거부했다. 정적 문자열 객체는 런타임의 `pin_enter`·`pin_exit`에서 즉시 반환한다.
- 구분: [LLVM 설계](../../design/codegen/llvm.md#known-limitations)에 기록된 구현 제한이다.
- Cranelift는 주소를 넘기는 지역 변수에 8바이트 슬롯을 두며 좁은 정수 지역 변수를 워드로 확장한다. 수정 전 C `frexp`가 `i32`에 -4를 쓰면 상위 바이트가 0으로 남아 4294967292로 읽혔다. 두 백엔드는 이제 선언된 폭으로 읽어 부호 또는 0 확장한다. 한편 `i64` 변수에 C가 4바이트만 쓰면 상위 바이트를 보존한다.

## 범위

### 포함

- `mut` 지역 변수에 대한 `ffi.addr_of`의 LLVM 하강, 좁은 정수 출력 보정, 문자열 리터럴 C 인자와 관련 테스트의 폴백 옵션 제거.

### 제외

- 필드·원소의 주소, WASM의 C FFI, [Python FFI 브리지](2026-12-26-llvm-python-ffi-bridge.md).

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 C FFI 절.
- 설계: [FFI](../../design/runtime/ffi.md), [LLVM](../../design/codegen/llvm.md), [RFC-0004](../../rfcs/0004-zero-cost-ffi.md), [ADR-0026](../../adr/0026-strict-llvm-release-policy-and-async-lowering.md).
- 기존 회귀 테스트: [`release_ffi_and_gpu_e2e.rs`](../../../crates/avocet-cli/tests/release_ffi_and_gpu_e2e.rs).

## 수정 계획

1. [x] Cranelift의 슬롯 생성, 초기값 저장, 호출 뒤 다시 읽기, 해제 순서를 확인한다.
2. [x] LLVM에서 대상 지역 변수를 메모리에 두고 주소를 넘긴다. C가 쓴 값을 이후의 모든 읽기가 보게 한다.
3. [x] 외부 헤더가 필요 없는 회귀 테스트를 추가한다. 포인터와 스칼라 출력, 반복 호출, 분기 뒤 읽기를 포함한다.
4. [x] `ffi.addr_of` 때문에 붙인 폴백 옵션을 테스트에서 제거하고 LLVM 설계의 제한 목록을 고친다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 명령 | 폴백 없이 Debug와 같은 출력 | 수정 전 Debug 성공·Release 종료 코드 2, 수정 후 두 모드 동일 |
| 최적화 안전성 | `cargo nextest run -p avocet-cli --test llvm_ffi_addr_of_e2e` | 호출 뒤 읽기가 C가 쓴 값과 같음 | 4개 통과: 포인터·스칼라·반복·분기·별칭·defer 및 IR |
| 관련 회귀 | `cargo nextest run -p avocet-codegen-mlir` 및 `beta3_release_qa_e2e`의 C FFI 2개 | 새 실패 0건 | MLIR 47개, C FFI 2개 통과 |
| 포맷·문서 검사 | `cargo fmt --check`, `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 통과 (368개 Markdown) |

## 위험과 복구

- 회귀 가능성: 주소가 노출된 변수를 LLVM이 레지스터 값으로 최적화하면 C가 쓴 값을 놓친다. 별칭 속성(`noalias`, TBAA)도 확인한다.
- 복구: 하강을 되돌리면 명시적 빌드 실패와 폴백 옵션으로 돌아간다.

## 결과

수정 전 Nextest에서 문자열 리터럴과 포인터 출력의 LLVM 거부 및 Cranelift의 음수 출력 오류를 확인했고 수정 후 통과했다. 중복 별칭·defer 픽스처는 수정 전 빌드된 CLI에서 LLVM의 `ffi.addr_of` 거부를 별도로 확인하고 수정 후 두 모드에서 실행했다. SQLite도 지정된 Windows SDK 헤더로 두 모드를 비교했다. 비동기 사용은 명시적으로 실패하며, Linux·macOS 실행은 이번에 검증하지 않았다. 전체 워크스페이스 회귀는 지시대로 실행하지 않았다.

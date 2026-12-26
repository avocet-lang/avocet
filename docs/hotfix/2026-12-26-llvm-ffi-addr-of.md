# Hotfix: LLVM의 ffi.addr_of 하강

상태: `draft` | 담당: `Codex` | 작성일: `2026-12-26`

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

## 영향과 원인

- 영향: 출력 매개변수를 쓰는 C FFI의 LLVM Release 빌드. JIT과 Debug는 정상이다.
- 원인: [`avocet-codegen-mlir`](../../crates/avocet-codegen-mlir/src/lower.rs)에 `ffi.addr_of` 처리가 없다. Cranelift는 [`jit.rs`](../../crates/avocet-codegen-cranelift/src/jit.rs)에서 대상 지역 변수를 스택 슬롯에 두고 그 주소를 넘긴다.
- 구분: [LLVM 설계](../design/codegen/llvm.md#known-limitations)에 기록된 구현 제한이다.

## 범위

### 포함

- `mut` 지역 변수에 대한 `ffi.addr_of`의 LLVM 하강과 관련 테스트의 폴백 옵션 제거.

### 제외

- 필드·원소의 주소, WASM의 C FFI, [Python FFI 브리지](2026-12-26-llvm-python-ffi-bridge.md).

## 관련 계약과 설계

- 명세: [영문](../spec/avocet-spec.md)·[한국어](../spec/avocet-spec.ko.md)의 C FFI 절.
- 설계: [FFI](../design/runtime/ffi.md), [LLVM](../design/codegen/llvm.md), [RFC-0004](../rfcs/0004-zero-cost-ffi.md), [ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md).
- 기존 회귀 테스트: [`beta3_release_qa_e2e.rs`](../../crates/avocet-cli/tests/beta3_release_qa_e2e.rs).

## 수정 계획

1. [ ] Cranelift의 슬롯 생성, 초기값 저장, 호출 뒤 다시 읽기, 해제 순서를 확인한다.
2. [ ] LLVM에서 대상 지역 변수를 메모리에 두고 주소를 넘긴다. C가 쓴 값을 이후의 모든 읽기가 보게 한다.
3. [ ] 외부 헤더가 필요 없는 회귀 테스트를 추가한다. 포인터와 스칼라 출력, 반복 호출, 분기 뒤 읽기를 포함한다.
4. [ ] `ffi.addr_of` 때문에 붙인 폴백 옵션을 테스트에서 제거하고 LLVM 설계의 제한 목록을 고친다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 명령 | 폴백 없이 Debug와 같은 출력 | 미실행 |
| 최적화 안전성 | 호출 전후로 값을 읽는 새 테스트를 `--release`로 실행 | 호출 뒤 읽기가 C가 쓴 값과 같음 | 미실행 |
| 관련 회귀 | `cargo nextest run -p avocet-codegen-mlir`과 `avocet-cli`의 FFI 테스트 | 새 실패 0건 | 미실행 |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성: 주소가 노출된 변수를 LLVM이 레지스터 값으로 최적화하면 C가 쓴 값을 놓친다. 별칭 속성(`noalias`, TBAA)도 확인한다.
- 복구: 하강을 되돌리면 명시적 빌드 실패와 폴백 옵션으로 돌아간다.

## 결과

미착수.

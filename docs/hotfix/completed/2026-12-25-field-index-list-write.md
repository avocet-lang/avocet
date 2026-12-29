# Hotfix: 구조체 필드를 인덱스로 쓰는 리스트 원소 대입 및 중첩 변경 대상 일반화

상태: `complete` | 담당: 구현 완료 | 작성일: `2026-12-25`

## 문제

### 현재 동작

구조체의 리스트 필드에 원소를 대입할 때 같은 구조체의 다른 필드를 인덱스로 쓰면, Windows x86_64의 Avocet 0.1.6 개발 빌드가 유효한 대입을 거부한다.

```avocet
state.history[state.revision] = state.current
// ...
state.history[state.revision] = next
```

`avocet check`와 `avocet build`는 첫 대입에서 `E4017`을 보고한다. `record`를 호출하는 함수에도 진단이 전파된다.

### 기대 동작

유효한 필드 인덱스를 사용한 리스트 원소 대입이 네이티브 검사와 코드 생성을 통과하고 기존 리스트 쓰기의 평가 순서, 범위 검사 및 값·소유권 계약에 따라 실행되어야 한다. 지원 판정만 완화해서는 안 되며, List·Map 별도 예외 대신 중첩된 변경 대상(mutable place)을 일관되게 처리해야 한다.

### 재현

아래 내용을 `field-index-repro.avo`로 저장한다. 독립 실행 파일이므로 패키지, 외부 라이브러리나 특정 디렉터리가 필요 없다.

```avocet
struct Snapshot {
    text: str
    position: i64
}

struct State {
    current: Snapshot
    history: [Snapshot]
    revision: i64
}

fn record(state: mut State, next: Snapshot) {
    state.history[state.revision] = state.current
    state.history[state.revision] = next
}

pub fn main() {
    let initial = Snapshot { text: "before", position: 0 }
    let next = Snapshot { text: "after", position: 1 }
    let mut state = State { current: initial, history: [initial], revision: 0 }
    record(state, next)
    println(state.history[0].text)
}
```

```sh
avocet check field-index-repro.avo
avocet build field-index-repro.avo -o field-index-repro
```

Windows x86_64의 Avocet 0.1.6 개발 빌드에서 수정 전 두 명령 모두 첫 대입(`state.history[state.revision] = state.current`)과 `record(state, next)` 호출에 `E4017`을 보고하고 종료 코드 1로 끝났다. 수정 후에는 두 명령 모두 성공하고 Debug 및 LLVM Release 실행 파일이 모두 `after`를 출력한다. Linux/macOS 실행 여부는 이번 환경에서 확인하지 않았다.

## 영향과 원인

- **최초 거부 명령과 조건:** `record`의 `MirInst::Assign { place: MirPlace::Index { base: Field(Local(state), "history"), index: Place(Field(Local(state), "revision")) }, rvalue: Use(Place(Field(Local(state), "current"))) }`가 [Cranelift 소유권 CFG 선택](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)의 `MirInst::Assign` (`MirPlace::Index`) 분기에서 `place_supported`를 통과하지 못해 최초 `E4017`(`this operation producing 'Snapshot'`)이 발생했고, 이어서 호출자 `main`이 `record(state, next)`에서 후속 `E4017`을 보고했다.
- **기존 읽기 hotfix와의 차이:** [기존 읽기 hotfix](2026-12-22-restore-revision-native-codegen.md)는 [cfg_builder.rs](../../../crates/avocet-mir/src/cfg_builder.rs)의 `lower_expr(MirExprKind::Index)`(읽기 경로, `Ty::List` 한정)에서만 비단순 인덱스를 임시 값으로 구체화했고, 대입 좌변과 필드 베이스를 내리는 `lower_place(MirExprKind::Index)`는 수정하지 않았다. 쓰기 좌변에서는 읽기와 달리 리스트 수신자(`base`)를 임시 변수로 복사해서는 안 되며 실제 컨테이너 경로(`state.history`)를 유지해야 `make_unique`와 저장이 원본 구조체에 반영된다.
- **Emitter 제약과 평가 순서:** Cranelift `index_list` 역시 `ConstInt`·`Local`·`Temp` 인덱스만 직접 처리하므로(`Field`는 `"unsupported CFG list index"`), 지원 판정만 완화할 수 없다. 또한 좌변 인덱스를 RHS 평가 전에 임시 값으로 구체화하지 않으면 `state.history[cursor.index] = bump_cursor_and_make(cursor)`처럼 RHS가 인덱스 필드를 변경할 때 평가 순서 계약이 깨지고 `MakeUnique`가 인덱스를 중복 평가하게 된다.
- **Map 및 중첩 변경 대상의 구조적 비대칭:** 과거 Map 필드 키 수정(커밋 `891e86c1`)이 MIR 정규화 대신 `jit_ownership.rs`에 Map 전용 예외 조건을 추가하고 Map 대입 베이스를 `Local`로 제한해 두어, `state.table[state.key] = v`, `xs[i][k] = v`, `state.table.remove(k)`, `state.history[i].tags.push(v)`, `m[k].field = v`, `m1[k1][k2] = v` 등 중첩 변경 대상 전반에 비대칭과 누락이 남아 있었다. 또한 `buckets["outer"][0]`처럼 Map 읽기를 다시 인덱싱·필드 투영할 때 `lower_place`로 내려가면 Cranelift `eval_index`가 `avocet_map_get_owned_v1`의 소유 복사본을 해제하지 않는 누수도 확인되어 함께 바로잡았다.

## 범위

### 포함

- [cfg_builder.rs](../../../crates/avocet-mir/src/cfg_builder.rs)에서 List·Map 구분 없이 `MirPlace::Index`의 `Field`/`Index` 피연산자를 RHS·`MakeUnique` 전에 임시 값으로 한 번 구체화(`materialize_index_operand`).
- `lower_mutable_place`와 `emit_map_writebacks`를 도입해 Map이 중간 컨테이너(또는 복합 대입·변경 메서드 수신자)인 중첩 변경(`m[k].field = v`, `m[k][i] = v`, `m1[k1][k2] = v`, `m[k].push(v)`, `m[k].remove(k2)`, `m[k] += v`)을 read-modify-write로 일반 하강.
- Map 읽기를 포함하는 `Field`/`Index` 읽기(`m[k].field`, `m[k][i]`)도 항상 `value.__map_get` 소유 임시 값을 거치도록 통일해 Perceus 자동 해제와 MLIR/LLVM 일치를 보장.
- [uniqueness.rs](../../../crates/avocet-mir/src/uniqueness.rs)의 `place_ty`에 `Ty::Map` 지원 추가.
- [jit_ownership.rs](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)에서 Map 전용 키 예외와 `Local` 전용 Map 제한을 제거하고, `MakeUnique`·`Assign`·`CompoundAssign`·변경 메서드 수신자(`List`/`Map`/`Pool`)가 공통 중첩 변경 대상 계약(`mut_root_ok`, `has_map_step`)과 일반 `receiver_path` 파서를 공유하도록 통합. [jit.rs](../../../crates/avocet-codegen-cranelift/src/cfg/insts.rs)에서 `MapRemove`의 불필요한 슬롯 역참조를 제거하고 `Temp` 스칼라 복합 대입을 지원.
- [lower.rs](../../../crates/avocet-codegen-mlir/src/lower.rs)의 `wasm_method`에 `_tN` 인덱스 해석과 모든 변경 메서드 수신자 슬로팅을 반영.
- 구조체·리스트·맵 공유(COW), 힙 원소 교체, 범위 트랩(`E3023`), 평가 순서, 소유권(`AVOCET_STRICT_ALLOC_AUDIT=1`), JIT·Debug·LLVM Release 일치 회귀 검증.

### 제외

- 라이브러리 패키지의 실행 파일 진입점이나 빌드 방식 변경.
- 공개 문법·타입·언어 의미론 변경 및 사용자 정의 `mut` 매개변수 ABI 변경.
- WASM의 Map/리스트 변경 기능 신규 확대(기존 `field-index-repro.avo`의 `wasm32-wasip2` 컴포넌트 빌드 통과만 확인).
- 별건의 기존 이슈로 확인된 [escape.rs](../../../crates/avocet-mir/src/escape.rs)의 `mut` 인자 병행 `Borrowed` 인자 스택 승격 문제(후속 추적 대상).

## 관련 계약과 설계

- [한국어 명세의 리스트 인덱스 규칙](../../spec/avocet-spec.ko.md): 수신자·인덱스와 RHS의 단일 평가 및 범위 오류.
- [ADR-0014](../../adr/0014-list-index-write-bounds.md)와 [MIR 최적화 파이프라인](../../design/mir/optimization-pipeline.md): 수신자·인덱스, RHS, 범위 검사, 저장의 순서와 실패 시 원소 교체·해제 금지.
- [Perceus](../../design/memory/perceus.md), [copy-on-write](../../design/memory/copy-on-write.md), [백엔드 일치 기준](../../quality/backend-parity.md).
- [기존 읽기 회귀](../../../crates/avocet-cli/tests/language_indexed_record_assignment_e2e.rs)와 [이전 hotfix](2026-12-22-restore-revision-native-codegen.md).

## 수정 계획

1. [x] 위 독립 재현과 List·Map·중첩 변경 대상을 바탕으로 회귀 픽스처([field_index_list_write.avo](../../../tests/ui/pass/field_index_list_write.avo))와 E2E 테스트([language_field_index_list_write_e2e.rs](../../../crates/avocet-cli/tests/language_field_index_list_write_e2e.rs))를 추가하고 수정 전 E4017 실패를 확인했다.
2. [x] 최초 거부 명령(`MirInst::Assign`의 `MirPlace::Index`에서 `place_supported` 실패), Cranelift `index_list` 제약, 읽기 hotfix와의 차이 및 Map 비대칭을 특정했다.
3. [x] `cfg_builder.rs`, `uniqueness.rs`, `jit_ownership.rs`, `jit.rs`, `lower.rs`에 공통 인덱스 정규화와 일반 중첩 변경 대상 체계(Map read-modify-write 포함)를 구현했다.
4. [x] 정상 값, 공유·COW, 원소 교체, 동적 경계(`E3023`), 단일 평가·평가 순서, `AVOCET_STRICT_ALLOC_AUDIT=1`, Cranelift JIT·Debug AOT·실제 LLVM Release(`llvm-fns=2/2`, `llvm-fns=20/20`, 폴백 0건)를 검증했다.
5. [x] 관련 회귀 테스트, 포맷 검사, 문서 검사를 실행하고 결과를 아래에 기록했다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 최초 거부 | 수정 전 `field_index_list_write_e2e` 및 `jit_ownership.rs` 조사 | 거부 명령, 인덱스 shape와 수정 지점을 근거와 함께 특정 | 통과: `MirInst::Assign` (`MirPlace::Index { index: Place(Field) }`), `place_supported` 및 `lower_place` 누락 특정 |
| 검사·실행 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test field_index_list_write_e2e` | E4017 없이 예상한 리스트·맵 값과 호출 결과 확인 | 통과: 3 passed (`tests/ui/pass/field_index_list_write.avo` 3/3 inline test, Debug/Release 출력 `at-zero:ordered:in-map:7:15:77:appended:99`) |
| 독립 재현 | `standalone_field_index_repro_checks_builds_and_runs` 및 `avocet build --release --verbose` | `check`, `build`와 실행 성공, `after` 출력 | 통과: Windows x86_64에서 Debug/Release 모두 `after` 출력, Release `LLVM -O3: clang.exe, llvm-fns=2/2`, 폴백 없음. `wasm32-wasip2` 컴포넌트 빌드(3244B core / 20043B component)도 성공 |
| 순서·경계 | `record_ordered`, `record_with_mutating_rhs`, `record_map_with_mutating_rhs` MIR 어설션 및 `field_indexed_list_write_keeps_runtime_bounds_traps` | 각 표현식 한 번 평가, 명세 순서와 `E3023` 유지, 실패 시 원소를 교체·해제하지 않음 | 통과: 인덱스·키 임시 구체화 후 RHS 실행 확인, 빈 리스트·음수·길이 이상 및 Map 내부 리스트 범위 초과에서 JIT·Debug·Release 모두 `E3023` 트랩 |
| 소유권 | `AVOCET_STRICT_ALLOC_AUDIT=1` 하에 `str`·`[str]` 포함 `Snapshot`, 공유 COW, RHS 별칭, 반복 교체, 중첩 Map read-modify-write | 값 의미론과 COW 보존, 누수·이중 해제·조기 해제 없음 | 통과: `double_free=0, layout_mismatch=0, reclaimed_on_teardown=0` |
| 백엔드 | Cranelift JIT·Debug AOT, 실제 LLVM Release(`AVOCET_TEST_REQUIRE_LLVM=1`), `wasm32-wasip2` 빌드 확인 | 결과와 트랩 일치, LLVM 실제 lowering 및 폴백 여부 확인 | 통과: 독립 재현 `llvm-fns=2/2`, 픽스처 `llvm-fns=20/20` (Cranelift 폴백 0건). Linux/macOS 네이티브 및 Wasmtime 실행은 미검증 |
| 관련 회귀 | `cargo test -p avocet-mir`; `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-codegen-mlir`; `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test field_index_list_write_e2e --test restore_revision_indexed_assignment_e2e --test mvs_value_semantics_e2e --test week93_llvm_values_e2e --test week97_llvm_pools_maps_e2e --test remediation_r1_e2e --test map_matrix_e2e` | 관련 테스트 통과 | 통과: MIR·Cranelift·MLIR 전체 및 CLI E2E 124건 통과 |
| 포맷·문서 | `rustfmt --edition 2024 --check ...`, `.venv\Scripts\python.exe tools/check-docs.py`, `git diff --check` | 포맷·문서·공백 오류 없음 | 통과 |

## 위험과 복구

- 인덱스를 일찍 또는 여러 번 평가하면 대입 순서와 별칭 의미가 바뀔 수 있다. 범위 검사 이전에 기존 원소를 해제하거나 COW 상태를 잘못 바꾸면 메모리 안전성이 깨질 수 있다.
- Map 원소 내부 중첩 변경(`m[k].field = v`, `m1[k1][k2] = v`)은 `value.__map_get`으로 소유 복사본을 스테이징한 뒤 수정하고 마지막에 역순으로 되쓰기하므로, 조회·범위 검사·불변식 검사 실패 시 원본 Map은 변경되지 않으며 성공 시 COW와 Perceus 이동 의미론을 유지한다.
- 의미론 또는 소유권 회귀가 생기면 수정 커밋을 되돌릴 수 있다.

## 결과

- **변경 파일:**
  - [crates/avocet-mir/src/cfg_builder.rs](../../../crates/avocet-mir/src/cfg_builder.rs): `materialize_index_operand`, `lower_mutable_place`, `emit_map_writebacks` 및 Map 읽기-통과(`m[k].field`, `m[k][i]`) `value.__map_get` 정규화.
  - [crates/avocet-mir/src/uniqueness.rs](../../../crates/avocet-mir/src/uniqueness.rs): `place_ty`에 `Ty::Map` 지원 추가.
  - [crates/avocet-mir/tests/perceus_fbip_tests.rs](../../../crates/avocet-mir/tests/perceus_fbip_tests.rs): 정규화된 Map 키 임시 값에 맞춰 FBIP 생존성 테스트 갱신.
  - [crates/avocet-codegen-cranelift/src/support/ownership.rs](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs): Map 전용 예외와 `Local` 제한 제거, 공통 중첩 변경 대상 판정(`mut_root_ok`, `has_map_step`) 및 일반 `receiver_path`·`native_call_parts` 통합.
  - [crates/avocet-codegen-cranelift/src/jit.rs](../../../crates/avocet-codegen-cranelift/src/cfg/insts.rs): `MapRemove`의 불필요한 슬롯 역참조 제거 및 `MirPlace::Temp` 복합 대입 지원.
  - [crates/avocet-codegen-mlir/src/lower.rs](../../../crates/avocet-codegen-mlir/src/lower.rs): `wasm_method`의 `_tN` 인덱스 해석 및 변경 메서드 수신자 슬로팅 일반화.
  - [tests/ui/pass/field_index_list_write.avo](../../../tests/ui/pass/field_index_list_write.avo), [crates/avocet-cli/tests/field_index_list_write_e2e.rs](../../../crates/avocet-cli/tests/language_field_index_list_write_e2e.rs): List·Map·중첩 변경 대상 E2E 및 동적 경계 회귀 추가.
  - [docs/hotfix/completed/2026-12-25-field-index-list-write.md](2026-12-25-field-index-list-write.md), [docs/hotfix/README.md](../README.md): 원인과 검증 결과 기록.
- **미검증 타깃:** Linux/macOS 네이티브 호스트 실행과 Wasmtime 컴포넌트 런타임 실행(이번 환경은 `x86_64-pc-windows-msvc` 호스트이며 `wasm32-wasip2`는 빌드까지 확인).
- **별도 발견 사항:** MIR 점검 중 `mut` 인자와 함께 전달된 `Borrowed` 인자가 호출자에서 반환으로 탈출할 때 [escape.rs](../../../crates/avocet-mir/src/escape.rs)가 해당 `Borrowed` 인자를 스택 승격하는 기존 결함을 확인했다(리스트 인덱싱과 무관한 기존 버그이므로 이번 변경에는 포함하지 않고 별도 추적한다).

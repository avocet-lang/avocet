# Hotfix: 네이티브 구조체 필드 갱신과 리스트 인덱싱 지원

상태: `complete` | 담당: 구현 완료 | 작성일: `2026-12-22`

## 승인된 방향과 불변 조건

기존 언어 명세와 메모리 관리 계약의 구현 누락을 수정한다. 별도 RFC나 새 언어 설계를 만들지 않는다.

- 공개 문법, 타입 규칙, 언어 의미론 및 기존 소유권 계약을 변경하지 않는다.
- 최초 원인에 필요한 범위만 구현한다.
- 지원 판정만 완화해 E4017을 제거하지 않는다.
- 모든 완료 조건을 충족한 뒤에만 예제를 not_yet_implemented 목록에서 제거한다.

## 문제

### 수정 전 동작

[수정 후 회귀 fixture](../../../tests/ui/pass/restore_revision_indexed_field.avo)는 구조체 필드에 리스트 인덱싱으로 얻은 구조체 값을 대입한다. 이 동작을 처음 확인한 `examples/not_yet_implemented/restore_revision.avo`는 네이티브 x86_64 Linux에서 다음 두 오류를 냈다.

~~~text
error[E4017]: Native code for 'x86_64-unknown-linux-gnu' does not support this statement in this body yet.
  --> examples/not_yet_implemented/restore_revision.avo:11:8
error[E4017]: Native code for 'x86_64-unknown-linux-gnu' does not support the call 'restore_revision' in this body yet.
  --> examples/not_yet_implemented/restore_revision.avo:22:5
~~~

첫 진단은 함수 안의 미지원 문장을 가리켰다. 호출 진단은 함수 본문이 선택된 네이티브 경로에서 컴파일되지 않는 데 따른 후속 진단이었다.

### 기대 동작과 재현

restore_revision이 document.history[document.current_index]를 읽어 document.current에 대입하고, 함수와 테스트가 네이티브 경로에서 컴파일·실행되어야 한다. 유효한 선택 항목을 current에 복원하고 그 text가 saved인지 확인한다.

~~~sh
avocet check tests/ui/pass/restore_revision_indexed_field.avo
~~~

수정 전 baseline은 E4017 두 건과 종료 코드 1이었다. 현재 재현은 완료 조건 표의 결과를 따른다.

## 영향과 최초 rejection 원인 조사

명세의 제어 흐름·데이터 정의 절은 구조체와 직접 필드 대입을 제시하고, 리스트 인덱싱 절은 읽기·쓰기와 인덱스 평가/범위 규칙을 정의한다. 현재 백엔드 제한 절은 이 조합을 명시적으로 제외하지 않는다. 따라서 공개 계약을 바꾸지 않는 구현 누락 수정으로 진행한다.

입력에서 E4017까지 호출 경로를 조사한 결과는 다음과 같다.

1. **HIR:** HIR 타입 검사는 `document.current`와 `document.history[document.selected]`가 `Revision`임을 확인한다. 문법·이름·타입 오류는 없고 함수가 유효한 typed HIR로 내려간다.
2. **CFG/MIR 구성:** 기존에는 `Dup(Index { base: Field(document.history), index: Place(Field(document.selected)) })`, `_t0 = Index(...)`, `MakeUnique(document)`, `document.current = _t0` 순서였다. `index`는 `i64` 필드 값이고 list 원소는 `Revision`이다. 수정 뒤 실제 dump는 `dup(document.history)`, `_t0 = document.history`, `_t1 = document.selected`, `dup(_t0[_t1])`, `_t2 = _t0[_t1]`, `drop(_t0)`, `make_unique(document)`, `document.current = _t2` 순이다.
3. **변환:** MVS/uniqueness와 Perceus가 읽을 원소를 `Dup`하고 구조체 갱신 전에 `document`를 unique하게 만들었다. 따라서 failure는 HIR 타입 검사나 MIR alias 거부가 아니다.
4. **공통 codegen support:** `run_codegen_support_pass`는 이 typed tree MIR 조합에서 별도 E4017을 보고하지 않는다. 이후 native selection 결과의 최초 함수 E4017은 Cranelift 선택 분석에서 나온다.
5. **최초 Cranelift rejection:** `jit_ownership::cfg_body_supported`의 `MirInst::Dup` arm은 `place_supported`를 요구한다. `place_supported(MirPlace::Index)`의 원래 index 조건은 정수/문자열/불리언 상수 또는 `Place(Local|Temp)`만 허용했다. 이 입력의 `Place(Field { base: Local(document), field: selected })`가 해당 shape 조건을 만족하지 않아 첫 rejection이 된다. 최초 거부 명령은 `Dup`이며 source span이 없는 MIR 명령이라 사용자 진단은 함수 본문 span의 “this statement”였다.
6. **실행 lowering:** 판정만 바꾸면 끝나지 않는다. `jit.rs`의 `eval_place(Index)`는 `eval_index`→`index_list`로 내려가며, `index_list`도 상수·local·temp만 직접 처리하고 다른 operand에 “unsupported CFG list index”를 반환한다. 따라서 실제 emitter에 전달될 index operand도 지원 형태로 lowering해야 한다.
7. **호출 경로와 타깃:** `check`는 `lower_and_check_for_codegen`의 공통 pass 뒤 `native_codegen_diagnostics`를 호출한다. `native_project_selection`이 소유권 CFG를 검사하고 `jit_project::unsupported_body`가 함수 E4017을 만든다. 지원되지 않는 callee를 호출하는 test body가 두 번째 call E4017을 만든다. JIT, Debug/AOT, Release의 선택은 아래 검증 결과로 확인했다.

임시 rejection 출력 계측은 조사 후 제거했다. 지원 판정만 완화하지 않고 CFG builder에서 실제 emitter가 실행할 수 있는 temp index를 생성했다.

## 수정 범위와 메모리 안전성 조건

### 포함

- 최초 원인에 필요한 MIR 연산·조건, 실제 Cranelift lowering과 Perceus/COW 처리만 수정한다.
- 대입 대상과 RHS 평가 순서를 기존 명세에 맞춘다. index 표현식은 정확히 한 번 평가한다.
- RHS의 유효성과 필요한 소유권을 확보한 뒤 기존 필드 값을 교체·해제한다.
- 범위 검사 실패 시 필드의 부분 갱신이나 기존 값의 조기 해제가 없어야 한다.
- 일반 리스트 인덱스 읽기는 원본 원소를 제거하거나 무효화하지 않는다. 이동 최적화는 기존 계약을 만족하고 관찰 가능한 상태 변화가 없음을 증명한 경우에만 허용한다.
- 참조 카운트, 복제와 해제는 기존 Perceus 계약을 따른다.
- 읽기만으로 불필요한 COW나 전체 리스트 복제를 하지 않는다. 대입 대상의 공유 상태에 따라 필요한 COW만 수행한다.
- 이후 current 내부 값을 바꿔도 history 원소의 값 의미론을 보존한다.

### 제외

공개 문법·타입 규칙·언어 의미론·소유권 계약 변경, 원인에 불필요한 일반화와 리팩터링, WASM 지원 확대.

## 관련 계약과 설계

- 명세: [한국어 압축 명세](../../spec/avocet-spec.ko.md)의 제어 흐름 및 데이터 정의, 리스트 인덱싱·대입, 현재 백엔드 제한.
- 설계: [Cranelift 코드 생성](../../design/codegen/cranelift.md), [Perceus](../../design/memory/perceus.md), [백엔드 일치 기준](../../quality/backend-parity.md).
- 기존 회귀: [구조체 필드 대입](../../../tests/ui/pass/alpha3_structs_06_mut_field_chain.avo), [중첩 구조체](../../../tests/ui/pass/alpha3_structs_04_nested_struct.avo), [구조체 별칭 MIR 진단](../../../tests/ui/fail_mir/err_complex_struct_aliasing.avo), `crates/avocet-mir/tests/mvs_copy_on_write_tests.rs` 및 Perceus/FBIP 회귀.

구현 증거와 문서가 다르면 불일치하는 문서만 고친다. 공개 계약 변경이 필요하다고 판명되면 이 작업을 멈추고 범위를 다시 정한다.

## 구현 및 검증 결과

1. [x] 최초 rejection을 명령과 조건까지 특정했다(위 조사 결과).
2. [x] `cfg_builder`에서 비단순 list index의 수신자를 먼저 temp로 보존하고 field/index place operand를 temp로 한 번만 구체화했다. Cranelift support gate는 느슨하게 바꾸지 않았다.
3. [x] [회귀 fixture](../../../tests/ui/pass/restore_revision_indexed_field.avo)와 CLI e2e를 추가해 typed input, MIR 순서, 실제 실행을 검증한다.
4. [x] 스칼라·문자열·리스트 필드, 공유 구조체/리스트, RHS와 기존 필드의 내부 list alias, 반복 교체, 유효·빈·범위 초과·음수 index 및 단일 평가를 검사했다.
5. [x] Cranelift JIT와 Debug/AOT, LLVM Release를 구분해 실행했다. LLVM Release에서 fixture 함수 5/5가 LLVM -O3로 lowering되고 Cranelift fallback은 없었다.
6. [x] strict allocation audit를 e2e test에 적용했다. WASM codegen은 수정하지 않았고 같은 fixture의 WASI component build도 통과했다.
7. [x] 명세 의미를 바꾸지 않아 명세·설계를 수정할 필요는 없었다. 문서 인덱스와 검사를 갱신했다.
8. [x] 모든 검증을 완료한 뒤 실패 예제를 `not_yet_implemented` 목록에서 제거했다.

### 필수 회귀 행렬

| 축 | 사례 | 관찰 기준 |
| --- | --- | --- |
| 필드 레이아웃 | 스칼라·문자열·리스트를 포함하는 구조체 | 선택한 값이 손상 없이 대입된다 |
| 공유/COW | 공유 리스트와 구조체, 서로 다른 alias | 필요한 대상만 COW되고 다른 alias는 이전 값을 유지한다 |
| 내부 별칭 | RHS와 기존 필드 값이 동일 값 또는 내부 리스트를 공유 | RHS 유효성과 소유권 확보 전에 기존 필드를 해제하지 않는다 |
| 반복 교체 | 같은 필드를 여러 번 바꾸며 이전 값을 보유 | RC·복제·해제가 맞고 누수·use-after-free·이중 해제가 없다 |
| 인덱스 경계 | 정상 index, 빈 리스트, 음수, len 이상 | 실패 시 부분 갱신이나 조기 해제가 없다 |
| 단일 평가 | 부작용/카운터를 쓰는 index 표현식 | index가 정확히 한 번 평가된다 |
| 기존 계약 | 필드 대입, 중첩 구조체, COW, Perceus/FBIP | 기존 관련 회귀가 모두 유지된다 |

## 완료 조건과 검증 명령

| 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 최초 원인 | CFG dump와 임시 Cranelift rejection 계측 | `Dup(Index(...Field...))`; `place_supported` index operand shape 조건에서 최초 거부 | 통과: concrete variant와 조건 기록 |
| 재현 검사/실행 | `avocet check tests/ui/pass/restore_revision_indexed_field.avo`; `restore_revision_indexed_assignment_e2e` | E4017 없이 복원 결과 통과 | 통과 |
| 의미론 행렬 | UI fixture, dynamic-bounds e2e, CFG 순서 assertion | 값·alias·COW·경계·단일 평가 보존 | 통과: 3개 정상 fixture test와 빈/범위초과/음수 trap |
| Cranelift JIT | `AVOCET_STRICT_ALLOC_AUDIT=1` e2e의 `avocet test` | 실제 JIT 경로에서 3개 test 및 audit 통과 | 통과 |
| Cranelift Debug/AOT | e2e의 Debug build 및 실행 | 실제 AOT 실행이 `9:native:safe` 출력 | 통과 |
| LLVM Release | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test restore_revision_indexed_assignment_e2e` 및 verbose build 요약 | LLVM 직접 lowering `llvm-fns=5/5`, fallback 없이 Debug와 같은 출력 | 통과 |
| WASM 범위 유지 | `cargo run -q -p avocet-cli -- build --target=wasm32-wasip2 -o /tmp/restore_revision.wasm tests/ui/pass/restore_revision_indexed_field.avo` | 기존 component build 성공, WASM lowering 변경 없음 | 통과 |
| 기존 회귀 | `cargo test -p avocet-mir`; `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-cli --test remediation_r1_e2e --test mvs_value_semantics_e2e --test week97_llvm_pools_maps_e2e` | MIR, COW/Perceus, 기존 native/LLVM 회귀 통과 | 통과 |
| 포맷·문서 | `rustfmt --edition 2024 --check crates/avocet-mir/src/cfg_builder.rs crates/avocet-cli/tests/restore_revision_indexed_assignment_e2e.rs`; `.venv/bin/python3 tools/check-docs.py`; `git diff --check` | 변경한 Rust 파일 포맷 clean, 문서 문제 0건, 공백 오류 없음 | 통과: Markdown 242개 |

성공 실행만으로 LLVM 또는 Cranelift 선택을 추정하지 않는다. 결과에는 emitter 경로와 근거를 적는다.

## 위험과 복구

- 회귀 위험: 대입 순서, index 단일 평가, 리스트 원소 비파괴성, 내부 별칭, COW, Perceus drop, 불변식과 범위 트랩.
- 실패 시: 수정 범위를 최초 거부 명령의 의미를 구현하는 최소 경로로 좁힌다. 의미론 회귀가 생기면 지원 변경을 되돌리고 E4017을 유지한다.
- 문법·타입·공개 언어 계약은 바꾸지 않는다. backend별 차이가 남으면 완료로 표시하지 않는다.

## 결과

최초 거부는 `MirInst::Dup`의 `Index` place에서 field path index operand를 허용하지 않은 `place_supported` 조건이었다. 실제 `index_list` lowering도 해당 operand를 직접 처리하지 못했으므로, `cfg_builder`가 list receiver를 먼저 owned temp에 담고 field/index place인 복합 index를 temp로 한 번 평가하도록 수정했다. 읽기는 runtime list get과 Perceus Dup을 유지하며, list 자체에는 MakeUnique를 넣지 않는다. CFG assertion은 element Dup/read가 target `MakeUnique`와 field assignment보다 앞서는 것을 확인한다.

변경 파일은 `crates/avocet-mir/src/cfg_builder.rs`, `tests/ui/pass/restore_revision_indexed_field.avo`, `crates/avocet-cli/tests/restore_revision_indexed_assignment_e2e.rs`, 이 계획서와 예제 안내다. 해결된 `restore_revision.avo`는 `examples/hotfix/solved/`로 옮겼고, 남은 E4017 예제는 `examples/hotfix/problem/`에 둔다. 회귀 fixture는 `tests/ui/pass`에 유지했다. JIT, Debug/AOT, LLVM Release 직접 lowering, bounds trap, strict allocation audit와 기존 COW/Perceus 회귀가 통과했다. WASM lowering은 수정하지 않았으며 기존 build가 통과했다.

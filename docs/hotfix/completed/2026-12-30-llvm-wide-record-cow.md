# Hotfix: LLVM Release에서 관리 참조가 있는 큰 레코드·튜플의 쓰기 시 복사 실패

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

## 문제

### 현재 동작

참조 카운트 관리 대상 필드가 있는 레코드나 튜플의 네이티브 배치가 64워드(512바이트)를 넘으면, 쓰기 시 복사가 필요한 함수를 LLVM Release가 거부한다. 커밋 `f6f00110`의 Windows x86-64에서 `avo`의 Release 빌드는 1,863개 중 138개 함수를 이 사유로 거부했다.

### 기대 동작

LLVM Release가 해당 함수의 코드를 생성한다. 공유 값의 갱신은 지정한 바인딩에만 반영되고 사본을 해제해도 다른 소유자가 여전히 가진 값은 유효하다.

### 재현

`avo` 워크스페이스에서 `avocet build --release --verbose`를 실행한다.

```text
error: workspace AOT build failed: LLVM Release cannot lower 138 of 1863 functions:
  138  operation 'avocet.make_unique'
        'avo.sema.check_env.push_gparam_names' (operation 'avocet.make_unique(!avocet.obj)')
```

별도의 빈 폴더에서 다음 Python 스크립트로 경계 사례를 만든다.

```python
from pathlib import Path

for words in (64, 65):
    fields = "\n".join(f"    f{i}: i64" for i in range(words - 1))
    values = ", ".join(f"f{i}: {i}" for i in range(words - 1))
    Path(f"record{words}.avo").write_text(
        f"""struct State {{
    items: [i64]
{fields}
}}
fn change(state: mut State) {{
    state.items.push(2)
}}
fn main() {{
    let mut state = State {{ items: [1], {values} }}
    let snapshot = state
    change(state)
    println(snapshot.items.len)
    println(state.items.len)
}}
""",
        encoding="utf-8",
    )
```

두 파일에 각각 `avocet build --release --verbose record64.avo`와 `avocet build --release --verbose record65.avo`를 실행한다. 64워드는 빌드에 성공하고 실행하면 `1`, `2`를 출력한다. 65워드는 `change`의 `avocet.make_unique(!avocet.obj)`에서 실패한다. 관리 참조가 마지막 워드에 있는 65워드 레코드도 실패했고, 관리 참조가 없는 같은 크기의 레코드는 빌드와 실행에 성공했다.

## 영향과 원인

- 리스트 필드를 바꾸면 바깥 레코드도 먼저 단독 소유로 만들어야 한다. `avo`의 `Checker`는 이 경로를 사용하며 네이티브 필드 배치가 528바이트(66워드)다.
- [배치 하강](../../../crates/avocet-codegen-mlir/src/lower/layout.rs)은 최대 64워드인 배치에 `cow_words`와 `cow_mask`를, 마스크 조건에 맞지 않고 관리 참조가 없는 배치에 `cow_bytes`를 만든다. 큰 레코드에 관리 참조가 있으면 `rc_offsets`는 생성되지만 두 경로의 속성은 생성되지 않는다.
- [Release 지원 판정](../../../crates/avocet-codegen-mlir/src/native_release.rs)은 레코드와 튜플에 `cow_words` 또는 `cow_bytes`를 요구한다. [LLVM 호출 생성](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)에도 `rc_offsets` 경로가 없다. Avocet의 LLVM 백엔드 구현 결함이다.

## 범위

### 포함

- 호스트 LLVM Release의 레코드·튜플 쓰기 시 복사와 관련 런타임 호출.
- 배치 경계, 공유·단독 소유, 고정된 객체, 복사 중 다른 소유자가 원본을 놓는 경우의 회귀 검증.

### 제외

- [작업 공간의 `std.time.ns` 링크 오류](2026-12-30-workspace-time-ns-link.md).
- 리스트·맵·풀의 복사 방식 변경.

## 관련 계약과 설계

- 명세는 [영문 값 의미론](../../spec/avocet-spec.md#3-memory-model--aliasing-rules-mvs--perceus)과 [한국어 명세](../../spec/avocet-spec.ko.md)를 따른다.
- [쓰기 시 복사 설계](../../design/memory/copy-on-write.md), [공통 값 배치](../../design/memory/value-layout.md), [LLVM Release 설계](../../design/codegen/llvm.md).
- 기존 회귀는 [MVS 실행 테스트](../../../crates/avocet-cli/tests/language_mvs_value_semantics_e2e.rs), [런타임 COW 테스트](../../../runtime/avocet-rt/tests/rt_copy_on_write_tests.rs), [고정·해제 테스트](../../../runtime/avocet-rt/tests/rt_pin_release_tests.rs)에 있다.

## 수정 계획

1. [x] 같은 배치 크기에서 관리 참조 유무와 위치에 따라 LLVM 지원 판정이 어떻게 달라지는지 확인한다.
2. [x] 64워드 마스크로 다룰 수 없는 배치의 복사와 참조 갱신 방법을 설계 문서에 기록한다. LLVM 지원 판정, 두 LLVM 출력 경로와 런타임 호출을 함께 갱신한다.
3. [x] 레코드와 튜플의 회귀 사례를 추가하고, 복사본이 관리 참조를 보존하며 원본이 정확히 한 번 해제되는지 검증한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 64·65워드 경계 | 최소 사례의 `avocet build --release --verbose`와 생성된 실행 파일 | 관리 참조가 있는 두 크기 모두 LLVM으로 빌드되며 길이가 `1`, `2`로 출력됨 | 통과. 수정 전에는 65워드 실패 |
| 소유권 회귀 | `language_mvs_value_semantics_e2e`, `rt_copy_on_write_tests`, `rt_pin_release_tests` 및 추가 경계 테스트 | 기존 백엔드와 값 의미론이 일치하고 누수·이중 해제가 없음 | 통과 |
| 전체 워크스페이스 | `avo`에서 `avocet build --release --verbose` | `avocet.make_unique`로 제외되는 함수 0개. 별도 링크 hotfix 해결 후 실행까지 확인 | 통과. 1,863개 모두 LLVM으로 컴파일. `tests/run` 152개의 출력과 종료 코드가 Debug 빌드와 같음 |

## 위험과 복구

- 판정만 완화하면 현재 LLVM 호출 생성기가 누락된 워드 수와 마스크를 0으로 넘긴다. 유효한 복사 경로가 구현된 배치만 허용한다.
- 참조 수와 고정 처리에서 회귀가 나면 지원 판정, 호출 생성 및 런타임 변경을 함께 되돌려 기존의 명시적 빌드 실패를 복구한다.

## 결과

- 런타임에 `avocet_cow_layout`을 추가했다. 관리 참조의 바이트 오프셋 표를 받으므로 필드 수와 크기에 제한이 없다. LLVM IR과 MLIR `llvm` 방언 출력이 이 표를 모듈 상수로 내보내고, 지원 판정이 `rc_offsets`를 허용한다. 64워드 이하는 기존 마스크 경로를 그대로 쓴다. 설계는 [쓰기 시 복사](../../design/memory/copy-on-write.md#레코드와-튜플의-복사-함수)에 있다.
- `avocet_cow_record`와 `avocet_cow_bytes`는 복사 중 다른 스레드의 소유자가 원본을 놓으면 원본을 해제하지 않아 누수되었다. 세 함수가 한 구현을 쓰게 하고 마지막 참조이면 원본을 해제한다.
- 회귀 테스트는 `records_and_tuples_of_more_than_64_words_are_copied_on_every_backend`, `wide_records_are_copied_by_their_heap_field_offsets`, `rt_copy_on_write_tests`, `rt_pin_release_tests`와 `alloc.rs`의 단위 테스트다. 누수 수정을 되돌리면 단위 테스트와 스레드 테스트가 실패한다.
- 남은 제한: `avocet_cow_list`에도 같은 누수가 있다. [리스트 누수 hotfix](../2026-12-30-shared-list-cow-leak.md)에서 다룬다. MLIR 방언 출력은 `mlir-opt`가 없어 로컬에서 검증하지 못했다.

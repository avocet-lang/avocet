# Hotfix: 복사하는 동안 다른 스레드가 놓은 공유 리스트가 누수됨

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

## 문제

### 현재 동작

두 스레드가 공유하는 리스트를 한쪽이 고치려고 복사하는 동안 다른 쪽이 참조를 놓으면 원본 리스트가 해제되지 않는다. 버퍼와 원소의 참조도 함께 남는다.

### 기대 동작

복사하는 쪽이 마지막 소유자가 되면 원본을 정확히 한 번 해제한다. 원소는 복사본이 계속 소유한다.

### 재현

원자적 공유 리스트(참조 원소 1개, 소유자 2명)를 한 스레드가 `avocet_cow_list(list, 1)`로 복사하고 다른 스레드가 동시에 놓게 했다. 20,000회 중 290회에서 원소의 참조가 남았다(Windows x86-64). 임시 런타임 테스트로 확인했고 저장소에는 남기지 않았다. 같은 구조의 레코드용 테스트는 [`rt_copy_on_write_tests.rs`](../../../runtime/avocet-rt/tests/rt_copy_on_write_tests.rs)의 `a_record_released_by_another_thread_during_the_copy_is_not_leaked`다.

## 영향과 원인

- [`collections.rs`](../../../runtime/avocet-rt/src/collections.rs)의 `avocet_cow_list`는 단독 소유가 아님을 확인한 뒤 복사하고, 마지막에 `drop_ref()`의 결과를 버린다. 확인과 해제 사이에 다른 소유자가 참조를 놓으면 이 호출이 마지막 해제인데 아무도 원본을 해제하지 않는다.
- LLVM Release가 이 함수를 쓴다. Cranelift는 복사한 뒤 타입별 해제 함수로 원본을 놓으므로 이 경로를 쓰지 않는다.
- 스레드 로컬 리스트에는 생기지 않는다. 잘못된 메모리 접근은 없고 메모리만 늘어난다. 언어 수준의 프로그램에서는 재현하지 않았다.
- 구현 결함이다. 레코드와 튜플의 같은 결함은 [큰 레코드 쓰기 시 복사 hotfix](2026-12-30-llvm-wide-record-cow.md)에서 고쳤다.

## 범위

### 포함

- `avocet_cow_list`의 원본 해제. 참조 원소, 스칼라 원소, 고정된 리스트를 포함한다.
- 맵과 풀의 `avocet_map_cow_owned_v1`, `avocet_arena_cow_owned_v1`에 같은 결함이 있는지 확인.

### 제외

- 리스트의 복사 방식과 단독 소유일 때의 경로.

## 관련 계약과 설계

- [쓰기 시 복사 설계](../../design/memory/copy-on-write.md#algorithms)가 복사 중 마지막 소유자가 되는 경우를 정의한다. 리스트만 이를 지키지 않는다.
- [고정 설계](../../design/runtime/ffi.md#고정pin).
- 기존 회귀는 [`rt_copy_on_write_tests.rs`](../../../runtime/avocet-rt/tests/rt_copy_on_write_tests.rs), [`rt_pin_release_tests.rs`](../../../runtime/avocet-rt/tests/rt_pin_release_tests.rs)에 있다.

## 수정 계획

1. [x] 누수를 재현하고 원인을 확인한다.
2. [x] 맵과 풀의 같은 경로를 확인한다.
3. [x] 마지막 해제이면 원본이 가진 원소의 참조를 놓고 버퍼와 리스트를 해제한다. 고정된 리스트는 고정 해제까지 보류한다. [`alloc.rs`](../../../runtime/avocet-rt/src/alloc.rs)의 `release_copied`와 같은 규칙을 따른다.
4. [x] 결정적인 단위 테스트와 스레드 테스트를 추가하고, 수정을 되돌리면 실패하는지 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 스레드 경쟁 | 재현과 같은 런타임 테스트 | 누수 0회 | 통과. 해제를 빼면 20,000회 중 1,035회 누수로 실패 |
| 마지막 해제 | 참조·스칼라 원소, 고정 여부별 단위 테스트 | 할당과 해제 횟수가 같고 이중 해제가 없음 | 통과. 해제를 빼면 객체 1개 누수로 실패. 감사는 리스트 버퍼를 세지 않아 버퍼 해제는 코드로만 확인 |
| 관련 회귀 | `avocet-rt` 전체, `language_mvs_value_semantics_e2e` | 모두 통과 | `avocet-rt` 161개 통과. `language_mvs_value_semantics_e2e`는 첫 실행에서 1개가 `LNK1207`(임시 PDB)로 링크에 실패했고 다시 실행하니 9개 모두 통과 |

## 위험과 복구

- 원소의 참조를 한 번 더 놓으면 누수가 잘못된 메모리 접근으로 바뀐다. 해제 감사로 횟수를 확인한다.
- 회귀가 나면 이 함수의 변경만 되돌린다.

## 결과

- `avocet_cow_list`가 원본을 `release_copied_list`로 놓는다. 마지막 해제이면 원본이 가진 원소의 참조를 놓고 버퍼와 리스트를 해제하며, 고정된 리스트는 고정 해제까지 보류한다. 레코드의 `release_copied`와 같은 규칙이다.
- 맵과 풀은 영향이 없다. `avocet_map_cow_owned_v1`과 `avocet_arena_cow_owned_v1`은 원본을 `avocet_map_drop_v1`, `avocet_arena_drop`으로 놓으며 두 함수가 마지막 해제를 처리한다.
- 테스트는 `a_copied_list_is_freed_once_when_its_other_owner_is_gone`([`collections.rs`](../../../runtime/avocet-rt/src/collections.rs))과 `a_list_released_by_another_thread_during_the_copy_is_not_leaked`([`rt_copy_on_write_tests.rs`](../../../runtime/avocet-rt/tests/rt_copy_on_write_tests.rs))다. Windows x86-64에서 확인했다.

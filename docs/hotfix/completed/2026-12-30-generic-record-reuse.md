# Hotfix: 타입 인자가 다른 제네릭 레코드의 메모리를 재사용함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

심각도: `S1` | 대상: 커밋 `fe769d9`, Windows x86-64

## 문제

### 현재 동작

한 블록에서 `Box<i64>`를 해제하고 `Box<bool>`을 만들면 새 레코드가 해제할 메모리를 재사용한다. 두 타입은 크기가 다르므로 작은 쪽의 메모리에 큰 값을 쓸 수 있다. `avocet test`는 메모리 검사(`layout_mismatch=1`)로 실패하고, 메모리 검사가 없는 빌드는 그대로 실행된다.

### 기대 동작

필드의 배치가 같은 타입끼리만 메모리를 재사용한다.

### 재현

케이스: [`testset/defects/generic_record_reuse.avo`](../../../testset/defects/generic_record_reuse.avo)

```avocet
struct Box<T> {
    value: T
}

fn number(box: Box<i64>) -> i64 { return box.value }

fn negated(box: Box<bool>) -> bool { return not box.value }

test "records with different type arguments do not share memory" {
    assert number(Box { value: 1 }) == 1
    assert not negated(Box { value: true })
    assert number(Box { value: 2 }) == 2
}
```

```text
avocet test --offline testset/defects/generic_record_reuse.avo
```

```text
error: Cranelift JIT failed: avocet-rt memory audit failed in test 'generic_record_reuse::...': double_free=0, layout_mismatch=1, reclaimed_on_teardown=0
```

## 영향과 원인

- 영향받는 타깃: 재사용은 공통 MIR 단계이므로 모든 백엔드.
- 원인: [`fbip.rs`](../../../crates/avocet-mir/src/fbip.rs)의 `find_reuse_candidate`가 해제할 레코드와 새 레코드를 타입 이름만으로 짝짓는다.
- 명세 근거: 값 의미론. 재사용은 결과와 메모리 안전성을 바꾸지 않는 최적화다.

## 범위

### 포함

- 재사용 조건 수정과 회귀 케이스.

### 제외

- 크기가 같은 다른 타입 사이의 재사용.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)

## 수정 계획

1. [x] 두 레코드의 타입이 타입 인자까지 같을 때만 재사용한다.
2. [x] 단위 테스트와 회귀 케이스를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `generic_record_reuse` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-mir` 전체, `avocet-cli`의 `memory_heap_value_release_e2e`와 `language_mvs_value_semantics_e2e` | 모두 통과 | 통과 |

## 결과

12z의 회귀 테스트를 작성하다가 발견했다. `find_reuse_candidate`는 이제 새 레코드가 들어갈 자리의 타입을 `place_ty`로 구해, 타입 인자까지 같을 때만 재사용한다. 타입 인자가 없는 레코드의 판정은 그대로다.

[`perceus_fbip_tests.rs`](../../../crates/avocet-mir/tests/perceus_fbip_tests.rs)가 같은 타입 인자에서는 재사용이 유지되고 다른 타입 인자에서는 사라지는지 확인한다.

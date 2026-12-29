# Hotfix: `Ok(none) == Ok(none)`을 컴파일하지 못함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-6` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

양쪽이 `Ok(none)`이거나 `Ok([])`이면 `E4017`이 된다. `none == none`과 `Ok(1) == Ok(1)`은 통과한다.

### 기대 동작

내용이 같으므로 `true`다.

### 재현

케이스: [`testset/defects/ok_none_equality.avo`](../../../testset/defects/ok_none_equality.avo)

```avocet
test "results that hold none are equal" {
    assert Ok(none) == Ok(none)
}
```

```text
avocet test --offline testset/defects/ok_none_equality.avo
```

```text
test "results that hold none are equal" ... FAILED
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support this operation producing 'bool' in this test yet.
  --> ok_none_equality.avo:2:12
   | assert Ok(none) == Ok(none)
   = not supported by native code generation
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4017` |
| `avocet test` (JIT) | `E4017` |
| `avocet run` (Debug) | `E4017` |
| `avocet test`, 소스 `569390a` 빌드 | `E4017` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let left: Result<i64?, str> = Ok(none)
    let right: Result<i64?, str> = Ok(none)
    assert left == right
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 오류 쪽 타입에는 `()`를 채우지만, `none`이나 `[]`가 남긴 안쪽 타입은 정하지 않은 채 비교 코드를 만드는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §5: “when only one variant appears on both sides with no expected type (`Ok(a) == Ok(b)` …), the unreachable opposite payload defaults to `()`”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/ok_none_equality.avo`](../../../testset/defects/ok_none_equality.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 비교할 때 끝까지 정해지지 않은 안쪽 타입에도 기본값을 채우거나, 타입을 정할 수 없다는 `E4001`을 낸다. 어느 쪽인지 명세에 적는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `ok_none_equality` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::open_payload_equality` | 모두 통과 | 통과 |

## 결과

원인은 가설대로였다. 기본값을 `Result`의 도달하지 않는 쪽에만 채웠다. `default_uninferred_parts`가 비교하는 타입에 남은 열린 부분을 모두 `()`로 채운다. 이런 값은 비어 있어 내용을 읽지 않으므로 결과에 영향이 없다. [`open_payload_equality.avo`](../../../crates/avocet-cli/tests/defect_edges/open_payload_equality.avo)가 네 백엔드에서 확인한다.

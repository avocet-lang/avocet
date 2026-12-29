# Hotfix: `sorted`가 `bool`, 좁은 정수, `f32`를 지원하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `COL-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

원소가 `i8`~`i32`, `u8`~`u32`, `f32`, `bool`이면 `E4017`이다. `i64`, `u64`, `f64`, `str`만 동작한다.

### 기대 동작

모든 숫자 타입과 `bool`을 정렬한다.

### 재현

케이스: [`testset/defects/sorted_element_types.avo`](../../../testset/defects/sorted_element_types.avo)

```avocet
test "narrow integers sort by value" {
    let levels: [u8] = [200, 3, 100]
    let offsets: [i32] = [5, -7, 0]
    assert levels.sorted() == [3, 100, 200]
    assert offsets.sorted() == [-7, 0, 5]
}

test "bool sorts false before true" {
    assert [true, false, true].sorted() == [false, true, true]
}

test "f32 sorts by value" {
    let ratios: [f32] = [1.5, -0.5]
    assert ratios.sorted() == [-0.5, 1.5]
}
```

```text
avocet test --offline testset/defects/sorted_element_types.avo
```

```text
test "narrow integers sort by value" ... FAILED
test "bool sorts false before true" ... FAILED
test "f32 sorts by value" ... FAILED
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the call 'levels.__sorted_i64' in this test yet.
  --> sorted_element_types.avo:4:12
   | assert levels.sorted() == [3, 100, 200]
   = not supported by native code generation
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the call '_t0.__sorted_i64' in this test yet.
  --> sorted_element_types.avo:9:12
   | assert [true, false, true].sorted() == [false, true, true]
   = not supported by native code generation
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4017 |
| `avocet run` (Debug) | E4017 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let levels: [u8] = [200, 3, 100]
    assert levels.sort_by(|a, b| a < b) == [3, 100, 200]
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower/core_methods.rs`의 `sorted_kind`는 `u64`를 뺀 정수와 `bool`을 `__sorted_i64`로, `f32`를 `__sorted_f32`로 보낸다. `crates/avocet-codegen-cranelift/src/support/ownership.rs`는 `__sorted_i64`를 원소가 `i64`일 때만 받고 `__sorted_f32`는 받지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2 Core Library: `sorted` (numbers, `bool`, `str`).

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/sorted_element_types.avo`](../../../testset/defects/sorted_element_types.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 원소의 저장 폭에 맞는 정렬 루틴을 추가하거나, 지원하지 않는 폭은 `sort_by`와 같은 병합 정렬로 하강한다. 부호 없는 타입의 순서를 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `sorted_element_types` | JIT, Debug, LLVM Release에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::sorted_widths` | 모두 통과 | 통과 |

## 결과

네이티브의 정렬 루틴은 8바이트 원소만 받는다. 원소를 `i64`, `u64`, `f64`로 넓혀 정렬한 뒤 원래 타입으로 되돌린다. 넓힌 값은 원래 폭의 범위 안이므로 되돌릴 때 값이 바뀌지 않는다. 리스트를 두 번 더 복사하므로 8바이트 원소보다 느리다. 폭마다 정렬 루틴을 두는 최적화는 이 결함의 범위 밖이다.

WASM은 `sorted`를 지원하지 않는다(기존 제한). [`sorted_widths.avo`](../../../crates/avocet-cli/tests/defect_edges/sorted_widths.avo)가 네이티브 백엔드에서 부호 없는 순서와 원래 리스트의 보존을 확인한다.

# Hotfix: 맵 원소의 부분 대입이 우변의 변경을 덮어씀

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

맵에 담긴 레코드의 필드나 리스트의 원소에 대입하거나 `mut self` 메서드·`.push`를 호출할 때, 우변이나 인자가 같은 맵 원소의 다른 부분을 바꾸면 그 변경이 사라졌다.

### 기대 동작

대입·갱신한 필드나 원소만 바뀌고 우변·인자가 바꾼 나머지는 남는다. 리스트 원소와 동일하게 동작하며, 키가 없거나 우변이 키를 지우면 `E3099`로 트랩한다.

### 재현

```avocet
struct R { n: i64, k: i64 }

fn record(m: mut {str: R}) -> i64 {
    m["a"] = R { n: 50, k: 7 }
    return 1
}

pub fn main() {
    let mut m = {"a": R { n: 1, k: 1 }}
    m["a"].n = record(m)
    println("{m["a"].n} {m["a"].k}")
}
```

수정 전에는 JIT·LLVM Release·WASM이 모두 `1 1`을 출력했다. 수정 후에는 네 실행 경로 모두 `1 7`을 출력한다.

## 영향과 원인

- 영향: 맵 원소의 필드·원소에 대한 일반 대입, 복합 대입, `mut` 수신자 메서드 호출 가운데 우변이나 인자가 같은 맵 원소를 바꾸는 경우.
- 원인: [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)의 `lower_mutable_place`가 우변·인자를 평가하기 전에 맵 원소 전체를 임시 변수로 읽고, 대입 뒤 그 사본을 맵에 다시 썼다.

## 범위

### 포함

- [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)의 맵 원소 스테이징 시점 분리(`lower_update_place` / `stage_map_entries`).
- 영문·한국어 명세 및 [최적화 파이프라인 설계](../../design/mir/optimization-pipeline.md#피연산자의-값) 갱신.
- [`collections_map_entry_update_order_e2e.rs`](../../../crates/avocet-cli/tests/collections_map_entry_update_order_e2e.rs) 회귀 테스트 추가.

### 제외

- 맵 저장 구조와 ABI 변경.

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 평가 순서와 맵 규칙, [RFC-0022](../../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)의 복합 대입 순서.
- 설계: [피연산자의 값](../../design/mir/optimization-pipeline.md#피연산자의-값).

## 수정 계획

1. [x] 키 부재 및 우변 키 제거 시의 트랩 시점을 리스트 경계 검사 규칙과 일치하도록 영문·한국어 명세에 명시한다.
2. [x] [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)에서 장소 계산(`lower_update_place`)과 맵 원소 스테이징(`stage_map_entries`)을 분리해, 일반 대입·메서드는 우변/인자 평가 뒤 원소를 읽고 복합 대입은 기존 값을 먼저 읽은 뒤 우변이 맵을 바꿀 수 있으면 저장 전 다시 읽어 부분만 덮어쓴다.
3. [x] JIT·Debug·LLVM Release·WASM의 결과, 키 부재/제거 `E3099` 트랩, 불변식, 공유 맵 COW와 엄격 할당 감사를 회귀 테스트로 고정한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 부분 대입·트랩·소유권 | `cargo nextest run -j 2 -p avocet-cli --test map_entry_update_order_e2e` | JIT·Debug·LLVM Release·WASM 일치, `E3099` 트랩 시점, 엄격 할당 감사 | 9/9 통과 |
| 복합 대입 회귀 | `cargo nextest run -j 2 -p avocet-cli --test compound_assignment_order_e2e` | 새 실패 0건 | 3/3 통과 |
| 관련 테스트 1차 | `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`와 맵·`mut` 인자·복합 대입 관련 CLI 테스트 15개 파일 | 새 실패 0건 | 347개 중 345개 통과. 새 트랩 테스트 1개가 60초를 넘어 사례별로 나누었고, 픽스처 목록 1개를 고침(아래 결과) |
| 관련 테스트 2차 | `wasm_cli_e2e`, `map_entry_update_order_e2e`, `remediation_r1_e2e`, `remediation_r2_e2e` | 실패 0건 | 136/136 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 일반 부분 대입의 키 존재 확인이 우변 평가 뒤 저장 시점으로 이동하며, 복합 대입은 기존 값 읽기(우변 전)와 저장 시점 모두 확인한다. 리스트 경계 검사와 동일한 계약으로 두 명세에 고정했다.
- 문제가 있으면 `lower_update_place`/`stage_map_entries`를 되돌리고 제한을 기록한다.

## 결과

[`language_ui_fixtures_and_native_values_e2e.rs`](../../../crates/avocet-cli/tests/language_ui_fixtures_and_native_values_e2e.rs)의 픽스처 목록 실패는 이 변경이 아니라 앞선 [비동기 프레임 지원](2026-12-26-native-async-frame-support.md)에서 생겼다. 이제 통과하는 픽스처 3개가 `E4017`을 기대하는 목록에 남아 있어 목록에서 뺐다.

맵 원소의 필드·원소 부분 대입, 부분 복합 대입, `.push` 및 `mut self` 메서드 호출이 우변·인자의 다른 변경을 보존하며, JIT·Debug·LLVM Release·WASM에서 결과가 일치한다. Windows x86-64에서 검증했으며 Linux·macOS 및 전체 워크스페이스 회귀는 모든 hotfix 완료 후 일괄 확인한다.

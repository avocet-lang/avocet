# Hotfix: 계약식의 리스트 인덱스가 빌드에서 실패함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `CON-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`requires xs[0] > 0`이 `check`를 통과한 뒤 `unsupported expression in contract clause: Index`로 끝난다. 오류에 코드와 위치가 없다.

### 기대 동작

함수 본문과 같은 값으로 계약을 검사한다.

### 재현

케이스: [`testset/defects/contract_list_index.avo`](../../../testset/defects/contract_list_index.avo)

```avocet
fn head(items: [i64]) -> i64
    requires items.len > 0
    requires items[0] > 0
{
    return items[0]
}

test "a precondition can read a list element" {
    assert head([4, 5]) == 4
}

test "a failed element precondition traps" {
    assert head([-1]) == -1
}
```

```text
avocet test --offline testset/defects/contract_list_index.avo
```

```text
error: Cranelift JIT failed: unsupported expression in contract clause: Index { base: HirExpr { kind: Local(LocalId(0)), ty: List(I64), span: ByteSpan { start: 71, end: 76 } }, index: HirExpr { kind: 
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | error: AOT build failed: unsupported expression in contract clause: Index { base |
| `avocet run --release` | cannot lower 1 of 2 functions |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-codegen-cranelift/src/support/contracts.rs`가 계약식을 본문과 따로 하강하며 `Index`를 처리하지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §5: `requires <expr>`와 `ensures <expr>`는 식의 종류를 제한하지 않는다. 컴파일러 저장소의 RFC-0030(초안)은 호출이 아닌 식을 제한하지 않는다고 적는다. 미해결 계획 `2026-12-26-contract-clause-calls.md`는 함수·메서드 호출만 다룬다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/contract_list_index.avo`](../../../testset/defects/contract_list_index.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 계약식을 본문과 같은 하강으로 처리한다. 범위를 벗어난 인덱스는 본문과 같이 `E3023`으로 트랩한다. 그 전까지는 `check`가 위치와 함께 거부하게 한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `contract_list_index` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_contract_clause_calls_e2e`, `language_contract_conditions_e2e`, `language_contract_old_values_e2e` | 모두 통과 | 16건 통과 |

## 결과

[11e](2026-12-26-contract-clause-calls.md)가 계약식을 본문과 같은 MIR 함수로 하강하면서 해결됐다. 별도 수정은 없다. `language_contract_clause_calls_e2e`가 JIT, Debug, LLVM Release, WASM에서 같은 결과를 확인한다. 인덱스를 쓰는 조건, 위반(`E3012`), 범위를 벗어난 인덱스(`E3023`)를 포함한다. 이 케이스는 `language_defect_cases_e2e`에도 추가했다.

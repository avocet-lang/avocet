# Hotfix: 복합 대입의 왼쪽 값 평가 시점

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

복합 대입이 우변을 평가한 뒤 왼쪽 값을 읽는다. 우변이 대상을 바꾸면 `n += f(n)`과 `n = n + f(n)`의 결과가 다르다. 리스트 원소의 인덱스가 범위를 벗어나도 우변을 먼저 실행한다.

### 기대 동작

대상의 기존 값을 먼저 읽고 우변을 평가한다. 두 식의 결과가 같고, 대상을 읽다가 트랩하면 우변을 실행하지 않는다.

### 재현

`avocet run`, `avocet run --release`, WASM 빌드에서 모두 `12 2`를 출력했다. 기대값은 `2 2`다.

```avocet
fn bump(n: mut i64) -> i64 {
    n += 10
    return 1
}

pub fn main() {
    let mut n = 1
    n += bump(n)
    let mut m = 1
    m = m + bump(m)
    println("{n} {m}")
}
```

## 영향과 원인

- 영향: 우변이 대상을 바꾸거나, 대상 읽기의 트랩과 우변의 부작용이 함께 있는 복합 대입. 모든 백엔드가 같았다.
- 계약: 승인된 [RFC-0022](../../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)가 위치 평가, 기존 값 읽기, 우변 평가, 연산, 저장의 순서를 이미 정했다. 두 명세에 이 순서가 빠져 있어 백로그는 이를 미정으로 기록했다. 새로 결정한 의미론은 없으며 RFC와 어긋난 구현 결함이다.
- 원인: [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)가 대상을 장소로만 적고 우변을 하강한 뒤 `CompoundAssign`을 만들었다. 이 명령은 실행되는 시점에 대상을 읽는다. 이항 연산은 [`evaluation_order`](../../../crates/avocet-mir/src/cfg_builder/evaluation_order.rs)로 왼쪽 값을 먼저 읽지만 복합 대입은 이를 쓰지 않았다.

## 범위

### 포함

- 변수·필드·튜플·리스트·맵 원소의 복합 대입, 두 명세와 설계 문서, 회귀 테스트.

### 제외

- [맵 원소의 부분 대입이 우변의 변경을 덮어쓰는 결함](../2026-12-26-map-entry-writeback.md). 일반 대입에도 있는 별개 결함이다.
- [필드와 원소를 가변 인자로 전달](2026-12-26-mutable-place-arguments.md).

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 산술·비트 연산 절.
- 설계: [RFC-0022](../../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md), [피연산자의 값](../../design/mir/optimization-pipeline.md#피연산자의-값).

## 수정 계획

1. [x] 세 백엔드의 현재 순서를 재현하고 기존 계약을 확인한다.
2. [x] 두 명세에 RFC-0022의 순서를 적는다.
3. [x] 공통 MIR 하강에서 필요한 경우에만 기존 값을 먼저 읽는다.
4. [x] 값·트랩·소유권 회귀 테스트를 추가하고 관련 문서를 고친다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 순서와 소유권 | `cargo nextest run -p avocet-cli --test compound_assignment_order_e2e` | JIT·Debug·Release·WASM 일치, JIT 엄격 할당 감사 통과 | 3개 통과 |
| 관련 크레이트 | `cargo nextest run -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir` | 새 실패 0건 | 183개 통과, 2개 건너뜀 |
| 관련 CLI 회귀 | 9번 hotfix와 합친 상태에서 가변 접근·맵·FFI·LLVM·WASM 바이너리 26개 | 새 실패 0건 | 375개 통과 |
| 성능 | 리스트 원소 복합 대입 6억 회의 LLVM Release 실행 | 회귀 없음 | 수정 전 0.31초, 수정 후 0.31초 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 기존 값을 먼저 읽으면 저장이 일반 대입이 된다. 중첩 원소의 일반 대입(`xs[0].n = 3`)은 리스트 리터럴이 스택에 있을 때 `E4017`로 거부되던 기존 결함이 있어, 처음 구현은 `element_compound_e2e` 2개를 실패시켰다. [탈출 분석](../../design/memory/stack-promotion.md)이 중첩 대입의 루트도 힙에 두도록 고쳤다.
- 우변이 대상을 바꾸는 기존 프로그램의 결과가 달라진다. RFC-0022가 정한 결과다.
- 먼저 읽을 필요가 없는 복합 대입의 MIR은 바뀌지 않는다.

## 결과

`n += f(n)`과 `n = n + f(n)`의 결과가 같아졌고, 대상 읽기에서 트랩하면 우변을 실행하지 않는다. 우변이 리스트를 줄여 저장할 위치가 없어지면 저장할 때 `E3023`으로 트랩한다. Windows x86-64에서만 실행했으며 Linux·macOS는 검증하지 않았다. 전체 워크스페이스 회귀는 모든 hotfix를 마친 뒤 한 번 실행한다.

# Hotfix: 반복문 레코드의 분기 읽기

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

반복문 안에서 만든 레코드나 짧은 리스트를 같은 반복의 다른 분기에서 읽으면 JIT과 `--release`가 `E4017`로 거부한다. WASM은 정상이다. 백로그의 기록보다 범위가 넓어 분기 하나, `while`, 리스트에서도 실패했다. 튜플과 반복문 밖의 레코드는 통과했다.

### 기대 동작

네이티브 백엔드가 이 코드를 컴파일하고 WASM과 같은 결과를 낸다. 다음 반복까지 남는 값은 덮어써지지 않는다.

### 재현

`avocet run`과 `avocet run --release`로 실행한다.

```avocet
struct R { n: i64, s: str }

pub fn main() {
    for i in 0..4 {
        let r = R { n: i, s: "x" }
        if i > 1 {
            println("big {r.n}")
        }
        if i < 3 {
            println("small {r.s}")
        }
    }
}
```

## 영향과 원인

- 영향: 네이티브 백엔드 전체. LLVM Release도 Cranelift와 같은 지원 판정을 거친다.
- 원인: 스택에 둔 값은 할당 지점마다 슬롯 하나를 쓰고 반복마다 덮어쓴다. [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)의 `stack_values_stay_in_block`은 반복문 안의 스택 값이 한 기본 블록 안에서만 쓰이는지 검사하고, 아니면 함수를 거부했다.
- [`escape.rs`](../../../crates/avocet-mir/src/escape.rs)는 할당 직전의 생존 변수를 보고 이전 반복의 참조가 남는 값을 이미 힙에 둔다. 백엔드 검사는 같은 위험을 더 거칠게 다시 본 것이며, 분기에서 읽기만 하는 안전한 값까지 막았다.
- 생존 분석은 `list.contains(i)`처럼 callee 문자열에 적힌 수신자를 사용으로 세지 않았다. 확인한 사례에서는 뒤따르는 `drop`이 사용으로 잡혀 잘못된 결과가 없었다.

## 범위

### 포함

- 네이티브 백엔드의 중복 검사 제거, 생존 분석의 수신자 처리, 회귀 테스트.

### 제외

- 언어 의미론 변경과 스택 승격 대상의 확대.

## 관련 계약과 설계

- 설계: [탈출 분석과 스택 승격](../../design/memory/stack-promotion.md).
- 명세 변경은 없다. 이미 유효한 프로그램을 네이티브 백엔드가 거부한 구현 결함이다.

## 수정 계획

1. [x] 재현하고 백엔드 검사와 탈출 분석의 판정을 비교한다.
2. [x] 생존 분석이 callee에 적힌 수신자를 사용으로 세게 한다.
3. [x] 백엔드의 중복 검사를 제거하고 슬롯 수명 판정을 탈출 분석 한 곳에 둔다.
4. [x] MIR과 네 실행 경로의 회귀 테스트를 추가하고 설계 문서를 고친다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본 사례 | 위 재현의 `for`·`while`·분기 하나·리스트 변형 | 세 백엔드의 출력이 같음 | 수정 전 JIT·Release `E4017`, 수정 후 일치 |
| 실행 결과와 소유권 | `cargo nextest run -p avocet-cli --test loop_stack_branch_reads_e2e` | JIT·Debug·Release·WASM 출력 일치, JIT 엄격 할당 감사 통과 | 통과 |
| 승격 여부 | `cargo nextest run -p avocet-mir --test escape_analysis_tests` | 분기 읽기는 스택, 다음 반복에 남는 값은 힙 | 8개 통과 |
| 관련 크레이트 | `cargo nextest run -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir` | 새 실패 0건 | 183개 통과, 2개 건너뜀 |
| 관련 CLI 회귀 | 값·소유권·`E4017` 판정·WASM 바이너리 20개 | 새 실패 0건 | 308개 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 탈출 분석이 다음 반복에 남는 참조를 놓치면 값이 덮어써진다. 이전 값 보관, 내부 레코드 보관, 선택값 경유, 내장 메서드 수신자를 회귀 테스트로 고정했다.
- 문제가 있으면 해당 할당을 힙에 두도록 `escape.rs`를 고친다. 백엔드 검사를 되살리면 유효한 프로그램이 다시 거부된다.

## 결과

반복문 안의 레코드와 리스트를 여러 분기, `match`, 중첩 반복문, 반복문 안의 `return`에서 읽을 수 있다. LLVM은 슬롯을 진입 블록에 두므로 반복마다 스택이 늘지 않는다. Windows x86-64에서만 실행했으며 Linux·macOS는 검증하지 않았다. 전체 워크스페이스 회귀는 모든 hotfix를 마친 뒤 한 번 실행한다.

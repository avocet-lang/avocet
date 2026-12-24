# Hotfix: 왼쪽 `none`과 타입이 덜 정해진 `Result`의 동등 비교 결함 수정

상태: `complete` | 담당: `0.1.6-w1` | 작성일: `2026-12-23`

## 문제

피연산자의 위치나 형태만 바꿔도 비교가 거부된다. `hotfix` 브랜치 `91e8d8f`, x86_64 Linux에서 확인했다.

### 현재 동작

**A. `none`이 왼쪽에 있으면 E4017이다.**

~~~avo
fn main() {
    let m: i64? = none
    println(none == m)
}
~~~

~~~text
error[E4017]: Native code for 'x86_64-unknown-linux-gnu' does not support this operation producing 'bool' in this body yet.
~~~

`m == none`은 `true`를 출력한다.

**B. `Ok`와 `Err`를 직접 비교하면 내부 타입 이름이 보인다.**

| 식 | 결과 |
| --- | --- |
| `Ok(1) == Ok(1)` | `true` |
| `Ok(1) == Err("e")` | E4001: `type '<error>' does not support value equality through Result.Err payload` |
| `Err("e") == Ok(1)` | E4001: `type '<error>' ... through Result.Ok payload` |
| `Err("a") == Err("a")` | E4001: 위와 같음 |

### 기대 동작

- `none == m`과 `m == none`의 결과가 같다.
- 양쪽에서 타입을 모두 알 수 있는 `Ok(1) == Err("e")`는 비교된다. `Err("a") == Err("a")`처럼 정할 수 없는 타입이 남으면 허용할지 거부할지를 계약으로 정하고, 거부하면 원인을 설명한다. 어느 경우에도 `<error>`를 보이지 않는다.

### 재현

위 식을 `println(...)`에 넣고 `avocet run <파일>`을 실행한다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: A는 네이티브 코드 생성, B는 모든 타깃. 피연산자를 바꾸거나 값을 타입이 적힌 변수에 담으면 피할 수 있다.
- 원인 판단:
  - A(확인): [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/jit_ownership.rs)의 지원 판정이 오른쪽이 `ConstNone`인 경우만 받는다. HIR은 양쪽의 `none`을 모두 받는다.
  - B(확인): [`lower.rs`](../../crates/avocet-hir/src/lower.rs)가 비교 계획을 왼쪽 타입으로만 만든다. `Err("e")`의 `Ok` 타입은 정해지지 않아 `Ty::Error`이고, 이것이 비교할 수 없는 타입으로 보고된다. `Ok`끼리의 비교만 `compares_inferred_ok_values`로 예외 처리한다.
- 근거: A와 `Err("err") == Ok(1)`은 `78f482b` 직전의 `ff2645a`에서도 거부됐다. 당시 B의 진단은 E4017이었다.
- 명세상 제한인지 구현 결함인지: A는 구현 결함이다. B에서 `Ok(1) == Err("e")`는 결함이고, 끝까지 타입을 알 수 없는 비교는 계약이 불명확하다.

## 범위

### 포함

- 왼쪽 `none`의 비교.
- 양쪽 피연산자로 정해지는 `Result` 타입의 비교와 `<error>` 진단.

### 제외

- 비교 가능한 타입의 확대와 `Result` 타입 추론 규칙의 일반화.

## 관련 계약과 설계

- 명세: [영문 명세](../spec/avocet-spec.md)의 옵션, `Result`, 구조적 동등 비교.
- 설계 또는 ADR: [RFC-0019](../rfcs/0019-structural-value-comparison.md), [ValueEqPlan 설계](../design/mir/value-equality-plan.md).
- 기존 회귀 테스트·사례: `avocet-hir`의 `rejects_equality_on_types_without_value_equality`가 `Err("err") == Ok(a)`를 거부 사례로 둔다. 거기서는 `a`가 레코드라 고친 뒤에도 거부되어야 한다.

## 수정 계획

1. [x] 타입을 정할 수 없는 `Err("a") == Err("a")`의 처리를 영문·한국어 명세([`avocet-spec.md`](../spec/avocet-spec.md), [`avocet-spec.ko.md`](../spec/avocet-spec.ko.md))에 먼저 확정했다. 양쪽 피연산자에서 `T`·`E`를 함께 추론하고, `Ok == Ok` 또는 `Err == Err`처럼 반대편 변형에 도달할 수 없을 때만 도달 불가능한 타입을 `()`로 기본 설정한다.
2. [x] `none == x`와 `none != x`를 `x == none`·`x != none`과 동일한 경로로 처리했다(Cranelift `jit_ownership.rs`·`jit_contracts.rs`, MIR `value_eq_glue.rs`, MLIR/LLVM `lower.rs`·`native_release.rs`·`llvm_lower.rs`의 `avocet.none_eq` — `Id<T>?` `i128` 및 계약식 포함). 좌→우 평가 순서와 임시값 해제를 유지한다.
3. [x] HIR [`lower.rs`](../../crates/avocet-hir/src/lower.rs)에서 양쪽 피연산자 타입을 통합(`merge_eq_ty`)해 비교 계획을 세우고 도달 불가능한 `Result` 반쪽을 `()`로 치환하며, 양쪽 피연산자 타입을 구체화(`refine_expr_ty`)해 `<error>`가 진단이나 코드 생성으로 새지 않도록 고쳤다.
4. [x] `==`·`!=`, 피연산자 순서, `requires none == x`, 임시값 평가 순서 및 `Result` 조합 회귀를 `avocet-hir`와 `lang6_value_eq_functions_e2e`에 추가해 JIT·Debug·실제 LLVM Release·WASM에서 검증했다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 왼쪽 `none` | `lang6_value_eq_functions_e2e::left_none_and_result_equality_match_on_every_backend` (`i64?`, `str?`, `Flat?`, `Color?`, `Id<Flat>?`, `none == none`, `requires none == x`, 평가 순서) | `x == none`, `x != none`과 같은 값, LLVM fallback 0 | 통과 (JIT, Debug, 실제 LLVM Release, `wasm32-wasip2` 빌드 + Node.js V8 Core WASM 실행; Wasmtime CLI 미설치로 컴포넌트 실행은 미실행) |
| `Result` 조합 | `avocet-hir` 단위 테스트 + `lang6_value_eq_functions_e2e` (`Ok(1) == Err("e")`, `Err("e") == Ok(1)`, `Err("a") == Err("a")`, `Err("err") == Ok(a)`, `Err("a") == Err(1)`, `Ok(1) == Err(unknown)`) | 타입이 정해지는 식은 실행되고 `<error>`가 나오지 않음 | 통과 (`Err("err") == Ok(a)`는 `Result.Ok payload -> Handler.run` 보고, `<error>` 0건) |
| 소유권 | `AVOCET_STRICT_ALLOC_AUDIT=1` | 누수·이중 해제 0 | 통과 |
| 관련 회귀 | `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked ...` | 새 실패 없음 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 임시 옵션을 비교한 뒤의 해제, 피연산자 평가 순서.
- 실패 시 복구 또는 변경 되돌리기: HIR 타입 통합과 백엔드 `none` 하강이 독립 모듈에 분리되어 있어 개별 되돌리기가 가능하다.

## 결과

`0.1.6-w1`에서 영문·한국어 명세 확정, HIR 양쪽 피연산자 통합 및 도달 불가 `Result` 반쪽 `()` 기본화, Cranelift·MLIR/LLVM·계약식의 왼쪽 `none` 및 `Id<T>?` `avocet.none_eq` 하강을 구현하고 회귀 테스트를 추가했다. Windows 환경에서 JIT(`AVOCET_STRICT_ALLOC_AUDIT=1`), Debug AOT, 실제 LLVM Release(`llvm-fns` 전원 LLVM, fallback 0), `wasm32-wasip2` 빌드 및 Node.js V8 Core `.wasm` 실행에서 모두 동일 결과를 확인했다(Wasmtime CLI는 이 Windows 호스트에 미설치).

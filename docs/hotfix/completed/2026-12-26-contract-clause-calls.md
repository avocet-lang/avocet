# Hotfix: 계약식의 함수·메서드 호출이 빌드에서 실패함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 문제

### 현재 동작

`requires`나 `ensures`에서 함수나 메서드를 호출하면 `avocet check`는 통과하지만 모든 백엔드의 빌드가 실패한다. 네이티브 Debug와 JIT의 오류에는 오류 코드와 위치가 없고 컴파일러 내부 구조가 그대로 나온다.

### 기대 동작

지원하는 계약식은 모든 백엔드에서 검사된다. 지원하지 않는 계약식은 `avocet check`가 위치와 함께 진단한다.

### 재현

```avocet
fn positive(n: i64) -> bool {
    return n > 0
}

fn f(n: i64) -> i64
    requires positive(n)
{
    return n
}

pub fn main() {
    println(f(1))
}
```

Windows x86-64에서 확인한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `ok: 0 errors, 0 warnings` |
| `avocet run` | `AOT build failed: unsupported expression in contract clause: Call { callee: Function(FnId(0)), …` |
| `avocet test` | `Cranelift JIT failed: unsupported expression in contract clause: …` |
| `avocet build --release` | `LLVM Release cannot lower 1 of 3 functions` |
| `avocet build --target=wasm32-wasip2` | `unsupported wasm32-wasip2 operations: avocet.contract_cond` |

`n.abs() > 0`, `s.starts_with("a")`, `xs.contains(1)`도 같은 방식으로 실패한다. `Duration`의 `d.as_millis() > 0`과 `d > time.ms(0)`은 네이티브 Debug와 JIT에서 같은 오류를 확인했다. 비교, 산술, `s.len`은 통과한다. `invariant`에서 함수를 호출하면 `avocet check`가 `E4017`로 거부한다.

## 영향과 원인

- 영향: 명세의 `requires <expr>`를 따른 프로그램이 검사를 통과한 뒤 빌드에서 실패한다. 오류만으로는 고칠 위치를 알 수 없다.
- 원인: Cranelift의 [`jit_contracts.rs`](../../../crates/avocet-codegen-cranelift/src/support/contracts.rs)는 계약식을 따로 하강하며 숫자 변환이 아닌 호출을 처리하지 않는다. MLIR 경로는 이런 계약식을 `avocet.contract_cond`로 남기고 LLVM과 WASM이 이를 하강하지 않는다.
- `check`의 네이티브 지원 검사는 `requires`와 `ensures`의 식을 확인하지 않았다.

## 범위

### 포함

- `requires`와 `ensures`의 함수·메서드 호출, `check`와 백엔드의 일치, 네 백엔드의 회귀 테스트.

### 제외

- LLVM의 `old(...)` 하강. [별도 계획](2026-12-26-llvm-old-contracts.md)에서 다룬다.

## 관련 계약과 설계

- 명세: [계약 프로그래밍](../../spec/avocet-spec.ko.md)의 `requires`와 `ensures`. 작성 당시에는 식의 종류를 제한하지 않았고, 부작용이 있는 호출의 허용 여부도 정하지 않았다.
- 결정: [RFC-0030](../../rfcs/0030-contract-clause-calls.md), [ADR-0028](../../adr/0028-contract-clause-calls.md)
- 설계: [계약식 하강](../../design/mir/contract-clauses.md)
- 품질 기준: [백엔드 일치](../../quality/backend-parity.md)

## 수정 계획

1. [x] 허용할 호출의 범위를 정하고 두 명세에 적는다.
2. [x] `check`가 지원하지 않는 계약식을 위치와 함께 진단하게 한다.
3. [x] 허용한 호출을 함수 본문과 같은 하강으로 각 백엔드에서 지원한다.
4. [x] 통과, 위반, 거부 사례의 회귀 테스트를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 JIT, Debug, Release, WASM으로 실행 | `1`, 또는 `check`의 진단 | 네 백엔드에서 통과 |
| 계약 위반 | 각 백엔드에서 `f(0)` 실행 | `requires`는 `E3012` | 통과. `ensures`는 `E3013`, 평가 중 트랩은 원래 코드 |
| 거부 | `contract_call_tests`, MCP·LSP·CLI 테스트 | 같은 위치의 `E4030` | 통과 |
| 관련 회귀 | 계약 테스트와 네 백엔드의 E2E | 모두 통과 | 통과. 아래 회귀 검증 참조 |

## 위험과 복구

- 계약식의 호출이 값을 만들면 해제가 필요하다. 할당 감사로 누수를 확인한다.
- 현재 빌드에 실패하는 프로그램만 영향을 받는다.

## 결과

- 조건과 `old(...)`를 각각 MIR 함수로 만들고 CFG에서 호출한다. Cranelift와 MLIR에 따로 있던 계약식 해석기는 제거했다.
- 허용하지 않는 호출은 `avocet check`, 빌드, MCP, LSP에서 `E4030`으로 보고한다.
- WASM에서 거부하던 `old(...)`가 동작하고, WASM의 사후 조건 위반은 `E3013`으로 구분된다.
- 작업 중 다른 결함을 찾아 함께 고쳤다. LLVM Release에서 `invariant name.len > 0`이 필드 대신 레코드를 만드는 함수의 지역 변수를 읽어, 올바른 레코드가 `E3014`로 실패했다.

짧은 함수를 반복 호출하는 측정 프로그램으로 이전 빌드와 비교했다(Windows x86-64, ms, 이전 → 이후).

| 사례 | Release | Debug |
| --- | --- | --- |
| 정수 `requires`와 `ensures` | 3 → 3 | 30 → 38 |
| `old`가 있는 누적 | 239 → 242 | 417 → 433 |
| `requires a.len == b.len` 내적 | 33 → 33 | 210 → 211 |
| 리스트를 제자리에서 갱신하는 짧은 함수 | 520 → 507 | 1240 → 1850 |

Debug는 계약 함수를 인라인하지 않는다. 마지막 사례는 원소 하나를 쓰는 호출마다 계약 함수를 세 번 부른다. 계약식이 하던 계산은 같고, Release의 성능이 유지되므로 받아들였다.

Linux와 macOS 실행은 미실행이다. [Duration.div hotfix](2026-12-26-duration-div-variable.md)의 테스트를 쓰다가 발견했다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)

# Hotfix: 계약식의 함수·메서드 호출이 빌드에서 실패함

상태: `draft` | 담당: `미정` | 작성일: `2026-12-26`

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
- 원인: Cranelift의 [`jit_contracts.rs`](../../crates/avocet-codegen-cranelift/src/jit_contracts.rs)는 계약식을 따로 하강하며 숫자 변환이 아닌 호출을 처리하지 않는다. MLIR 경로는 이런 계약식을 `avocet.contract_cond`로 남기고 LLVM과 WASM이 이를 하강하지 않는다.
- 가설: `check`의 네이티브 지원 검사가 `requires`와 `ensures`의 식을 확인하지 않는다. 첫 단계에서 확인한다.

## 범위

### 포함

- `requires`와 `ensures`의 함수·메서드 호출, `check`와 백엔드의 일치, 네 백엔드의 회귀 테스트.

### 제외

- LLVM의 `old(...)` 하강. [별도 계획](completed/2026-12-26-llvm-old-contracts.md)에서 다룬다.

## 관련 계약과 설계

- 명세: [계약 프로그래밍](../spec/avocet-spec.ko.md)의 `requires`와 `ensures`. 식의 종류를 제한하지 않으며, 부작용이 있는 호출의 허용 여부는 정하지 않는다.
- 결정: [백로그](../roadmap/backlog.md#검토-필요)의 계약식에서 허용할 호출
- 품질 기준: [백엔드 일치](../quality/backend-parity.md)

## 수정 계획

1. [ ] 허용할 호출의 범위를 정하고 두 명세에 적는다.
2. [ ] `check`가 지원하지 않는 계약식을 위치와 함께 진단하게 한다.
3. [ ] 허용한 호출을 함수 본문과 같은 하강으로 각 백엔드에서 지원한다.
4. [ ] 통과, 위반, 거부 사례의 회귀 테스트를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 JIT, Debug, Release, WASM으로 실행 | `1`, 또는 `check`의 진단 | 미실행 |
| 계약 위반 | 각 백엔드에서 `f(0)` 실행 | `requires`는 `E3012` | 미실행 |
| 관련 회귀 | 계약 테스트와 네 백엔드의 E2E | 모두 통과 | 미실행 |

## 위험과 복구

- 계약식의 호출이 값을 만들면 해제가 필요하다. 할당 감사로 누수를 확인한다.
- 현재 빌드에 실패하는 프로그램만 영향을 받는다.

## 결과

구현 전이다. [Duration.div hotfix](completed/2026-12-26-duration-div-variable.md)의 테스트를 쓰다가 발견했다.

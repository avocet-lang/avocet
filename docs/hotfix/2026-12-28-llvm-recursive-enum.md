# Hotfix: LLVM Release가 자신을 담는 enum을 거부함

상태: `초안` | 담당: `미정` | 작성일: `2026-12-28`

## 문제

### 현재 동작

자신을 직접 또는 구조체를 거쳐 담는 `enum`의 값을 만들면 LLVM Release 빌드가 실패한다. `check`는 통과하고 Debug는 올바르게 실행된다.

### 기대 동작

`check`를 통과한 재귀 `enum`은 Debug와 LLVM Release에서 같은 결과를 낸다. 해제할 때 누수나 이중 해제가 없다.

### 재현

```avocet
pub enum Op { Leaf, Neg(Op) }

fn depth(n: Op) -> i64 {
    return match n { Op.Leaf => 1, Op.Neg(m) => 1 + depth(m) }
}

pub fn main() { println(depth(Op.Neg(Op.Leaf))) }
```

Release는 `operation 'avocet.enum_variant': main`으로 실패한다. 2026-12-28에 Windows x86-64에서 확인했다.

| 타입 | Debug | Release |
| --- | --- | --- |
| `enum Op { Leaf, Neg(Op) }` | 정상 | 실패 |
| `struct Node { op: Op, id: i64 }`, `enum Op { Leaf, Neg(Node) }` | 정상 | 실패 |
| `struct Node { op: Op, id: i64 }`, `enum Op { Leaf, Add([Node]) }` | 정상 | 실패 |
| 재귀하지 않는 `enum Op { Leaf, Neg(Node) }` | 정상 | 정상 |

## 영향과 원인

- 영향받는 사용자·기능·타깃: 네이티브 LLVM Release에서 식 트리나 계산 그래프를 `enum`으로 표현하는 프로그램.
- 원인 판단: [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)의 `native_enum_variant`는 해제 배치에 재귀 참조(`^`)가 있으면, 그 참조가 자신의 리스트(`B(^n)`)일 때만 값을 만든다. 나머지는 태그 없는 `avocet.enum_variant`가 되어 이후 단계에서 거부된다.
- 근거: 위 표와 소스. 해당 주석은 Cranelift도 이런 `enum`을 만들지 않는다고 설명하지만 Debug는 정상 실행된다. 주석이 현재 동작과 맞지 않는다.
- 명세상 제한인지 구현 결함인지: 구현 결함.
- 확인이 필요한 점: 이 제한을 없앴을 때 LLVM의 해제 코드가 직접 재귀와 상호 재귀를 올바르게 처리하는지는 아직 확인하지 않았다.

## 범위

### 포함

- 직접 재귀, 구조체를 거친 재귀, 구조체의 리스트를 거친 재귀, 두 `enum`의 상호 재귀.
- 생성, `match`, 복사, 쓰기 시 복사, 해제.

### 제외

- 재귀 타입의 구조적 동등 비교와 WASM 지원.
- 재귀 `enum`의 메모리 배치 변경.

## 관련 계약과 설계

- 명세: 의미는 바꾸지 않는다.
- 설계: [해제 계획](../design/memory/release-plan.md), [지연 해제](../design/memory/deferred-drop.md), [LLVM](../design/codegen/llvm.md)
- 기존 회귀 테스트·사례: [`llvm_values_and_traps_e2e.rs`](../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)

## 수정 계획

1. [ ] 공통 `ReleasePlan`이 위 재귀 형태를 모두 표현하는지, LLVM의 해제 함수가 재귀 참조를 같은 방식으로 처리하는지 확인한다.
2. [ ] 확인된 형태의 제한을 없애고 틀린 주석을 고친다. 지원할 수 없는 형태가 있으면 이유를 기록한다.
3. [ ] 형태별 픽스처를 JIT, Debug, Release에서 비교한다. 깊이가 큰 값의 해제가 스택을 넘기지 않는지도 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 표의 형태를 JIT, Debug, `build --release`로 실행 | Cranelift 전환 없이 같은 결과 | 미실행 |
| 소유권 | 엄격 할당 감사와 할당·해제 수 비교 | 누수와 이중 해제 0건 | 미실행 |
| 깊은 값 | 깊이 100만의 값을 만들고 해제 | 정상 종료 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 리스트로 재귀하는 기존 `enum`(`Column([Node<M>])`)의 해제.
- 실패 시 복구: 제한을 되돌린다. 그동안 사용자는 `--allow-cranelift-fallback`을 쓰거나, 연산 번호와 입력 색인을 가진 구조체의 리스트로 그래프를 표현할 수 있다.
- 배포 순서: [0.1.9-w4](../roadmap/schedule-0.1.9.md)에 배정했다. 텐서 접근 작업과 독립적이다.

## 결과

미구현.

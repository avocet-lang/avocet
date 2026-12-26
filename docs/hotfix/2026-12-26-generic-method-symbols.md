# Hotfix: 같은 이름의 제네릭 메서드가 충돌함

상태: `draft` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

한 모듈의 두 제네릭 타입에 이름이 같은 메서드가 있고 같은 타입 인자로 구체화하면, LLVM Release와 WASM 빌드가 `MLIR verify error: duplicate function '@get__i64'`로 실패한다. 네이티브 `check`는 통과한다.

### 기대 동작

Debug 빌드와 같은 결과를 낸다.

### 재현

```avocet
pub struct A<T> { pub v: T }
impl<T> A<T> { pub fn get(self) -> T { return self.v } }

pub struct B<T> { pub v: T
    pub w: i64 }
impl<T> B<T> { pub fn get(self) -> i64 { return self.w } }

pub fn main() {
    let a = A { v: 1 }
    let b = B { v: 2, w: 30 }
    println(a.get() + b.get())
}
```

`avocet run`은 `31`을 출력한다. `avocet run --release`와 `avocet build --target wasm32-wasip2`는 위 오류로 실패한다. (Windows x86-64)

## 영향과 원인

- 영향받는 타깃: LLVM Release, WASM.
- 원인: [`monomorph.rs`](../../crates/avocet-mir/src/monomorph.rs)의 `instantiate_fn`이 메서드 인스턴스의 본문 이름을 타입 없이 `메서드__인자`로 만든다. MLIR 하강은 이 이름을 그대로 심볼로 쓴다.
- 다른 모듈의 본문은 WASM 링크가 `lib.A<i64>.get__i64`처럼 타입을 붙이므로 충돌하지 않는다.
- 구현 결함이다.

## 범위

### 포함

- 같은 모듈에 있는 제네릭 타입의 메서드 인스턴스 이름과 이를 찾는 모든 백엔드.

### 제외

- 제네릭 구체화 규칙의 변경.

## 관련 계약과 설계

- 설계: [WASM](../design/codegen/wasm.md), [백엔드 일치 기준](../quality/backend-parity.md)

## 수정 계획

1. [ ] 구체화할 때 본문 이름에 타입을 붙이는 방법을 정하고, 이 이름을 읽는 Cranelift, LLVM, WASM 코드를 확인한다.
2. [ ] 수정하고 JIT, Debug, Release, WASM 회귀 테스트를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 네 백엔드로 실행 | 모두 `31` | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 제네릭 메서드 호출 해석과 증분 캐시의 심볼 이름.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

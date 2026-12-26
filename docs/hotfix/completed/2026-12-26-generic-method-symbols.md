# Hotfix: 같은 이름의 제네릭 메서드가 충돌함

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 수정 전 동작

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
- 원인: [`monomorph.rs`](../../../crates/avocet-mir/src/monomorph.rs)의 `instantiate_fn`이 메서드 인스턴스의 본문 이름을 타입 없이 `메서드__인자`로 만들었다. MLIR 하강은 이 이름을 그대로 심볼로 썼다.
- 다른 모듈의 본문은 WASM 링크가 `lib.A<i64>.get__i64`처럼 타입을 붙이므로 충돌하지 않는다.
- 구현 결함이다.

## 범위

### 포함

- 같은 모듈에 있는 제네릭 타입의 메서드 인스턴스 이름과 이를 찾는 모든 백엔드.

### 제외

- 제네릭 구체화 규칙의 변경.

## 관련 계약과 설계

- 설계: [제네릭 단형화](../../design/frontend/generics-and-type-inference.md#단형화), [WASM](../../design/codegen/wasm.md), [백엔드 일치 기준](../../quality/backend-parity.md)

## 수정 계획

1. [x] 구체화할 때 본문 이름에 타입을 붙이는 방법을 정하고, 이 이름을 읽는 Cranelift, LLVM, WASM 코드를 확인한다.
2. [x] 수정하고 JIT, Debug, Release, WASM 회귀 테스트를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet test`의 동일 호출 단언, `avocet run`, `avocet build --release`, `wasmtime run`으로 WASM 컴포넌트 실행 | 네 경로에서 결과 `31` | Windows x86-64에서 JIT 단언 통과, Debug·LLVM Release·WASM 출력 `31` |
| LLVM 적용 | `--emit-llvm-ir`로 재현 사례 확인 | 두 메서드가 LLVM에 포함 | `llvm-fns=3/3`, `A<i64>.get__i64`와 `B<i64>.get__i64`의 별도 함수 정의 확인 |
| 관련 회귀 | `cargo test -p avocet-cli --test wasm_cross_module_e2e --test week85_check_build_parity_e2e generic -- --nocapture` | 제네릭 호출과 모듈·패키지 간 인스턴스 검증 통과 | 5개 통과, Wasmtime 실행 확인 |
| 문서 검사 | `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 완료 폴더로 이동한 뒤 문제 0건 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 제네릭 메서드 호출 해석과 증분 캐시의 심볼 이름.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

## 결과

메서드 인스턴스의 CFG 본문에 구체 수신 타입을 붙이고 시그니처 이름은 유지했다. [회귀 테스트](../../../crates/avocet-cli/tests/wasm_cross_module_e2e.rs)는 같은 모듈과 다른 모듈의 동일 이름 메서드, 일반 타입의 제네릭 메서드, 여러 타입 인자를 검증한다. 검증 범위는 Windows x86-64의 재현 사례와 관련 회귀 테스트다.

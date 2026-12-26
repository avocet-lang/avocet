# Hotfix: 직접 import하지 않은 모듈의 레코드 invariant 검사 누락

상태: `draft` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

함수 반환값처럼 간접적으로 얻은 다른 모듈의 레코드는, 그 레코드를 정의한 모듈을 직접 `use`하지 않은 모듈에서 필드를 바꾸면 `invariant`를 검사하지 않는다. `check`도 알리지 않는다.

### 기대 동작

레코드를 바꾸는 모듈이 정의 모듈을 `use`했는지와 관계없이 `E3014`로 중단한다.

### 재현

```avocet
// lib.avo
pub struct Acc {
    pub v: i64
    invariant v < 42
}

// mid.avo
use lib
pub fn make() -> lib.Acc { return lib.Acc { v: 1 } }

// main.avo
use mid
pub fn main() {
    let mut a = mid.make()
    a.v = 500
    println(a.v)
}
```

`avocet run`과 `avocet run --release`는 `500`을 출력하고, 같은 대입을 하는 `avocet test`도 통과한다. `main.avo`에 `use lib`가 있고 `lib.Acc`를 직접 만들면 `E3014`로 중단한다. (Windows x86-64)

## 영향과 원인

- 영향받는 타깃: JIT, Debug, LLVM Release에서 확인했다. WASM은 다른 모듈의 함수를 호출하지 못해 도달하지 않는다.
- 원인 판단: [`cfg_builder.rs`](../../crates/avocet-mir/src/cfg_builder.rs)의 `struct_for_ty`는 이 모듈의 구조체와 `imported_structs`에서만 정의를 찾고, `imported_structs`에는 직접 `use`한 모듈의 타입만 들어간다. 정의를 찾지 못하면 검사를 만들지 않는다.
- 구현 결함이다.

## 범위

### 포함

- 간접적으로 도달한 레코드의 `invariant`(필드 대입, `mut` 인자, 함수 진입·종료)와 같은 원인으로 정의를 찾지 못하는 다른 하강.

### 제외

- `invariant`의 의미 변경.

## 관련 계약과 설계

- 명세: [영문](../spec/avocet-spec.md)·[한국어](../spec/avocet-spec.ko.md)의 계약 절
- 관련 완료 작업: [가져온 구조체의 `invariant` 검사 누락](completed/2026-12-25-imported-struct-invariant.md)

## 수정 계획

1. [ ] `imported_structs`에 전이 의존 타입이 필요한 다른 하강도 조사한다.
2. [ ] 정의 전달을 고치고 두 단계 이상 떨어진 모듈의 회귀 테스트를 추가한다.
3. [ ] MCP 증분 경로에서도 같은 결과인지 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 JIT, Debug, LLVM Release로 실행 | 모두 `E3014` | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 위 범위의 하강 경로와 이를 공유하는 백엔드.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

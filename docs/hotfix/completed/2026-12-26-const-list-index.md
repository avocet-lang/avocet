# Hotfix: 네이티브가 상수를 리스트 인덱스로 쓰는 코드를 거부함

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

`xs[IDX]`처럼 `const` 이름을 그대로 인덱스로 쓰면 네이티브 빌드가 `E4017`로 실패한다. 읽기와 쓰기 모두 같다. `let i = IDX`로 옮기거나 `xs[IDX + 0]`처럼 식으로 쓰면 동작한다.

### 기대 동작

정수 리터럴 인덱스와 같이 동작한다.

### 재현

```avocet
const IDX: i64 = 1

pub fn main() {
    let mut xs = [1, 2, 3]
    xs[IDX] = 7
    println(xs[IDX])
}
```

`avocet run`은 `xs[IDX]` 위치에 `E4017`을 낸다. (Windows x86-64)

## 영향과 원인

- 영향받는 타깃: 네이티브. WASM은 `println(xs[IDX])`를 올바르게 실행한다.
- 원인 판단: 네이티브 준비 단계는 CFG 피연산자의 상수를 리터럴로 바꾸지만, [`for_each_operand_mut`](../../../crates/avocet-mir/src/cfg.rs)는 `MirPlace::Index` 안의 인덱스 피연산자를 방문하지 않는다. 남은 `ConstRef` 인덱스를 네이티브 선택이 거부했다. 인덱스도 방문하게 바꾸자 해결됐다.
- 구현 결함이다.

## 범위

### 포함

- 같은 모듈·다른 모듈·지역 `const`를 인덱스로 쓴 읽기, 쓰기, 복합 대입과 중첩 place.

### 제외

- 경계 검사 의미의 변경.

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 상수와 리스트 인덱스
- 설계: [백엔드 일치 기준](../../quality/backend-parity.md)

## 수정 계획

1. [x] place 안의 인덱스 피연산자까지 치환한다. 상수를 치환하는 기존 지점 하나로 모든 백엔드에 적용되므로 MIR 생성은 바꾸지 않았다.
2. [x] 수정하고 JIT, Debug, Release, WASM 회귀 테스트를 추가했다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례와 범위 | `imported_const_e2e`의 `a_constant_indexes_a_list_on_every_backend` | 네 백엔드 일치 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 문제 0건 |

전체 회귀는 `tools/run-local-tests.py`로 따로 실행한다. 이 문서를 쓸 때는 실행 전이다. Linux와 macOS도 실행하지 않았다.

## 위험과 복구

- 회귀 가능성이 있는 영역: 위 범위의 하강 경로와 이를 공유하는 백엔드.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

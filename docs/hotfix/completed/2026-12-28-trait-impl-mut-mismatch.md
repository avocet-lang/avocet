# Hotfix: 트레이트 구현이 매개변수에 `mut`를 붙여도 통과하고 접근 위반이 발생함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S1` | 진단 항목: `IMP-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

트레이트가 `score(self)`로 선언한 메서드를 `score(mut self)`로 구현해도 `check`가 통과한다. 제네릭 제한을 거쳐 호출하면 프로세스가 접근 위반(`0xC0000005`)으로 끝난다. 일반 매개변수의 `mut`도 검사하지 않아, 값으로 넘긴 인자가 호출한 쪽에서 바뀐다.

### 기대 동작

선언과 구현의 `mut`가 다르면 `E4001`로 거부한다.

### 재현

케이스: [`testset/defects/trait_impl_mut_mismatch.avo`](../../../testset/defects/trait_impl_mut_mismatch.avo)

```avocet
trait Score {
    fn score(self) -> i64
}

struct Player {
    points: i64
}

impl Score for Player {
    fn score(mut self) -> i64 {
        self.points += 1
        return self.points
    }
}

fn read_score<T: Score>(item: T) -> i64 {
    return item.score()
}

test "an implementation cannot make a receiver mutable" {
    let player = Player { points: 1 }
    assert read_score(player) == 2
}
```

```text
avocet test --offline testset/defects/trait_impl_mut_mismatch.avo
```

```text
종료 코드 0xC0000005
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet test` (JIT) | 접근 위반(`0xC0000005`) |
| `avocet run` (Debug) | 접근 위반(`0xC0000005`) |
| `avocet run --release` | LLVM이 함수를 낮추지 못해 빌드 실패 |
| `avocet test`, 소스 `569390a` 빌드 | 접근 위반(`0xC0000005`) |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
trait Score {
    fn score(self) -> i64
}

struct Player {
    points: i64
}

impl Score for Player {
    fn score(self) -> i64 {
        return self.points + 1
    }
}

fn read_score<T: Score>(item: T) -> i64 {
    return item.score()
}

test "workaround" {
    assert read_score(Player { points: 1 }) == 2
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 트레이트 구현 검사가 매개변수의 개수와 타입만 비교하고 `is_mut`를 비교하지 않는다. 제한을 통한 호출은 트레이트 선언을 따라 값을 넘기지만, 구현은 변수의 주소를 받는다고 가정한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §3 규칙 2: “Default params are passed as zero-copy read-only borrows”. 규칙 3은 `mut` 인자에 가변 변수를 요구한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/trait_impl_mut_mismatch.avo`](../../../testset/defects/trait_impl_mut_mismatch.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 구현 검사에서 수신자와 매개변수의 `mut`를 선언과 비교한다. `mut self` 선언을 `self`로 구현하는 경우의 허용 여부도 함께 정한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `trait_impl_mut_mismatch` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests` | 모두 통과 | 통과 |

## 결과

구현 검사가 매개변수의 개수와 타입만 비교했다. 이제 수신자와 매개변수의 `mut`도 비교한다. 호출 규약이 달라지므로 `mut self` 선언을 `self`로 구현하는 반대 방향도 거부한다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 두 방향을 수신자와 매개변수에서 확인한다.

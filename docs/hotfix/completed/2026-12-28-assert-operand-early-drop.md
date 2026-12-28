# Hotfix: `assert`가 조건으로 읽는 값을 먼저 해제함

상태: `completed` | 담당: `미정` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

## 문제

### 현재 동작

`assert`의 조건이 `v[0].g`나 `r.g`처럼 `bool` 필드를 바로 읽는 식이고 그 변수를 뒤에서 다시 쓰지 않으면, 컴파일러가 변수를 해제한 뒤에 조건을 읽는다. 올바른 프로그램이 해제된 메모리를 읽는다.

- 리스트 원소의 필드이면 길이가 0으로 읽혀 `E3023`(`index=0, len=0`)으로 실패한다.
- 레코드나 Map 값의 필드이면 진단이 없다. 해제된 자리에 남은 값을 읽으므로 확인한 사례는 통과했지만 결과를 보장할 수 없다.

### 기대 동작

조건을 평가할 때까지 조건이 읽는 값이 살아 있다. 모든 백엔드에서 참인 조건은 통과하고 거짓인 조건만 실패한다.

### 재현

아래를 `a.avo`로 저장하고 `avocet test a.avo`를 실행한다.

```avocet
struct N {
    key: str
    g: bool
}
fn mk() -> [N] {
    let mut v: [N] = []
    v.push(N { key: "a", g: true })
    return v
}
test "bound" {
    let v = mk()
    assert v[0].g
}
test "direct" {
    assert mk()[0].g
}
test "ok" {
    let n = mk()[0]
    assert n.g
}
```

`bound`와 `direct`가 실패하고 `ok`는 통과한다.

```text
error[E3023]: index_out_of_bounds (index=0, len=0)
  --> a.avo:12:13
   | assert v[0].g
```

`ok`도 해제 순서는 잘못되었다. 레코드에는 경계 검사가 없어 드러나지 않을 뿐이다.

같은 본문을 `main`에 넣어 빌드한 결과는 다음과 같다.

| 조건과 위치 | JIT 테스트 | Debug | LLVM Release | WASM |
| --- | --- | --- | --- | --- |
| `assert v[0].g`, 마지막 사용 | `E3023` | `E3023` | `E3023` | 통과(해제 뒤 읽음) |
| `assert mk()[0].g` | `E3023` | `E3023` | `E3023` | 통과(해제 뒤 읽음) |
| `async fn main` 안의 `assert v[0].g` | 미확인 | `E3023` | `E3023` | 통과 |
| `assert w.xs[0].g`, `assert v[0].g, "m"` | `E3023` | 미확인 | 미확인 | 미확인 |
| `assert o.q.n.g`, `assert m["a"].g` | 미확인 | 통과(해제 뒤 읽음) | 통과(해제 뒤 읽음) | 통과(해제 뒤 읽음) |

다음 형태는 통과한다.

- 비교나 논리 연산을 거친 조건: `v[0].k == 7`, `not (not v[0].g)`, `v[0].g and true`
- `[bool]`의 원소를 바로 읽는 조건: `v[0]`
- 같은 변수를 뒤에서 다시 쓰는 코드, 빌린 매개변수, 반복문 안의 `assert`
- `if v[0].g`

## 영향과 원인

- 영향받는 사용자·기능·타깃: `bool` 필드를 `assert`로 확인하는 모든 코드. `test` 블록에서 흔한 형태다. 모든 백엔드가 같은 MIR을 쓴다.
- 원인 판단: 확인됨. Perceus가 마지막 사용을 찾을 때 `assert` 검사의 피연산자를 세지 않는다.
- 근거:
  - [`perceus.rs`](../../../crates/avocet-mir/src/perceus.rs)의 `collect_inst_uses`는 `MirInst::ContractCheck` 가운데 불변식의 생성·필드 대입 검사만 피연산자를 사용으로 센다. `Assert`, `Requires`, `Ensures`와 나머지 불변식 검사는 무시한다.
  - 비교를 거친 조건은 결과가 임시 `bool`에 먼저 저장된다. 필드를 바로 읽는 조건은 피연산자가 `v[0].g`라는 자리 그대로 검사에 전달되어 문제가 드러난다.
  - `avocet emit-mlir` 출력에서 `avocet.drop(%0)`이 `v[0].g`의 `avocet.contract_cond`보다 앞에 온다. 레코드와 Map 사례도 같다.
  - 모든 `ContractCheck` 피연산자를 세도록 임시로 바꾸자 위 재현 사례와 변형 14개가 JIT에서, `v[0].g`·`mk()[0].g`·비동기 사례가 Debug와 Release에서 통과했다. 이 변경은 되돌렸다.
- 명세상 제한인지 구현 결함인지: 구현 결함이다.

해당 코드는 2026-12-10의 `55d8e70`부터 있었다. 배포된 버전에서 직접 재현하지는 않았다.

## 범위

### 포함

- `assert`의 피연산자를 마지막 사용 계산에 넣는다.
- `requires`, `ensures`와 나머지 불변식 검사에 같은 문제가 있는지 확인하고, 있으면 함께 고친다.

### 제외

- `requires v[0].g`처럼 색인이 있는 계약식을 빌드가 거부하는 문제. 이 계획의 조사 중 Debug에서 `unsupported expression in contract clause`를 확인했다. 계약식의 지원 범위는 [계약식 호출 계획](../2026-12-26-contract-clause-calls.md)과 함께 검토한다.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.ko.md)의 `assert`. 의미론은 바뀌지 않는다.
- 설계: [Perceus](../../design/memory/perceus.md). 검사 피연산자도 사용으로 센다는 규칙이 없으면 추가한다.
- 기존 회귀 테스트: `memory_*`, `language_*`, `cli_aot*`. `assert`가 `bool` 필드를 바로 읽으면서 마지막 사용인 사례는 없다.

## 수정 계획

1. [x] 원인과 재현 범위를 확인한다.
2. [x] `collect_inst_uses`가 피연산자가 있는 모든 `ContractCheck`를 사용으로 세게 한다. 불변식과 `ensures`에서 중복 해제나 누수가 생기지 않는지 확인한다.
3. [x] 리스트, 중첩 필드, Map, 임시값, 메시지, 비동기 사례의 회귀 테스트를 JIT, Debug, LLVM Release, WASM에 추가한다. 레코드와 Map은 실행 결과로 드러나지 않으므로 MIR에서 해제가 검사 뒤에 오는지도 검사한다.
4. [x] 설계 문서, CHANGELOG와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `memory_assert_operand_e2e` | JIT, Debug, Release, WASM에서 모두 통과 | 통과. 수정 전에는 네 테스트가 모두 실패 |
| 거짓 조건 | 같은 테스트의 `g: false` 입력 | 모든 백엔드에서 `assert` 위반으로 실패 | 통과. WASM 컴포넌트의 트랩에는 이름이 없어 실행 중단만 확인 |
| 해제 순서 | `perceus_liveness_tests` | 해제와 재사용이 검사 뒤에 옴 | 통과. 수정 전에는 실패 |
| 할당 감사 | `map-counters`를 켠 `avocet-rt`와 CLI의 메모리 테스트 | 누수와 중복 해제 없음 | 통과. 아래 회귀 검증 참조 |
| 관련 회귀 | `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`와 CLI의 `memory_*`, `language_*`, `cli_aot*`, `async_*`, `llvm_*`, `wasm_*` | 모두 통과 | 통과. 기존 간헐 실패 1건은 아래 회귀 검증 참조 |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 통과 | 통과. clippy 포함 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 값의 수명이 검사까지 늘어난다. 제자리 재사용과 소유권 이동의 판단이 달라질 수 있다.
- 실패 시 복구 또는 변경 되돌리기: `collect_inst_uses`의 변경을 되돌린다.
- 수정 전 우회 방법: 값을 먼저 변수에 담는다. 예: `let g = v[0].g` 다음 줄에 `assert g`.

## 결과

- [`perceus.rs`](../../../crates/avocet-mir/src/perceus.rs)의 `collect_inst_uses`가 피연산자가 있는 모든 `ContractCheck`를 사용으로 센다.
- [`fbip.rs`](../../../crates/avocet-mir/src/fbip.rs)의 `inst_reads_place`도 같은 피연산자를 읽기로 센다. 앞의 수정만 하면 재사용 단계가 검사 뒤의 해제를 검사 앞으로 당긴다. 그러면 `let next = R { ... }` 뒤의 `assert prev.g`가 새 레코드의 값을 읽어 네 백엔드에서 잘못 실패했다.
- `Requires`와 `Ensures`의 계약식, 함수 경계의 불변식 검사는 피연산자 없이 만들어지므로 이 결함과 무관하다. 피연산자가 있는 나머지는 `std.par.zip_map`의 길이 검사와 범위 간격 검사이며, 임시 `bool`을 읽는다.
- 스택 승격(`escape.rs`)은 이미 피연산자를 사용으로 센다. LLVM 하강의 슬롯 계산은 세지 않지만, 분기에서 다시 대입한 값과 다른 블록에서 읽는 값이 올바르게 동작해 고치지 않았다.

Linux와 macOS 실행은 미실행이다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)

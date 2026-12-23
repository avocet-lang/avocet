# Hotfix: `Pool<Id<T>>`가 코드 생성에서 실패하는 결함 수정

상태: `draft` | 담당: `미정` | 작성일: `2026-12-23`

## 문제

### 현재 동작

`Id<T>`를 담은 풀은 `check`를 통과하지만 네이티브 빌드가 내부 검증 오류로 끝난다. `hotfix` 브랜치 `91e8d8f`, x86_64 Linux에서 확인했다.

~~~avo
use std.arena

struct Node { v: i64 }

fn main() {
    let mut nodes: arena.Pool<Node> = arena.Pool.new<Node>()
    let mut ids: arena.Pool<arena.Id<Node> > = arena.Pool.new<arena.Id<Node> >()
    let a = nodes.insert(Node { v: 3 })
    let b = ids.insert(a)
    println(ids.contains(b))
}
~~~

~~~text
error: AOT build failed: failed to compile native CFG function 'main': Compilation(Verifier(... "arg 1 (v33) has type i128, expected i64" ...))
~~~

`> >`로 띄어 쓴 것은 [다른 결함](2026-12-23-nested-generic-closing.md) 때문이다. `Pool<i64>`와 `Pool<str>`은 정상이다.

### 기대 동작

지원하지 않는 동안에는 `check`, `run`, `build`가 모두 원본 위치와 함께 E4017을 보고한다.

### 재현

위 입력에 `avocet check`와 `avocet run`을 차례로 실행한다. 앞은 `ok: 0 errors`, 뒤는 위 오류다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 핸들을 풀에 저장하는 네이티브 프로그램. 잘못된 실행 파일이 만들어지지는 않는다.
- 원인 판단: 풀의 원소 슬롯은 한 워드(8바이트)인데 `Id<T>`는 두 워드(128비트)다. [`jit.rs`](../../crates/avocet-codegen-cranelift/src/jit.rs)의 `pool_layouts`에 `Id<T>`가 따로 없어 한 워드 스칼라와 같은 `(0, 0, None)`으로 분류된다. 지원 판정도 이 타입을 거르지 않는다.
- 근거: 검증 오류가 `i128` 인자와 `i64` 매개변수의 불일치를 보고한다.
- 명세상 제한인지 구현 결함인지: 지원하지 않는 것은 현재 구현의 한계이고, `check`가 받아들이는 것은 결함이다.

## 범위

### 포함

- `Pool<Id<T>>`와 `Pool<Id<T>?>`를 E4017로 진단한다. `Pool<Id<T>?>`는 아직 실행하지 않았으므로 먼저 확인한다.

### 제외

- `Id<T>`를 풀에 저장하는 기능. 값 저장 배치를 바꾸므로 [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)의 승인 뒤에 구현한다.

## 관련 계약과 설계

- 명세: [영문 명세](../spec/avocet-spec.md)의 `Pool<T>`와 `Id<T>`.
- 설계 또는 ADR: [Pool과 핸들](../design/memory/pool-and-handle.md), [값 레이아웃](../design/memory/value-layout.md), [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md).
- 기존 회귀 테스트·사례: 이 조합의 테스트가 없다.

## 수정 계획

1. [ ] `Pool<Id<T>>`와 `Pool<Id<T>?>`를 지역 변수, 필드, 매개변수, 반환값에서 실행해 현재 결과를 기록한다.
2. [ ] 네이티브 지원 판정에서 두 워드 원소를 거부한다. LLVM Release가 같은 판정을 쓰는지 확인한다.
3. [ ] `check`, `run`, `build`, `build --release`가 같은 E4017을 내는 회귀를 추가한다.
4. [ ] [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)를 구현할 때 이 진단을 없애는 작업을 연결한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet check`, `run`, `build --release` | 모두 같은 위치의 E4017 | 미실행 |
| 기존 풀 | 풀 관련 UI·LLVM fixture | 결과 변화 없음 | 미실행 |
| 관련 회귀 | `cargo nextest run --workspace` | 새 실패 없음 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 지원 판정이 넓으면 동작하던 풀까지 거부할 수 있다.
- 실패 시 복구 또는 변경 되돌리기: 진단 추가만 되돌리면 이전 상태가 된다.

## 결과

아직 구현하지 않았다.

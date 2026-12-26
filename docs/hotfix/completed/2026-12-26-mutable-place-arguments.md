# Hotfix: 필드와 원소를 가변 인자로 전달

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

필드나 원소를 일반 함수의 `mut` 인자로 넘기면 네이티브 `check`가 `E4017`로 거부했다. 필드·원소를 수신자로 하는 사용자 `mut self` 메서드(`h.c.inc()`)도 네이티브에서만 거부했다.

검증하다가 한 가지를 더 찾았다. 같은 변수를 `mut` 인자와 일반 인자로 함께 넘기면(`g(xs, xs)`) 일반 인자가 호출 중의 갱신을 관찰했고, 네이티브에서는 이미 해제된 값을 읽었다.

### 기대 동작

호출은 넘긴 자리만 갱신하고, 네 백엔드의 결과가 같다. 겹치는 자리는 `E2041`로 거부한다. 일반 인자는 평가한 시점의 값을 유지한다.

### 재현

```sh
avocet check examples/hotfix/problem/mutable_index_arguments.avo
```

수정 전에는 `swap(points[left].x, points[right].y)`의 두 인자를 `E4017`로 보고했다. 이 예제는 [`solved/`](../../../examples/hotfix/solved/mutable_index_arguments.avo)로 옮겼다.

```avocet
fn g(a: mut [str], b: [str]) {
    a = ["k" + "k"]
    println("{a[0]} {b[0]}")
}

pub fn main() {
    let mut xs = ["p" + "q"]
    g(xs, xs)
}
```

수정 전 JIT·LLVM Release는 `E3023`(`len=0`), WASM은 `kk kk`였다. 기대값은 `kk pq`다.

## 영향과 원인

- 영향: 필드·원소·맵 항목을 `mut` 인자로 넘기는 네이티브 코드와, 같은 변수를 두 방식으로 넘기는 모든 백엔드의 코드. 뒤의 결함은 안전한 코드에서 해제된 메모리를 읽는다.
- 원인: 네이티브 백엔드는 지역 변수의 주소만 넘길 수 있었고 [지원 검사](../../../crates/avocet-mir/src/codegen_support.rs)가 나머지를 막았다. 일반 인자는 참조를 늘리지 않고 빌리므로, 피호출 함수가 `mut` 인자에 대입하면 빌린 값이 해제됐다.
- 계약: 새로 결정한 의미론은 없다. [별칭 분석](../../../crates/avocet-mir/src/aliasing.rs)과 [기존 허용 사례](../../../tests/ui/pass/mvs_disjoint_field_and_index.avo)가 허용 범위를, 명세의 평가 순서가 위치 고정과 값 유지를 이미 정했다. 명세에 빠져 있던 세부 규칙을 적었다.

## 범위

### 포함

- 필드, 튜플·리스트 원소, 맵 항목, 이들의 중첩을 일반·제네릭 함수와 메서드의 `mut` 인자로 전달.
- 필드·원소를 수신자로 하는 사용자 `mut self` 메서드의 네이티브 지원.
- 같은 변수를 읽는 일반 인자의 값 유지.

### 제외

- C·Python 함수와 `ffi.addr_of`에 넘기는 비지역 자리. 계속 `E4017`이다.
- [맵 원소의 부분 대입이 우변의 변경을 덮어쓰는 결함](../2026-12-26-map-entry-writeback.md).

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md) 3장의 규칙 2와 3, `invariant` 규칙.
- 설계: [ABI 하강](../../design/codegen/abi-lowering.md), [피연산자의 값](../../design/mir/optimization-pipeline.md#피연산자의-값).

## 수정 계획

1. [x] 원본과 분리 사례를 재현하고 백엔드별 전달 방식을 조사한다.
2. [x] 기존 계약을 확인하고 명세에 빠진 세부 규칙을 적는다.
3. [x] [공통 하강](../../../crates/avocet-mir/src/cfg_builder.rs)에서 전달 방식을 정하고 Cranelift, LLVM Release, WASM을 맞춘다.
4. [x] 회귀 테스트를 추가하고 예제와 문서를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본 사례 | `avocet test examples/hotfix/solved/mutable_index_arguments.avo` | 두 필드의 교환 확인 | 1개 통과 |
| 값·겹침·평가·소유권 | `cargo nextest run -p avocet-cli --test mutable_place_arguments_e2e` | JIT·Debug·Release·WASM 출력 일치, 겹침 `E2041`, 범위 오류 `E3023`, 엄격 할당 감사 통과 | 9개 통과 |
| 관련 크레이트 | `cargo nextest run -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir` | 새 실패 0건 | 183개 통과, 2개 건너뜀 |
| 관련 CLI 회귀 | 가변 접근·맵·FFI·LLVM·WASM 바이너리 26개 | 새 실패 0건 | 375개 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 같은 변수를 읽는 힙 인자에는 참조가 하나 늘어, 피호출 함수의 첫 갱신이 값을 복사한다. 두 인자가 같은 변수를 읽는 호출에만 해당한다.
- 문제가 있으면 구현을 되돌리고 `E4017` 거부로 돌아간다. 값 유지 수정은 메모리 안전성 문제이므로 남겨야 한다.

## 결과

필드·원소·맵 항목을 네 백엔드에서 `mut` 인자로 넘길 수 있다. 네이티브는 갱신된 필드의 `invariant`를 호출 뒤에 검사하며, WASM은 명세대로 검사하지 않는다. Windows x86-64에서만 실행했으며 Linux·macOS는 검증하지 않았다. 전체 워크스페이스 회귀는 모든 hotfix를 마친 뒤 한 번 실행한다.

검증 중에 [비동기 함수의 스택 값 결함](2026-12-26-async-stack-values.md)을 찾아 별도 hotfix로 고쳤고, 공개 함수가 쓰는 비공개 타입의 WASM 처리는 [백로그](../../roadmap/backlog.md)에 결정 사항으로 기록했다.

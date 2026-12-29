# Hotfix: LLVM Release가 고정된 리스트의 버퍼를 덮어씀

상태: `completed` | 담당: `미정` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

`ffi.pin`으로 고정한 리스트의 원소를 Avocet에서 바꾸면, LLVM Release 빌드는 C가 보관한 버퍼를 그 자리에서 덮어쓴다. C는 고정할 때와 다른 값을 읽는다. 진단이나 트랩은 없다. JIT와 Debug는 올바르게 동작한다.

### 기대 동작

[명세](../../spec/avocet-spec.ko.md)의 FFI 리스트 규칙대로, 고정된 리스트를 바꾸면 새 버퍼에 쓰고 C는 고정한 버퍼의 원래 값을 계속 읽는다. 모든 네이티브 백엔드의 결과가 같다.

### 재현

[`lists.avo`](../../../tests/ffi_data/lists.avo)의 `pinned_update_copies`다. `fd_keep`은 받은 포인터를 보관하고 `fd_kept_sum`은 그 버퍼의 합을 돌려준다.

```avocet
use c "ffi_data.h" as fd

fn pinned_update_copies() -> i64 {
    let mut xs: [i32] = [1, 2, 3]
    let guard = ffi.pin(xs)
    defer guard.release()
    ffi { fd.fd_keep(xs, u64(xs.len)) }
    xs[0] = 100
    return ffi { fd.fd_kept_sum() } * 1000 + i64(xs[0])
}
```

기대값은 `6100`이고 LLVM Release는 `105100`을 출력한다. 전체 회귀에서 `ffi_lists_and_structs_e2e`의 `lists_and_structs_agree_on_every_path`가 이 차이로 실패했다([보고서](../../reports/local-tests/latest.md)). 2026-12-27에 Windows x86-64에서 별도로 확인한 결과는 다음과 같다.

| 고정 중의 변경 | Debug | LLVM Release |
| --- | --- | --- |
| `xs[0] = 100`, `xs[0] += 99` | 정상 | 덮어씀 |
| 반복문의 `xs[i] = 100` | 정상 | 덮어씀 |
| `mut` 인자로 받은 함수의 `xs[0] = 100` | 정상 | 덮어씀 |
| `xs.push(9)`, `xs.pop()` | 정상 | 정상 |
| `let mut ys = xs` 뒤의 `ys[0] = 100` | 정상 | 정상 |

| 원소 타입 | `4ebbf74`의 Release | `0742df1`의 Release |
| --- | --- | --- |
| `i64` | 덮어씀 | 덮어씀 |
| `i32`, `f64`, `f32`, `u8` | 정상 | 덮어씀 |

## 영향과 원인

- 영향받는 사용자·기능·타깃: 네이티브 LLVM Release에서 `ffi.pin`으로 스칼라 리스트를 C에 맡기고, 고정을 풀기 전에 원소를 바꾸는 프로그램. C가 다른 스레드에서 버퍼를 읽으면 데이터 경합도 된다. WASM은 C FFI를 지원하지 않는다.
- 원인 판단: [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)의 `MemRefStore` 하강이 원소를 버퍼에 직접 쓴다. 고정을 검사해 버퍼를 분리하는 코드는 런타임의 [`avocet_list_set`과 `avocet_list_set_bytes`](../../../runtime/avocet-rt/src/collections.rs)에 있으므로 거치지 않는다. 쓰기 전에 부르는 `avocet_cow_list`는 참조가 하나인지만 보고 고정은 보지 않는다.
- 도입 시점:
  - `i64`의 직접 쓰기 조건은 `11823d6`에서 들어왔다. 기존 테스트는 `i32`만 검사해 드러나지 않았다.
  - `d400a9e`([LLVM의 std.par 하강](2026-12-26-llvm-std-par.md))가 실행 모듈의 모든 스칼라 원소로 직접 쓰기를 넓혔다. 이분 탐색에서 `4ebbf74`는 `i32`가 정상이고 `d400a9e`부터 실패한다.
- 근거: 위 표, 이분 탐색, 생성된 LLVM IR(`avocet_cow_list` 호출 뒤 버퍼에 바로 `store`), 소스.
- 명세상 제한인지 구현 결함인지: 구현 결함.

## 범위

### 포함

- LLVM Release에서 고정된 리스트의 스칼라 원소를 바꾸는 모든 경로. 대입, 복합 대입, `mut` 인자, 반복문, `std.par` 하강이 만드는 쓰기를 포함한다.
- 모든 스칼라 원소 타입의 회귀 테스트. `i64`를 반드시 포함한다.

### 제외

- 맵과 풀. 고정 중에 제자리에서 고치는 것이 [현재 설계](../../design/runtime/ffi.md#고정pin)다.
- 깊은 고정 지원.

## 관련 계약과 설계

- 명세: [한국어](../../spec/avocet-spec.ko.md), [영문](../../spec/avocet-spec.md)의 7절
- 설계: [FFI의 고정](../../design/runtime/ffi.md#고정pin), [Copy-on-Write](../../design/memory/copy-on-write.md), [LLVM](../../design/codegen/llvm.md)
- 기존 회귀 테스트·사례: [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs), [`memory_pinned_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_pinned_release_e2e.rs)

## 수정 계획

1. [x] LLVM이 리스트 버퍼에 직접 쓰는 곳을 모두 찾고, 각 쓰기 앞에서 `make_unique`가 항상 실행되는지, 고정과 쓰기 사이에서 생략될 수 있는지 확인한다.
2. [x] 고정을 검사할 위치를 정해 설계에 먼저 적는다. 후보는 `avocet_cow_list`가 고정된 리스트의 버퍼도 분리하는 방법과, 직접 쓰기 앞에서 고정 비트를 검사하는 방법이다. 앞의 방법은 1단계에서 모든 쓰기가 `make_unique`를 거친다고 확인될 때만 쓸 수 있다.
3. [x] 수정하고 원소 타입과 변경 형태별 회귀 테스트를 추가한다.
4. [x] 고정하지 않은 리스트의 쓰기와 `std.par` 커널의 성능을 수정 전후로 비교한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `cargo nextest run -p avocet-cli --test ffi_lists_and_structs_e2e` | 통과 | 통과 |
| 형태와 타입 | 위 두 표의 조합을 JIT·Debug·엄격 Release에서 비교 | C가 읽는 값이 고정 시점과 같음 | 통과. 스칼라 타입 11종과 변경 형태 10종 |
| 소유권 | 고정 해제 뒤 할당·해제 수 비교 | 누수와 이중 해제 없음 | 통과. 런타임 할당 감사 3건, JIT 엄격 감사, LLVM에서 고정·변경 500만 회의 최대 메모리 5 MiB |
| 성능 | CPU·SIMD 벤치마크와 원소 쓰기 반복문의 전후 비교 | 의미 있는 저하 없음 | 통과. 아래 표 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 원소 쓰기가 많은 반복문의 벡터화와 성능, `mut` 인자로 넘긴 리스트의 버퍼 주소.
- 실패 시 복구: 직접 쓰기를 `d400a9e` 이전 조건으로 되돌리면 `i64` 밖의 타입은 올바르지만, `i64`의 결함은 남는다. `std.par` 하강이 이 조건에 의존하는지 먼저 확인해야 한다.

## 결과

`avocet_cow_list`가 고정된 리스트의 유일한 소유자에게 새 리스트를 돌려주도록 고쳤다. 원소는 새 리스트로 옮기고, 원래 리스트는 버퍼와 함께 고정 해제까지 표에 맡긴다. 레코드의 `avocet_cow_record`와 같은 규칙이다. 생성 코드와 직접 쓰기 조건은 바꾸지 않았다.

이 방법을 쓸 수 있는 근거는 다음과 같다.

- 기존 리스트에 원소를 쓰는 명령은 [`uniqueness.rs`](../../../crates/avocet-mir/src/uniqueness.rs)가 그 앞에 `make_unique`를 넣는다. LLVM의 `push`, `pop`, `insert`, `remove`, `clear` 하강도 자기 앞에 넣는다.
- 중복 검사를 없애는 분석은 고정, 고정 해제, 리스트를 받는 알 수 없는 호출 뒤에 증명을 버린다. 그래서 고정과 쓰기 사이의 검사는 생략되지 않는다.
- `std.par` 하강의 쓰기는 새로 할당한 결과 리스트에만 한다.
- 스택에 둔 리스트에는 검사가 없지만, 고정하는 값은 탈출 분석이 힙에 둔다.

버퍼만 새로 만드는 방법은 고정이 유지되는 동안 쓰기마다 다시 복사하고 이전 버퍼를 쌓으므로 쓰지 않았다. 새 리스트는 고정되지 않아 한 번만 복사한다.

벤치마크는 수정 전후 실행 파일을 교대로 12회 실행했다(Windows x86-64, 최솟값, ms).

| 벤치마크 | 수정 전 | 수정 후 |
| --- | ---: | ---: |
| 검사를 없앨 수 없는 원소 쓰기 1억 회와 `[i32]` 반복문 | 629.6 | 588.8 |
| `sort_bench` | 49.1 | 49.6 |
| `cow_loop` | 10.6 | 10.7 |
| `scale_add` | 100.8 | 103.2 |
| `dot_reduce` | 285.7 | 290.1 |

첫 행이 빨라진 것은 흔한 경우를 헤더가 0인지 한 번 비교해 끝내도록 했기 때문이다. `scale_add`와 `dot_reduce`는 이 비교를 넣기 전에 쟀다. 나머지 CPU 벤치마크 7종도 같은 시점에 재서 −0.5%~+2.1%였다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md)

# RFC-0034: 리스트(`[T]`) 용량 사전 예약 API (`List.with_capacity`, `reserve`, `capacity`)

- **상태:** Draft
- **작성일:** 2027-01-02
- **이슈:** [#472](https://github.com/avocet-lang/avocet/issues/472)
- **관련 구성 요소:** `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`, `avocet-rt`, `stdlib/std`, `docs/spec`
- **관련 RFC·ADR:** [RFC-0001](0001-memory-mvs-perceus.md), [RFC-0004](0004-zero-cost-ffi.md), [RFC-0007](0007-checked-integer-arithmetic.md), [RFC-0009](0009-list-index-out-of-bounds.md), [RFC-0012](0012-llvm-list-alias-metadata.md), [RFC-0014](0014-list-index-write-bounds.md), [RFC-0019](0019-structural-value-comparison.md), [RFC-0021](0021-memory-exhaustion-optimization-policy.md), [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md), [RFC-0023](0023-pool-id-identity-stability-and-generation-exhaustion.md), [RFC-0025](0025-unified-value-storage-and-release.md)

## Summary

새로운 문법이나 컬렉션 타입을 추가하지 않고 기존 리스트 타입 `[T]`에 용량(capacity) 사전 예약 및 조회를 위한 세 가지 내장 API를 도입한다.

- `List.with_capacity<T>(n: i64) -> [T]`: 최소 `n`개의 원소를 재할당 없이 저장할 용량을 확보한 빈 리스트 생성(명시적 타입 인수 및 기대 타입 기반 추론 지원)
- `xs.reserve(additional: i64)`: 현재 길이 `xs.len`을 기준으로 최소 `additional`개의 추가 원소를 저장할 용량 확보
- `xs.capacity`: 현재 확보된 원소 용량을 `i64`로 반환하는 읽기 전용 속성

이 API는 길이(`len`)와 용량(`capacity`)을 엄격히 분리하고 초기화되지 않은 예약 영역에 대한 직접 접근을 금지하며, MVS·Perceus·COW·FBIP·FFI Pinning 규칙과 모든 백엔드(Cranelift JIT, Cranelift Debug/AOT, LLVM Release, WASM) 간의 의미론적 일관성을 유지한다.

## Motivation

현재 Avocet의 네이티브 런타임([`AvocetList`](../../runtime/avocet-rt/src/collections.rs))과 WASM 런타임([`wasm_runtime.wat`](../../crates/avocet-codegen-mlir/src/wasm_runtime.wat))은 모두 리스트 헤더에 `len`과 별도의 `cap` 필드를 보유하고 있으며, `avocet_list_new(cap)`·`avocet_list_new_layout(cap, stride)`로 임의의 초기 용량을 할당하는 런타임 경로도 이미 존재한다. 그러나 언어 수준에서 사용자가 리스트의 용량을 미리 확보할 수단이 없어 다음과 같은 구조적 공백이 발생한다.

1. **동적 크기 컬렉션 구축 시 반복 재할당과 과할당:** `let mut xs: [i64] = []`로 시작해 `n`번 `push`하면 기하급수적 확장(`0 -> 4 -> 8 -> ...` 또는 WASM `0 -> 1 -> 3 -> 7 -> ...`) 과정에서 $\lceil \log_2 n \rceil$회의 버퍼 재할당·복사가 발생하고, 최악의 경우 최종 길이의 거의 2배에 달하는 메모리를 점유한다.
2. **컴파일러 자동 사전 할당의 적용 한계:** `bounds_flow.rs`의 자동 사전 할당(`initial_capacity`)은 빈 리스트 생성 직후 상수 상한의 단일 블록 `while i < n` 루프에만 적용된다. 런타임에 정해지는 크기 `n: i64`, 조건부 `push`가 섞인 필터·파서 루프, 다단계 누적 버퍼, `clear()` 후 재사용하는 작업 버퍼에서는 컴파일러가 정확한 용량을 정적으로 알 수 없다.
3. **`Pool<T>`와의 API 비대칭:** `std.arena.Pool<T>`는 이미 `Pool.with_capacity<T>(n)`을 제공하지만 가장 빈번하게 쓰이는 기본 컬렉션 `[T]`에는 대응 API가 없다.
4. **버퍼 재사용 및 회귀 검증 수단 부재:** 단독 소유·비고정 상태에서 `xs.clear()`는 현재도 네이티브·WASM 모두 버퍼를 해제하지 않고 용량을 유지하지만, 이를 관찰·검증할 읽기 전용 `xs.capacity` 속성이 없어 성능 계약이나 단위 테스트에서 용량 보존을 확인할 수 없다.

### 목표 (Goals)

- 새 문법·새 타입 없이 `[T]`와 `Pool.with_capacity<T>(n)`에 일관된 사전 예약 API를 제공한다.
- **단독 소유·비고정 상태가 유지되는 리스트**에서 `List.with_capacity<T>(n)` 또는 `xs.reserve(additional)` 뒤 해당 개수만큼 `push`/`insert`할 때 버퍼 재할당이 0회가 되도록 보장하고, 같은 상태의 `pop`·`remove`·`clear`에서 기존 용량을 보존한다.
- 용량이 이미 충분한 경우(단독 소유·공유·pinned 상태 및 중첩 수신자의 상위 컨테이너 포함) 할당이나 COW 복사를 일으키지 않는다.
- 기존 [Value Layout](../design/memory/value-layout.md)과 [ReleasePlan](../design/memory/release-plan.md)이 지원하는 모든 리스트 원소 타입(크기 0 타입 포함)에 일관되게 적용하며, 4개 백엔드(Cranelift JIT, Cranelift Debug/AOT, LLVM Release, WASM)에서 의미론적 계약을 일치시킨다.
- 기존 리스트 연산(`push`, `get`, `set`, COW, 순회)에 성능·메모리 회귀를 유발하지 않는다.

### 비목표 (Non-Goals)

다음 기능은 이번 RFC 범위에서 명시적으로 제외한다.

- `reserve_exact`: 정확한 용량 지정(성장 전략과의 충돌 및 남용 방지).
- `shrink_to_fit` / `shrink_to`: 용량 축소 API.
- `resize` / `resize_with`: 기본값/클로저로 길이를 늘리거나 줄이는 API.
- 초기화되지 않은 예약 메모리(`[len, capacity)`)에 대한 직접 읽기·쓰기, 슬라이스 뷰, `set_len` 같은 안전하지 않은(unsafe) API.
- 복구 가능한 할당 실패를 `Result`로 돌려주는 `try_with_capacity` / `try_reserve` (향후 별도 RFC에서 검토).

## Proposed Design

### 1. API 시그니처와 타입 규칙

내장 API이므로 `use` 없이 사용한다(기존 `[T]` 메서드와 동일).

| 형태 | 시그니처 | 설명 |
| --- | --- | --- |
| 정적 생성자 | `List.with_capacity<T>(n: i64) -> [T]` | `len == 0`, `capacity >= n`인 빈 리스트 생성 |
| 가변 메서드 | `xs.reserve(additional: i64) -> ()` | `xs.capacity >= xs.len + additional`이 되도록 용량 확보 |
| 읽기 전용 속성 | `xs.capacity -> i64` | 현재 확보된 원소 용량 반환 (`xs.capacity >= xs.len`) |

#### 1.1 `List` 이름 해석과 가리기(Shadowing) 규칙

현재 Avocet에서 리스트 타입 문법은 `[T]`이며 `List`는 예약어가 아니다. 기존 코드가 `struct List`, `enum List`, 또는 지역 변수 `let List = ...`을 선언한 경우 호환성이 깨지지 않도록, 기존 내장 네임스페이스 `task`([`crates/avocet-hir/src/lower.rs`](../../crates/avocet-hir/src/lower.rs))와 동일한 우선순위를 적용한다.

- 현재 스코프에 지역 변수, 매개변수, 모듈 내 사용자 정의 타입(`struct`/`enum`/`trait`), 또는 `use` 별칭으로 `List`가 바인딩되어 있지 않을 때만 `List.with_capacity`를 내장 리스트 생성자로 해석한다.
- 사용자가 `List`를 가린 경우 기존 사용자 심볼이 우선한다. 이번 RFC(1단계)에서는 별도 정규 경로(`std.collections.List` 등)를 추가하지 않으며, [RFC-0026](0026-avocet-stdlib-and-builtin-bindings.md)의 표준 컬렉션 모듈 정리 시 추후 검토한다(결정 Q7).
- `List` 단독을 타입 표기(`x: List<i64>`)나 값 표현식(`let f = List`)으로 사용하는 것은 허용하지 않는다. 타입 표기는 기존 `[T]`만 사용한다.

#### 1.2 제네릭 타입 인수 및 추론

기존 `Pool.with_capacity<T>(n)`([`crates/avocet-hir/src/lower.rs`](../../crates/avocet-hir/src/lower.rs)) 및 명세의 기대 타입 추론 규칙과 일치한다.

```avocet
// 1. 명시적 타입 인수
let mut a = List.with_capacity<i64>(1024)

// 2. 기대 타입 기반 추론 (let 주석, return, 함수 인자, 구조체 필드)
let mut b: [str] = List.with_capacity(64)
fn make_buf(n: i64) -> [f64] {
    return List.with_capacity(n)
}
```

- 명시적 타입 인수가 있으면 1개여야 하며(0개 초과 2개 이상은 `E4003` 계열 타입 인수 개수 오류), 없으면 기대 타입 `[T]`에서 `T`를 추론한다.
- 명시적 타입 인수와 기대 타입이 모두 없어 `T`를 확정할 수 없으면 컴파일 오류를 보고한다(빈 리스트 리터럴 `[]`의 미결정 타입 오류 규칙과 동일).
- `T`가 스코프 한정 값(`TaskHandle<T>`, `ffi.View<T>`, `ffi.PinGuard<T>`, `TaskScope`)이거나 `ReleasePlan`이 지원하지 않는 타입이면 기존 `[T]`와 동일하게 `check` 단계에서 `E2044`·`E6010`·`E4017`로 거부한다.
- `n`과 `additional`은 `i64` 타입을 기대한다(정수 리터럴은 기대 타입 `i64`로 추론).

#### 1.3 수신자 가변성과 읽기 전용 속성

- `xs.reserve(additional)`은 `push`, `insert`, `pop`, `remove`, `clear`와 동일한 가변 리스트 수신자 규칙을 따른다.
  - 가변 변수(`let mut xs`) 또는 그 안의 필드·튜플·리스트·맵 경로(`state.buf.reserve(n)`)에서만 호출할 수 있다.
  - 불변 바인딩이나 임시 값에서 호출하면 `E2042`로 거부한다.
  - 배타적 가변 접근 규칙(`E2041`)이 적용된다.
- `xs.capacity`는 읽기 전용 속성(`i64`)만 허용한다(`xs.capacity()` 메서드 형식은 제공하지 않음; `Id.index`·`Id.generation` 및 명세의 속성 표기와 일관, 결정 Q4). `xs.capacity = 10` 같은 대입은 컴파일 오류로 거부한다.

### 2. 길이와 용량의 의미론 및 원소 타입 일관성

#### 2.1 기본 불변식

- 모든 리스트 `xs`에 대해 항상 `0 <= xs.len <= xs.capacity`가 성립한다.
- `List.with_capacity<T>(n)` 반환 직후 `xs.len == 0`이며 `xs.capacity >= n`이다.
- `xs.reserve(additional)` 정상 반환 직후 `xs.len`과 `0..xs.len`의 모든 원소는 변하지 않으며 `xs.capacity >= max(old_capacity, xs.len + additional)`이 성립한다(**용량 단조성 보장**: `reserve`는 기존 용량을 절대 줄이지 않는다).
- 일반 원소 접근·수정·삭제(`xs[i]`, `xs.get(i)`, `xs[i] = v`, `remove`, `pop`, `slice`, `for`/`map`/`filter`/`fold` 등)의 유효 범위는 `0 <= i < xs.len`이며, `xs.insert(i, v)`의 삽입 위치 유효 범위는 별도로 `0 <= i <= xs.len`이다. `[xs.len, xs.capacity)`는 미초기화 예약 공간이며 언어 수준에서 직접 접근할 수 없다.

#### 2.2 용량 계약의 범위, 성장 계산 및 플랫폼 한도

- **하한 보장 원칙과 백엔드 간 차이:** API가 보장하는 계약은 **하한(`>=`)**과 단조성(`reserve` 정상 반환 시 `cap >= max(old_cap, len + additional)`)이다. 모든 백엔드에서 리스트 길이, 원소, 구조적 동등성 및 이 의미론적 계약은 일치해야 하지만, 성장 전략(예: 네이티브 2배 vs WASM `2*cap + 1`), 하한 이상의 정확한 `capacity` 값, 타깃별 플랫폼 용량 한도, OOM 처리 방식의 차이는 허용된다. 다만 **동일한 백엔드에서는 최적화 유무로 인해 관찰 가능한 `xs.capacity` 값이 달라지지 않아야 한다**(6절 참고).
- `List.with_capacity<T>(0)`은 원소 버퍼를 할당하지 않으며(`data == null`, `capacity == 0`) 빈 리스트 `[]`와 동등한 비용을 가진다.
- **플랫폼 용량 한도 (`max_cap(stride, elem_size)`):**
  - **64비트 네이티브 ([`collections.rs`](../../runtime/avocet-rt/src/collections.rs)):** `Layout::from_size_align(cap * stride, align_of::<i64>())` 계약에 따라 바이트 크기는 `isize::MAX - (align_of::<i64>() - 1)`(`isize::MAX as usize - 7`) 이하로 제한된다. 따라서 비-ZST(`elem_size > 0`)의 원소 수 상한은 `floor((isize::MAX as usize - 7) / stride)`이며, ZST(`elem_size == 0`)의 논리 용량 상한은 `isize::MAX`(`i64::MAX`)이다.
  - **WASM32 ([`wasm_runtime.wat`](../../crates/avocet-codegen-mlir/src/wasm_runtime.wat)):** 헤더의 `capacity` 필드는 `i32`이고 WASM 런타임은 이를 부호 없는 32비트(`i32.gt_u`, `i64.extend_i32_u`)로 읽되, `$block_size`의 할당 크기 상한이 `0xf000_0000`이고 `$alloc`이 8바이트 객체 헤더를 덧붙이므로 버퍼 페이로드의 최대 바이트 크기는 `0xefff_fff8` (`0xf000_0000 - 8`)이다. 또한 `i32` 길이·오프셋 산술(`i32.add $len 1`, `i32.mul $len $stride`)의 래핑과 부호 혼동을 원천 방지하기 위해 원소 인덱스 상한을 `i32::MAX`(`2_147_483_647`)로 둔다. 따라서 비-ZST(`elem_size > 0`)의 상한은 `min(i32::MAX, floor(0xefff_fff8 / stride))`이며, ZST(`elem_size == 0`)의 논리 용량 상한은 `i32::MAX`(`2_147_483_647`)이다. (기존 `$list_new`·`$list_push`의 고정 가드 `134_217_727`도 `reserve`와 동일한 checked growth + `max_cap(stride, elem_size)` 클램프로 정렬해 `with_capacity`와 `push` 간 상한 불일치를 없앤다.)
- **성장 후보 계산과 한도 클램프 규칙:** `xs.reserve(additional)`이 실제로 버퍼를 확장할 때는 다음 순서를 따른다.
  1. 실제 요청 용량 `req = len + additional`을 checked arithmetic으로 계산한다(`i64` 오버플로 시 `E3021`).
  2. `req > max_cap(stride, elem_size)`이면 즉시 플랫폼 용량 한도 트랩을 발생시킨다.
  3. `req`가 유효할 때 분할 상환 $O(1)$ 성장을 위한 성장 후보 `grown = checked_growth(cap)`(예: 네이티브 `cap.checked_mul(2)`와 최소 4, WASM `(cap << 1) | 1`의 checked 계산)을 구한다. **성장 후보 계산이 산술 오버플로하거나 `max_cap(stride, elem_size)`를 초과하더라도 트랩하지 않고 유효한 `req`로 대체(clamp)한다.** 즉 `new_cap = max(req, min(grown, max_cap))`이며, 실제 요청 용량 `req` 자체가 플랫폼 한도를 초과하는 경우에만 용량 한도 트랩을 발생시킨다.
  4. 반면 `List.with_capacity<T>(n)`은 사용자가 초기 총량을 직접 지정하므로 `n > 0`일 때 2배 반올림 없이 `n` 자체에 대해 `n <= max_cap(stride, elem_size)`만 검사하고 할당한다.

#### 2.3 원소 저장 레이아웃, `ReleasePlan` 연계 및 ZST 규칙

원소 타입별 크기·정렬·`stride`·값 표현은 이 RFC에서 별도로 정의하지 않으며, 현행 단일 원본인 [공통 Value Layout](../design/memory/value-layout.md)(`DESIGN-MEM-006`, [`value_layout.rs`](../../crates/avocet-hir/src/value_layout.rs))과 [공통 ReleasePlan 설계](../design/memory/release-plan.md)(`DESIGN-MEM-011`, [RFC-0025](0025-unified-value-storage-and-release.md))를 그대로 따른다.

- **현행 런타임 ABI 표현력 검토 결과:**
  - `DESIGN-MEM-006`과 `RFC-0025`에서 관리 참조(`needs_rc == true`)인 모든 리스트 원소(`str`, 레코드, 튜플, `enum`, 비-niche `T?`, `Result`, `[U]`, `{K:V}`, `Pool<U>`, 클로저, `py.Object`·`PyError`·`Tensor`·`Database`·`Network` 등 런타임 핸들 포함 — 모두 `ObjHeader`를 가진 힙 페이로드)는 리스트 버퍼에 **단일 8바이트 포인터(`stride == 8`, `size == 8`)**로 저장된다.
  - 따라서 현행 저장 모델에서는 `elem_rc`·`stride`로 공유 COW 시의 원소 참조 증가(`avocet_list_dup_elems`)와 복사된 원본의 참조 감소(`release_copied_list`)를 표현할 수 있으며, 리스트 수명 종료 시 원소 파괴는 기존 `RFC-0025`의 `ReleasePlan`(`avocet_list_drop_*`, `avocet_list_drop_with_drop_at`, WASM release descriptor)을 변경 없이 그대로 재사용한다.
  - 다만 **두 가지 구조적 경계**를 반드시 반영한다.
    1. **ZST(`size == 0`) 구분:** `ValueLayouts::memory_layout`은 `stride = align_up(max(size, 1), align)`을 계산하므로 `()`·빈 튜플의 `stride`는 `1`이지만 실제 저장 크기 `size`는 `0`이다. 또한 현행 `avocet_list_new_layout`은 `stride.max(1)`로 `cap` 바이트를 할당한다. 따라서 ZST 무할당을 기존 레이아웃과 충돌 없이 구현하려면 런타임이 `elem_size == 0`을 명시적으로 구분해 원소 버퍼를 할당하지 않도록(`data == null`) 처리해야 한다.
    2. **별도 저장·해제 체계 미도입 및 `ValueDescriptorV1` 연계:** 별도의 원소 저장·복사·해제 체계를 신설하지 않는다. Cranelift처럼 호출자가 이미 `ReleasePlan` 기반 `release_old`를 생성하는 경로는 기존 `ReleasePlan` 해제를 재사용하며, 향후 `stride != 8`이거나 내부에 여러 관리 필드를 인라인으로 품는 복합 관리 원소(예: 상자 없는 `Optional<Managed>`)가 도입될 경우에는 `elem_rc` 플래그 대신 기존 [`ValueDescriptorV1`](../../runtime/avocet-rt/src/values.rs)(`clone_into`/`drop_at`) 기반 경로로 확장해 `ReleasePlan`과 단일 계약을 유지한다.
- **크기 0 타입(`[()]`, 중첩 `[[()]]` 등) 특별 규칙 (결정 Q5):**
  - `elem_size == 0`인 리스트는 원소 바이트를 저장하지 않으므로 `List.with_capacity<()>(n)`과 `xs.reserve(additional)`은 힙 원소 버퍼를 절대 할당하지 않는다(`data == null`).
  - 대신 헤더의 `cap` 필드에 요청된 **논리 용량**(`List.with_capacity`: `n`, `reserve`: `max(cap, len + additional)`)을 기록하고 `xs.capacity`는 그 값을 반환한다.
  - 버퍼를 할당하지 않더라도 음수 인수 거부, `len + additional` 정수 오버플로(`E3021`), 그리고 플랫폼 논리 용량 한도(64비트 네이티브 `isize::MAX`, WASM32 `i32::MAX`) 검사는 동일하게 적용한다.
  - 중첩 ZST 리스트(`[[()]]`)에서 바깥 리스트의 원소 `[()]`는 8바이트 힙 포인터(`elem_size == 8`, `elem_rc == true`)이므로 바깥 리스트는 일반 관리 참조 리스트 규칙을, 안쪽 `[()]`는 ZST 규칙을 각각 일관되게 따른다.

### 3. 메모리 모델: MVS, Perceus, COW, FBIP, FFI Pinning

#### 3.1 `xs.reserve(additional)`의 소유권·상태별 동작

`xs.reserve(additional)`은 **무조건 `make_unique`를 먼저 실행하지 않고, 용량 충분성 검사를 선행**한다. 별도의 pinning 또는 소유권 정책을 도입하지 않으며, [RFC-0004](0004-zero-cost-ffi.md)와 현행 [FFI 설계 — 얕은 고정](../design/runtime/ffi.md#얕은-고정)·[Copy-on-Write 설계](../design/memory/copy-on-write.md)의 pinned COW 규칙을 그대로 재사용한다.

| 리스트 상태 | `cap - len >= additional` (용량 충분) | `cap - len < additional` (용량 부족) |
| --- | --- | --- |
| **단독 소유** (`header == 0`, 스레드 로컬, 비고정) | **무연산** (0 할당, 0 복사) | 새 버퍼(`new_cap * stride`) 할당 → `0..len` 바이트 이동(자식 RC 변경 없음) → 기존 버퍼 해제 → `data`, `cap` 제자리 갱신 |
| **단독 소유 + `SharedAtomic`** (`kind == 01, rc == 0`, 비고정) | **무연산** (0 할당, 0 복사) | `Acquire` 동기화로 단독 소유 확인 후 새 버퍼 할당 → `0..len` 이동 → 기존 버퍼 해제 → 제자리 갱신 |
| **공유** (`rc > 0`, 스레드 로컬 또는 `SharedAtomic`) | **무연산** (0 할당, **0 COW 복사**, 공유 유지) | **단일 할당 COW+확장:** `new_cap` 용량의 새 리스트 1회 할당 → `0..len` 복사 → 관리 원소(`elem_rc`) 각각 `dup` → 수신자 슬롯에 저장 → 기존 공유 참조 해제(`release_copied_list` 또는 `ReleasePlan` 기반 `release_old`). 다른 바인딩의 리스트는 불변 |
| **단독 소유 + FFI Pinned** (`FLAG_PINNED == 1, rc == 0`) | **무연산** (0 할당, 0 복사, 핀 유지) | **기존 pinned COW 규칙 재사용:** `new_cap` 용량의 새 비고정 리스트 1회 할당 → 기존 `avocet_cow_list` (`move_out_of_pinned_list`: 원소 이동 + 원본 `park_with_dtor(drop_list_buffer)`) 또는 Cranelift `copy_value` (`dup` + `release_old` → `ParkedRelease::List`)와 동일한 pinned COW 수명 규칙 적용 → 새 리스트를 수신자 슬롯에 저장 |
| **공유 + FFI Pinned** (`FLAG_PINNED == 1, rc > 0`) | **무연산** (0 할당, 0 복사, 핀·공유 유지) | `new_cap` 용량의 새 비고정 리스트 1회 할당 → `0..len` 복사 + 관리 원소 `dup` → 기존 참조 해제(마지막 소유자면 `park_with_dtor` 또는 `ParkedRelease::List`로 보류) |

**설계 핵심:**

1. **이중 할당 방지:** 기존 `avocet_cow_list`를 먼저 부르면 `len` 크기로 복사한 뒤 `reserve`에서 다시 `new_cap`으로 재할당하는 2회 할당이 발생한다. 따라서 용량 부족 시 공유/고정 경로는 처음부터 `new_cap` 용량으로 **단 1회** 원소 버퍼를 할당하도록 통합한다(LLVM/런타임 `avocet_list_reserve_cow`, Cranelift `avocet_list_copy_with_cap` + `ReleasePlan` 해제 또는 동일 런타임 경로, WASM `$list_reserve`).
2. **FFI Pinning 수명 안전성 근거 ([`ffi.md#얕은-고정`](../design/runtime/ffi.md#얕은-고정)):** 단독 소유 pinned 리스트의 용량 확장 시 LLVM 경로(`move_out_of_pinned_list`)에서 자식 원소의 `dup`을 생략하고 새 리스트로 소유권을 이전한 뒤 원본을 `park_with_dtor(drop_list_buffer)`로 보류하는 것은, **새 리스트가 기존 pinned 리스트의 `unpin`보다 먼저 해제되더라도** 현행 얕은 고정 불변식 아래에서 안전하다.
   - 현행 FFI가 외부 코드에 주소를 노출하는 모든 경로(`str`/`as_c_str()`, C 스칼라 리스트, 스칼라 리스트의 Python `memoryview`)는 Avocet이 소유한 관리 자식 포인터를 담지 않는 자기 완결적 바이트만 넘긴다.
   - `ffi.PinGuard<T>`는 `release()` 외에 원본 원소를 읽는 API를 제공하지 않으며, 보류된 원본의 헤더·버퍼 메모리와 바이트 자체는 마지막 `avocet_pin_exit`까지 해제되지 않는다.
   - 향후 관리 참조 원소를 담은 리스트를 FFI에 직접 노출하는 기능이 추가된다면 [`ffi.md#얕은-고정`](../design/runtime/ffi.md#얕은-고정)의 선행 조건(타입 제한 또는 깊은 고정 전환)이 모든 pinned COW 경로와 함께 일괄 적용되며, 본 RFC는 별도의 pinning 규칙을 신설하지 않는다.
3. **상위 컨테이너 COW 생략 (결정 Q3):** 수신자가 `holder.items.reserve(n)`처럼 레코드·튜플·중첩 리스트 안의 필드/원소인 경우, `holder.items`의 용량 충분성(`cap - len >= additional`) 검사를 바깥 컨테이너(`holder`)의 COW보다 **먼저** 수행한다. 용량이 이미 충분하면 바깥 컨테이너(`holder`)의 COW도 생략한다(완전 무연산: 0 할당, 0 복사). 용량이 부족해 실제 재할당이나 리스트 포인터 교체가 필요할 때만 바깥 컨테이너를 `make_unique`하고 갱신된 리스트 포인터를 기록한다.
4. **공유 상태 `reserve`와 후속 `push`의 무재할당 보장 범위 (결정 Q2):** 공유 리스트 `b = a`에서 `a.capacity - a.len >= additional`이면 `a.reserve(additional)`은 COW·할당 없이 즉시 반환하며 **공유 해제를 보장하지 않는다**. 이후 `a.push(v)`가 COW를 일으킬 때는 기존 규칙대로 `len` 기반 복사가 수행되므로 재할당이 발생할 수 있다. 따라서 "예약 후 해당 개수만큼 `push`/`insert` 시 재할당 0회" 보장은 **단독 소유·비고정 상태가 유지되는 동안**에만 성립한다.

#### 3.2 구조적 동등성, RC, Deferred Drop 및 FBIP

- **구조적 동등성 ([RFC-0019](0019-structural-value-comparison.md)):** `a == b`와 `a != b`는 오직 `len`과 `0..len` 원소만 비교한다. `capacity`가 다른 두 리스트라도 길이와 원소가 같으면 `a == b`는 `true`다.
- **Perceus RC & 원자적 승격(`promote_atomic`) & Deferred Drop:**
  - `avocet_list_dup_elems`, `avocet_promote_list`, `avocet_list_drop_*`, `avocet_enqueue_deferred_child`, WASM `$release`는 모두 `0..len` 범위의 초기화된 원소만 방문한다. `[len, cap)`의 미초기화 메모리는 절대 역참조하지 않는다.
  - 버퍼 해제는 `cap > 0 && !data.is_null()`일 때 정확히 `list_buffer_layout(cap, stride)`로 해제한다(`len == 0 && cap > 0`인 리스트도 누수·레이아웃 불일치 없음).
- **스택 승격([`escape.rs`](../../crates/avocet-mir/src/escape.rs)):**
  - `xs.reserve(...)`의 수신자(및 상위 컨테이너)는 `push`·`insert`·`clear`와 동일하게 힙에 유지하며 스택 승격 대상에서 제외한다.
  - `xs.capacity`만 읽는 비탈출 리터럴 `[1, 2, 3]`은 `avocet.stack_list` 헤더의 `cap` 필드(`n`)를 그대로 읽을 수 있으므로 스택 승격을 유지한다.
- **FBIP([`fbip.rs`](../../crates/avocet-mir/src/fbip.rs)):**
  - 레코드의 FBIP 재사용에서 `[T]` 필드가 `preserved_fields`로 유지되면 리스트 포인터와 예약 용량이 그대로 보존된다.

### 4. 기존 리스트 연산과 용량 보존 정책

아래 표에서 제자리 변경의 무재할당 및 용량 보존 보장은 모두 **단독 소유·비고정 상태**를 전제로 한다. 공유 상태 또는 FFI pinned 상태에서 변경이 일어나 COW 복사나 pinned 저장 공간 교체가 발생하면, 새 리스트는 `cap >= result.len`만 보장하며 기존 잉여 용량을 보존할 의무가 없다.

| 연산 | 결과 리스트의 용량 정책 | 근거 |
| --- | --- | --- |
| `List.with_capacity<T>(n)` | `len == 0`, `cap >= n` (`n == 0`이면 `cap == 0`, 버퍼 미할당) | 사전 예약 목적 |
| `xs.reserve(additional)` | `len` 불변, `cap >= max(old_cap, len + additional)` (정상 반환 시 용량 감소 금지) | 추가 공간 및 단조성 보장 |
| `xs.push(v)` | **단독 소유·비고정**이고 `len < cap`이면 재할당 없이 `cap` 유지; `len == cap`이면 확장 | 분할 상환 $O(1)$ |
| `xs.insert(i, v)` | **단독 소유·비고정**이고 `len < cap`이면 재할당 없이 `cap` 유지; `len == cap`이면 확장 | 버퍼 재할당은 분할 상환 $O(1)$이나 삽입 위치 뒤 원소 이동 비용은 $O(n)$ |
| `xs.pop()`, `xs.remove(i)` | **단독 소유·비고정 시 용량 보존** (`cap` 불변); 공유·pinned로 COW/교체 시 `cap >= result.len`만 보장 | 제자리 버퍼 재사용과 COW 정책 정합 |
| `xs.clear()` | **단독 소유·비고정 시 `len = 0`, 용량 보존** (`cap` 불변); 공유·pinned로 COW/교체 시 `cap >= 0`만 보장(잉여 용량 보존 의무 없음) | 루프 내 제자리 버퍼 재활용과 COW 정책 정합 |
| `xs[i] = v` | **단독 소유·비고정 시** `cap` 유지; 공유·pinned로 COW/교체 시 `cap >= len`만 보장 | 제자리 갱신과 COW 정책 정합 |
| COW 복사 (`let b = a; a[0] = 1` 등) 및 pinned 저장 공간 교체 | 새 복사본은 `cap >= len`만 보장(원본의 잉여 용량 복사·보존 의무 없음) | 불필요한 대형 버퍼 복제 방지 |
| `xs.clone()` | `cap >= xs.len`만 보장(잉여 용량 복사 의무 없음) | 값 의미론 일관성 |
| 비파괴 반환 메서드 (`slice`, `concat`, `reversed`, `sorted`, `sort_by`, `map`, `filter`, `enumerate`) | 결과 리스트는 `cap >= result.len`만 보장 | 결과 크기 기반 할당 |
| 리스트 리터럴 `[e0, ..., ek]` | `cap >= k + 1` | 기존 리터럴 의미 유지 (`k + 1`개 원소) |

### 5. 오류 처리 정책

네 가지 실패 범주를 명확히 구분한다.

| 실패 범주 | 발생 조건 | 처리 정책 |
| --- | --- | --- |
| **1. 음수 인수** | `List.with_capacity<T>(n)`에서 `n < 0`, 또는 `xs.reserve(additional)`에서 `additional < 0` | **런타임 트랩 (결정 Q1):** 호출 소스 위치와 음수 인수를 보고하며 0으로 클램프하지 않는다. 진단 코드는 기존 도메인/계약 오류 코드(예: `E3012` `contract_unmet` 등 현행 `E30xx` 체계)의 재사용을 우선 검토하고, 기존 의미와 충돌할 때만 신규 코드(`E3027` `invalid_capacity`)를 배정한다. |
| **2. 정수 오버플로** | `xs.len + additional`이 `i64::MAX` 초과 | **`E3021` (`integer_overflow`)** 트랩 ([RFC-0007](0007-checked-integer-arithmetic.md), [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md)와 일관). |
| **3. 주소 공간·용량 한도 초과** | 실제 요청 용량 `req` 자체가 2.2절의 플랫폼 한도(`max_cap(stride, elem_size)`) 초과 (64비트 네이티브: `floor((isize::MAX - 7) / stride)` 또는 ZST `isize::MAX`, WASM32: `min(i32::MAX, floor(0xefff_fff8 / stride))` 또는 ZST `i32::MAX`) | **복구 불가능한 런타임 트랩** (네이티브: 전용 트랩 또는 capacity overflow 진단, WASM: `$trap_memory`). 성장 후보가 한도를 초과하더라도 `req`가 유효하면 트랩하지 않고 `req`로 대체한다. |
| **4. 메모리 할당 실패 (OOM)** | 유효한 크기 요청이나 OS/호스트가 메모리를 공급하지 못함 | **복구 불가능한 종료/트랩** (네이티브 `handle_alloc_error`, WASM `$trap_memory`). [RFC-0021](0021-memory-exhaustion-optimization-policy.md)의 비복구 메모리 고갈 정책을 따름. |

#### 5.1 실패 경로 및 안전성 보장

`List.with_capacity()` 및 `reserve()`의 실패는 기존 비복구 런타임 트랩 정책을 따른다(복구 가능한 오류 처리 API를 추가하지 않는다).

음수 인수, 산술 오버플로 및 플랫폼 용량 한도 초과에 대한 검증은 리스트의 저장 공간과 소유권을 변경하기 전에 수행해야 한다.

메모리 할당 실패를 포함한 모든 실패 경로에서는 메모리 안전성, 참조 카운트 무결성 및 FFI pinning 불변식을 유지해야 한다.

비복구 트랩 이후 리스트의 완전한 상태 보존은 언어 수준의 관찰 가능한 보장으로 정의하지 않는다. 특히 중첩 수신자(`holder.items.reserve(n)`)의 상위 컨테이너 COW처럼 트랩 이전 단계에서 이미 수행된 정상적인 변경을 비복구 트랩 때문에 롤백하도록 강제하지 않는다(단, 그 과정에서도 메모리 안전성·RC 무결성·pinning 불변식은 유지되어야 한다).

검증은 다음과 같이 분리한다.

- E2E 테스트: 오류 코드, 진단 위치 및 트랩 동작을 검증한다.
- 런타임 단위 테스트: 입력 검증, 산술 경계 및 소유권 불변식을 검증한다.
- 실패 주입 및 계측: 메모리 할당 실패 경로에서 UAF, 이중 해제, 잘못된 참조 카운트 변경, FFI pinning 위반 및 소유권 손상이 발생하지 않음을 검증한다.

테스트를 위한 내부 오류 반환 방식은 런타임 구현 세부 사항이며, 언어 수준의 복구 가능한 오류 처리 기능을 도입하는 것을 의미하지 않는다.

> **참고 (`Pool.with_capacity`와의 정합):** 현재 `Pool.with_capacity<T>(n)`은 음수 `n`을 명시적으로 검사하지 않고 `usize`로 변환하는 결함이 있다. 본 RFC에서 리스트의 음수 인수 정책이 확정되면 `Pool.with_capacity<T>(n)`에도 동일한 음수 정책을 후속 정렬하는 것을 권장한다.

### 6. `xs.capacity` 공개가 컴파일러 최적화에 미치는 영향

`xs.capacity`는 내부 메모리 할당 상태를 언어에 노출하므로 컴파일러 최적화의 의미 보존 경계([RFC-0021](0021-memory-exhaustion-optimization-policy.md))와 직접 맞물린다.

1. **관찰 가능한 용량 보존과 자동 사전 할당·최적화 제한 (`bounds_flow.rs::annotate_counted_list_prealloc`, 결정 Q6):**
   - 현재 LLVM Release의 [`annotate_counted_list_prealloc`](../../crates/avocet-codegen-mlir/src/bounds_flow.rs)은 `let mut xs = []; while i < n { xs.push(...); i += 1 }`에서 자동으로 `avocet_list_new(n)`을 생성한다.
   - 동일한 백엔드에서 최적화 유무(예: Debug vs LLVM Release)로 인해 관찰 가능한 `xs.capacity` 값이 달라져서는 안 된다. 따라서 관찰 가능한 용량 값을 바꿀 수 있는 자동 사전 할당 및 기타 최적화는 용량 관찰 가능성을 고려해 제한해야 한다.
   - **직접·간접 관찰 경로:** 직접적인 `xs.capacity` 읽기뿐 아니라 다음 간접 관찰 경로를 모두 포함해 판정한다:
     - 별칭 대입(`let b = xs; b.capacity`)
     - 함수 호출 인자 전달(`inspect(xs)`)
     - 함수 반환값(`return xs`)
     - 클로저 캡처(`|| xs.capacity`)
     - 계약식(`requires`/`ensures`/`invariant`)
     - 중첩 컨테이너 저장(`holder.items = xs`, `outer.push(xs)`)
   - **초기 구현의 보수적 증명 원칙:** 초기 구현에서는 대상 리스트의 용량이 관찰되지 않음을 정적으로 증명할 수 없는 경우 보수적으로 자동 사전 할당을 제한한다.
   - **기존 벤치마크 성능과의 정합 고려:** [`bounds_flow.rs`](../../crates/avocet-codegen-mlir/src/bounds_flow.rs)의 자동 사전 할당은 함수 밖으로 반환되거나 정렬 함수에 전달되는 리스트에도 적용된다. 프로그램·모듈 전체(도달 가능한 모든 함수·클로저·계약식)에 `avocet.list_cap` 연산이 전혀 존재하지 않는 경우에는 어떠한 간접 경로를 통해서도 용량이 관찰될 수 없음이 정적으로 증명되므로 자동 사전 할당을 그대로 허용하고, 모듈/프로그램에 `avocet.list_cap`이 존재하는 경우 함수 내 비탈출·비관찰이 증명된 리스트에만 허용(미증명 시 보수적 생략)하는 방식이 정확성과 기존 성능 회귀 방지(+2% 이내)를 동시에 만족한다.
2. **MIR·MLIR 단독 소유 분석 (`uniqueness.rs`, `bounds_flow.rs`):**
   - `uniqueness.rs`의 `call_preserves_param`·`update_call_uniqueness`에 `.reserve`를 등록해 **호출 이전에 이미 증명된 단독 소유(`Unique`) 사실만 보존**하도록 한다. 등록하지 않으면 `reserve`가 기존 단독 소유 증명을 지워 뒤따르는 `push` 루프에 COW 검사가 되살아나는 성능 회귀가 생긴다.
   - **주의 (공유 → 단독 추론 금지):** `uniqueness.rs`는 `xs.reserve(...)` 호출만으로 `xs`가 반드시 단독 소유 상태가 된다고 추론해서는 **안 된다**. 결정 Q2에 따라 공유 리스트에서 용량이 충분하면 `reserve`는 COW 없이 공유 상태를 유지한 채 반환하므로, 호출 전 상태가 `Shared` 또는 `Unknown`이면 호출 후에도 `Shared`/`Unknown`을 유지해야 한다.
   - 반대로 호출 전 단독 소유가 이미 증명된 리스트의 `xs.reserve(additional)`은 공유 COW 분기를 생략하고 직접 인라인 `cap - len < additional` 검사 후 성장 경로만 호출할 수 있다.
3. **경계 검사 제거 (BCE, `bounds_flow.rs`) 및 TBAA ([RFC-0012](0012-llvm-list-alias-metadata.md)):**
   - `xs.reserve(additional)`은 `xs.len`을 바꾸지 않으므로 `bounds_flow.rs`에서 `xs.len` 관련 경계 증명(`idx < xs.len`)을 유지할 수 있다.
   - 단, `reserve`는 `xs.data`와 `xs.cap`을 바꿀 수 있으므로 LLVM에서 `reserve` 호출 이후에는 `list.header`(`!tbaa !9001`) 재적재 규칙을 그대로 따른다(외부 런타임 호출은 메모리를 변경할 수 있음).
   - `xs.capacity` 적재는 헤더 offset 8(`AVOCET_LIST_CAP_OFFSET`)에 `!tbaa !9001`(`list.header`)을 부여해 원소 쓰기(`!tbaa !9002`, `list.elem`)와 별칭되지 않음을 LLVM에 알린다.
4. **반복 융합 ([RFC-0018](0018-common-iteration-design.md)) 및 중간 리스트 제거:**
   - 중간 리스트에서 `xs.capacity`를 읽는 경우 해당 리스트는 관찰 가능한 사용처가 있으므로 제거 대상에서 제외된다. `capacity`를 읽지 않는 일반 파이프라인의 융합에는 영향이 없다.
5. **계약식(`requires`/`ensures`/`invariant`, 결정 Q4):**
   - 계약식에서 `xs.capacity` 사용을 허용한다. 백엔드별 성장 전략 차이를 고려해 이식 가능한 계약에는 `xs.capacity >= n` 같은 하한 조건을 권장한다.

### 7. 백엔드별 구현 계획 (승인 후)

본 RFC 단계에서는 코드를 변경하지 않으며, 승인 후 다음 단계로 구현한다.

1. **프런트엔드 (`avocet-hir`, `stdlib/std`):**
   - `List.with_capacity<T>(n)` 정적 생성자 해석(가리기 규칙·명시적 제네릭·기대 타입 추론·금지 원소 타입 검사).
   - `[T]`의 `reserve(additional: i64) -> ()` 가변 메서드와 `capacity: i64` 읽기 전용 속성 등록.
   - LSP/MCP 심볼 인덱스·자동완성·진단 메시지 갱신.
2. **MIR (`avocet-mir`):**
   - `escape.rs`: `reserve` 수신자(및 상위 컨테이너)를 스택 승격 제외 대상에 추가.
   - `uniqueness.rs`: `.reserve`를 **기존 단독 소유 사실 보존** 목록에 추가하되(공유/미확정 상태를 단독 소유로 승격 금지), **`reserve` 앞에 무조건 `MakeUnique`를 삽입하지 않고** 용량 충분성 검사를 선행해 용량이 부족할 때만 상위 컨테이너(`holder`) 및 리스트 본체의 COW를 수행하도록 하강 계약 정의(결정 Q2·Q3).
   - `perceus.rs`: `reserve` 수신자 빌림/소유권 및 `with_capacity` 반환 소유권 처리.
3. **네이티브 런타임 (`runtime/avocet-rt/src/collections.rs`, `aot.rs`):**
   - `avocet_list_with_capacity_layout(n: i64, stride: usize, elem_size: usize) -> *mut u8`: 음수·플랫폼 한도·ZST 무할당 처리 포함.
   - `avocet_list_reserve_cow(list: *mut u8, additional: i64, elem_rc: i64, elem_size: usize) -> *mut u8`: 용량 충분 시 즉시 `list` 반환(0 할당·0 COW), 부족 시 checked growth + `max_cap` 클램프 후 기존 `avocet_cow_list`·pinned COW 규칙을 재사용해 단독/공유/pinned 경로를 단일 원소 버퍼 할당으로 처리. (별도 원소 저장·해제 체계를 신설하지 않으며, Cranelift가 `ReleasePlan` 기반 `release_old`를 재사용할 필요가 있으면 `avocet_list_copy_with_cap` 보조 심볼을 함께 제공하거나 동일 경로로 통합한다. 향후 `stride != 8` 인라인 관리 원소 지원 시 `ValueDescriptorV1` 연계 확장 지점을 유지한다.)
   - `avocet_list_cap(list: *const u8) -> i64`: 헤더 `cap` 반환(null이면 0).
4. **Cranelift JIT & Debug/AOT (`avocet-codegen-cranelift`):**
   - 신규 런타임 심볼 등록 및 `List.with_capacity`, `reserve`, `capacity` 하강(소스 위치 트랩 연동 및 기존 `ReleasePlan` 해제·pinned COW 연계 포함).
5. **MLIR & LLVM Release (`avocet-codegen-mlir`):**
   - `avocet.list_reserve`, `avocet.list_cap` (또는 `avocet.alloc_list`의 동적 용량 피연산자) 하강.
   - `bounds_flow.rs`: `avocet.list_reserve`에 대해 `len` 기반 BCE 사실과 기존 단독 소유 상태만 유지; `annotate_counted_list_prealloc`는 직접·간접 경로(별칭·호출·반환·클로저·계약식·중첩 컨테이너)에서 대상 리스트의 용량이 관찰되지 않음을 증명할 수 없을 때 보수적으로 자동 사전 할당을 생략(결정 Q6).
   - `llvm_lower.rs`:
     - `xs.capacity`: 빈 리스트가 `null` 포인터로 표현될 수 있는 경로에 대비해 `icmp ne ptr %list, null` 검사 후(`null`이면 `0`, non-null이면 `AVOCET_LIST_CAP_OFFSET`에서 `load i64` + `!tbaa !9001`)로 **null-safe lowering**을 수행한다(non-null이 정적으로 보장되는 경우에만 분기 생략).
     - `xs.reserve`: `additional` 검사 + `len + additional` 오버플로 검사 + null-safe 인라인 `cap >= needed` 빠른 경로(`!prof !9010`), 부족 시에만 `cold` `avocet_list_reserve_cow` 호출.
6. **WASM (`wasm_runtime.wat`, `wasm_emit.rs`):**
   - `$list_with_capacity(cap: i64, stride: i32, zero_sized: i32) -> i32`: `len = 0`, `capacity = cap`으로 생성(음수 및 2.2절 WASM32 한도 `min(i32::MAX, floor(0xefff_fff8 / stride))` / ZST `i32::MAX` 검사 포함).
   - `$list_reserve(list: i32, additional: i64, managed: i32, zero_sized: i32) -> i32`: 용량 충분 시 무연산, 부족 시 checked growth + 플랫폼 한도 클램프 후 단독 제자리 재할당 또는 공유 단일 할당 COW+확장. 기존 `$list_new`·`$list_push`의 고정 가드(`134_217_727`)도 동일 한도·클램프 규칙으로 정렬.
   - `xs.capacity`: 핸들이 `0`(빈 리스트/null)이면 `0`을 반환하고 non-zero일 때만 `i64.extend_i32_u(i32.load offset=8)`을 읽는 **null-safe lowering**을 방출한다.
7. **명세 및 문서 동기화:**
   - `docs/spec/avocet-spec.md`, `docs/spec/avocet-spec.ko.md`, `docs/design/memory/copy-on-write.md`, `docs/design/codegen/llvm.md`, `docs/design/codegen/wasm.md` 동시 갱신.

## Compatibility

- **하위 호환성 유지:** 기존 문법, `[T]` 타입 표현, 리터럴 `[]`, 기존 메서드(`len`, `push`, `pop`, `insert`, `remove`, `clear` 등)의 시그니처와 동작은 변경하지 않는다.
- **식별자 충돌 방지:** 사용자 코드에 `List` 타입·변수·임포트 별칭이 이미 존재하면 사용자 심볼이 내장 `List.with_capacity`를 가리므로 기존 프로그램이 깨지지 않는다.
- **속성 이름:** `[T]`에는 현재 `capacity`라는 내장 필드나 메서드가 없으므로 충돌이 없다. 사용자 `impl`로 `[T]`에 메서드를 추가하는 문법은 허용되지 않는다.
- **객체 레이아웃 및 ABI·캐시 호환성:**
  - **객체 레이아웃 불변:** 네이티브 `AvocetList` 헤더(`len @0, cap @8, data @16, trace_id @24, stride @32`)와 WASM 리스트 헤더(`len @0, capacity @8, buffer @12, stride @16`)는 이미 `cap` 필드를 포함하므로 기존 객체 레이아웃은 변경되지 않는다.
  - **신규 런타임 심볼 및 캐시 호환성:** 다만 신규 네이티브 런타임 ABI 심볼(`avocet_list_with_capacity_layout`, `avocet_list_reserve_cow`, `avocet_list_cap` 등)과 WASM 런타임 헬퍼(`$list_with_capacity`, `$list_reserve`)가 추가되므로, 구버전 `avocet-rt` 정적 라이브러리·AOT 링크 대상·MIR/오브젝트 컴파일 캐시와는 상호 호환되지 않는다. 기존 런타임 ABI 변경 절차에 따라 런타임 버전/캐시 키를 함께 갱신해 구 캐시와의 심볼 불일치를 방지한다.

## Alternatives

### 대안 1: 생성자 이름 — `List.with_capacity<T>(n)` vs `std.collections` 함수 vs `[T].with_capacity(n)`

- **`std.collections.list_with_capacity<T>(n)`:** `List` 이름 충돌이 전혀 없으나 `use std.collections` 임포트가 필요하고 `Pool.with_capacity<T>(n)`과 비대칭적이다.
- **`[T].with_capacity(n)`:** `[T]` 타입 구문을 직접 사용하므로 별도 네임스페이스가 필요 없으나, 파서 문법(타입 표현식 뒤 `.메서드` 호출)을 새로 도입해야 하므로 "새 문법 미도입" 원칙에 어긋난다.
- **권장안 (`List.with_capacity<T>(n)` + 가리기 허용):** 새 문법 없이 `Pool.with_capacity<T>(n)`과 일관되며, 기존 `task` 네임스페이스와 같은 가리기 규칙으로 하위 호환성을 지킨다.

### 대안 2: `reserve`의 매개변수 의미 — `additional` vs `total`

- **`xs.reserve(total: i64)` (총 용량 기준):** `List.with_capacity(n)`과 단위가 같아 직관적일 수 있으나, 이미 원소가 있는 리스트에 청크를 덧붙이는 흔한 패턴(`xs.reserve(chunk.len)`)마다 `xs.reserve(xs.len + chunk.len)`을 직접 계산해야 한다.
- **권장안 (`xs.reserve(additional: i64)`):** Rust `Vec::reserve`와 동일하고 "앞으로 `additional`개 더 넣을 공간 확보"라는 의도를 오버플로 검사 포함해 안전하게 표현한다.

### 대안 3: `xs.capacity` 비공개

- `List.with_capacity`와 `xs.reserve`만 제공하고 `xs.capacity`를 숨기면 구현 자유도가 최대화되지만, 사용자가 `clear()` 후 용량 유지나 예약 성공 여부를 테스트·디버깅에서 확인할 수단이 사라진다.
- **권장안:** `xs.capacity`를 읽기 전용 속성으로 공개하되, 정확한 값이 아닌 **하한 계약(`>=`)**만 명세해 컴파일러 최적화 자유도를 보존한다.

### 대안 4: 컴파일러 자동 사전 할당에만 의존

- `bounds_flow.rs`의 자동 사전 할당은 상수 경계 단일 블록 루프만 처리한다. 동적 크기 `n`, 조건부 `push`, `clear()` 재사용 버퍼 등 실전 시스템 코드에서는 명시적 API가 필수적이다. 두 기능은 상호 보완적이다.

## Unresolved Questions

초안에서 제기된 7개 설계 질문(Q1–Q7)은 다음과 같이 방향이 결정되어 본문에 반영되었다.

| 번호 | 결정 사항 | 확정 방향 |
| --- | --- | --- |
| Q1 | 음수 용량 인수 | 런타임 트랩으로 거부; 기존 도메인/계약 오류 코드(`E3012` 등) 재사용을 우선 검토하고 부적합 시에만 신규 코드 배정 |
| Q2 | 공유 리스트의 예약 용량 | 용량 충분 시 무연산 유지(공유 해제 비보장), 무재할당 보장 조건을 단독 소유(비공유·비고정) 유지 구간으로 명시 |
| Q3 | 중첩 수신자의 상위 COW | 용량 충분성 검사를 선행해 용량이 충분하면 상위 컨테이너 COW도 생략 |
| Q4 | `capacity` 문법 | `xs.capacity` 속성만 허용(`xs.capacity()` 미제공), 계약식(`requires`/`ensures`/`invariant`) 사용 허용 |
| Q5 | ZST 용량 | 버퍼 미할당(`data == null`) 유지, 헤더에 논리 용량 기록·반환 및 플랫폼 용량 한도 검사 동일 적용 |
| Q6 | 자동 사전 할당 | 직접·간접 경로에서 용량이 관찰되지 않음을 증명할 수 없는 리스트에서는 자동 사전 할당(`annotate_counted_list_prealloc`) 등 용량 변경 최적화를 보수적으로 생략해 관찰 가능한 용량 보존 |
| Q7 | `List` 이름 가리기 | 1단계는 가리기 규칙만 적용, 정규 경로(`std.collections.List` 등)는 추후 검토 |

### 구현 착수 전 세부 확인 항목

- **Q1 세부 진단 코드 및 상수 평가:** 현행 `crates/avocet-diag/src/code.rs`의 `E3012`(`contract_unmet`)를 음수 용량 트랩에 재사용할지, 아니면 `E3024`(`invalid_shift_count`)·`E3025`(`invalid_clamp_bounds`)와 동일하게 전용 코드 `E3027`(`invalid_capacity`)을 신설하고 상수 음수 리터럴을 컴파일 타임에도 거부할지 구현 설계(ADR) 단계에서 최종 확정한다.
- **Cranelift `reserve` COW 하강 형태:** Cranelift 백엔드에서 `reserve`의 공유·pinned 확장 경로를 LLVM과 동일한 `avocet_list_reserve_cow` 단일 호출로 통합할지, 아니면 기존 `cow.rs` 패턴(`avocet_list_copy_with_cap` + `avocet_list_dup_elems` + `ReleasePlan` 기반 `release_old`)을 유지할지 구현 설계(ADR)에서 확정한다.

## Verification

승인 후 구현 완료를 판정하기 위해 다음 6개 영역의 검증 계획과 정량적 완료 기준을 모두 충족해야 한다.

### 1. 정확성 및 백엔드 일치성

- **대상:** Cranelift JIT(`avocet run`/`avocet test`), Cranelift Debug/AOT, LLVM Release(`AVOCET_TEST_REQUIRE_LLVM=1`), WASM(`wasm32-wasip2`).
- **백엔드 일치 및 허용 차이 기준:**
  - **일치 필수:** 모든 백엔드에서 리스트 길이(`len`), 원소 값, 구조적 동등성(`==`/`!=`), API 의미론적 계약(`0 <= len <= capacity`, `with_capacity(n)` 후 `capacity >= n`, `reserve(additional)` 후 `capacity >= max(old_capacity, len + additional)`, 음수·오버플로·한도 초과 트랩 종류)이 일치한다.
  - **차이 허용:** 백엔드 간 성장 전략, 하한 이상의 정확한 `capacity` 값, 타깃별 플랫폼 용량 한도(64비트 네이티브 vs WASM32), OOM 처리 방식 차이는 허용한다.
  - **동일 백엔드 내 불변성:** 동일한 백엔드에서 최적화 유무(예: Debug vs LLVM Release)로 인해 관찰 가능한 `xs.capacity` 값이 달라지지 않는다.
- **필수 테스트 케이스:**
  - `List.with_capacity<T>(n)` 명시적 타입 인수 및 기대 타입 추론(`let`, `return`, 함수 인자, 구조체 필드), 타입 미결정 시 컴파일 오류, 스코프 한정 타입 거부(`E2044`/`E6010`).
  - 사용자 정의 `struct List`·`let List` 가리기 시 기존 코드가 깨지지 않음.
  - 불변 바인딩 `reserve` 거부(`E2042`), `xs.capacity = 1` 대입 거부, `xs.capacity()` 메서드 호출 거부(결정 Q4), 계약식(`requires`/`ensures`/`invariant`) 내 `xs.capacity >= n` 허용.
  - 원소 타입 매트릭스: `[i64]`, `[u8]`, `[i32]`, `[f32]`, `[f64]`, `[bool]`, `[str]`, `[Duration]`, `[Record]`, `[[i64]]`, `[i64?]`, `[Result<i64, str>]`, `[Id<i64>]`, `[Map<str, i64>]`, **ZST `[()]`·빈 튜플·빈 구조체 및 중첩 ZST 리스트 `[[()]]`**(논리 용량 기록·0 바이트 원소 버퍼 할당·플랫폼 한도 트랩 포함, 결정 Q5).
  - 용량 보존 및 단조성:
    - **단독 소유·비고정 리스트**의 `push`, `insert`, `pop`, `remove`, `clear`, `reserve(0)` 전후 `len`·`capacity`·원소 일치 및 `reserve` 후 `capacity >= old_capacity` 단조성.
    - **공유 리스트**의 `pop`, `remove`, `clear` 이후 용량 정책 검증(원본 리스트 불변, 복사본은 `cap >= result.len`만 보장하며 기존 잉여 용량 보존을 요구하지 않음).
    - 빈 리스트(`[]` 및 `List.with_capacity(0)`)의 `xs.capacity == 0` null-safe 읽기.
  - **직접·간접 `capacity` 관찰에 대한 의미 보존:** 직접 읽기뿐 아니라 별칭(`let b = xs; b.capacity`), 함수 호출 인자, 반환값, 클로저 캡처, 계약식, 중첩 컨테이너를 통한 간접 관찰에서 Debug/JIT와 LLVM Release의 `capacity`가 일치함을 검증(결정 Q6).
  - 구조적 동등성: `capacity`가 서로 다른 동등한 리스트에서 `a == b`가 `true`, `a != b`가 `false`.
  - 공유·단독·FFI Pinned 상태 및 중첩 수신자(`holder.items.reserve(k)`)에서의 `reserve`(용량 충분 vs 부족):
    - 다른 바인딩 값 불변 및 공유 리스트 용량 충분 `reserve` 직후 `push` 시 `uniqueness.rs`가 단독 소유로 오판해 공유 데이터를 오염시키지 않는지 검증(결정 Q2·Q3).
    - **pinned 리스트의 주소 및 원소 수명 보존:** 단독·공유 pinned 리스트의 `reserve` 후 기존 고정 버퍼의 주소·바이트가 `unpin`까지 유지되고, **새 리스트가 기존 pinned 리스트의 `unpin`보다 먼저 해제되는 순서**에서도 UAF·이중 해제·RC 손상이 없음을 검증.
  - **성장 후보 한도 초과 + 실제 요청 유효 경계:** `cap * 2` 등 성장 후보가 산술 범위 또는 플랫폼 용량 한도를 초과하지만 실제 요청 용량 `req`는 한도 이내인 경우, 트랩하지 않고 `req`로 대체되어 성공함을 단위 테스트(및 WASM/네이티브 경계 테스트)로 검증.
  - 오류 케이스([5.1 실패 경로 및 안전성 보장](#51-실패-경로-및-안전성-보장)의 검증 분리 기준 적용):
    - **E2E 테스트:** 음수 인수, `len + additional > i64::MAX`(`E3021`), 실제 요청 용량의 플랫폼 한도 초과(ZST 포함)의 오류 코드·진단 위치·트랩 동작 검증.
    - **런타임 단위 테스트:** 입력 검증, 산술 경계, 성장 후보 한도 클램프 및 저장 공간·소유권 변경 전 검증 불변식 검증.
- **완료 기준:** 위 테스트가 4개 백엔드에서 100% 통과하고 백엔드 일치 계약이 충족된다.

### 2. 메모리 안전성

- 네이티브 테스트 전체에서 `AVOCET_STRICT_ALLOC_AUDIT=1` 실행: **누수 0, 이중 해제 0, 레이아웃 불일치 0**(`len == 0 && cap > 0` 드롭, `clear()` 후 드롭, 공유/고정 `reserve`, ZST 및 중첩 ZST 드롭 포함).
- **할당 실패 주입 및 계측:** 테스트용 할당기 실패 주입으로 `List.with_capacity`, 단독 `reserve`, 공유 COW+확장 `reserve`, pinned `reserve`, 중첩 수신자 `reserve`의 할당 실패 경로를 강제 실행해 UAF, 이중 해제, 잘못된 참조 카운트 변경, FFI pinning 위반 및 소유권 손상이 **0건**임을 검증한다.
- Linux CI에서 ASAN·LSan·TSAN 실행: **오류 0, 누수 0, 데이터 레이스 0**(`SharedAtomic` 리스트의 동시 참조 해제 + `reserve` 경합, FFI `pin` → `reserve` → 새 리스트 선해제 → `unpin` 순서 포함).
- WASM에서 `AVOCET_WASM_HEAP_STATS=1` 실행: **종료 시 잔여 라이브 객체 0**.

### 3. 할당 횟수 (정량 기준)

- `avocet_rt::alloc::alloc_stats()` 및 WASM `AVOCET_WASM_HEAP_STATS=1` 계측으로 다음을 검증:
  - 단독 소유·비고정 상태의 `List.with_capacity<T>(N)` (`N = 10_000`) 후 `N`회 `push`: 원소 버퍼 재할당 **0회**(총 버퍼 할당 정확히 1회, `avocet_list_push` slow path 호출 **0회**).
  - 단독 소유·비고정 상태의 `xs.reserve(K)` (`K = 10_000`) 후 `K`회 `push`: 원소 버퍼 재할당 **0회**.
  - **공유 리스트의 용량 부족 `reserve`:** 새 원소 버퍼 할당 정확히 **1회**(복사 후 재할당 2회 금지).
  - 용량이 이미 충분한 단독·공유·pinned 리스트 및 공유된 중첩 수신자(`holder.items.reserve(K)`) 호출: 힙 할당 **0회**, 리스트·상위 컨테이너 COW 복사 **0회**.
  - 단독 소유·비고정 상태의 `xs.clear()` 후 `N`회 재-`push`: 원소 버퍼 재할당 **0회**, `xs.capacity` 불변.

### 4. 실행 속도 (정량 기준)

- **측정 구분:** 모든 속도 벤치마크는 **전체 프로그램 실행 시간(wall-clock total)**과 **리스트 구축 구간 실행 시간(list construction net)**을 구분하여 측정·보고한다.
- **회귀 없음 (허용치 +2.0% 및 변동성·재측정 조건):**
  - 기존 CPU 4종(`numeric_loop`, `parser_scan`, `sort_bench`, `tree_update`) 및 언어 기능 리스트 벤치마크(`list_map_filter_fold`, `nested_list_matmul`, `record_sort`)에서 변경 전후 15회 교대 실행 중앙값 차이가 **+2.0% 이내**여야 한다.
  - **측정 변동성 및 재측정 조건:** 15회 측정의 사분위 범위 비율(`IQR / median`)이 1.5%를 초과하거나, 중앙값 차이가 경계 구간(`+1.5% ~ +2.0%`)에 걸치면 백그라운드 부하를 제거한 뒤 독립 세션에서 2회 추가 재측정(총 3세션 중앙값 기준 판정)을 수행한다. 재측정에서도 +2.0%를 초과하면 회귀로 판정한다.
- **개선 확인:** 런타임 동적 크기 `N` (`N = 400_000`, `1_000_000`)으로 리스트를 구축하는 벤치마크에서 `List.with_capacity<i64>(N)` + `N`회 `push`가 무예약 `[]` + `N`회 `push` 대비 재할당 제거로 **리스트 구축 구간 기준 20% 이상 단축(또는 C `malloc`+루프 대비 90% 이상)**되고, 전체 프로그램 실행 시간도 함께 개선됨을 15회 교대 중앙값으로 확인한다.

### 5. 메모리 사용량 (정량 기준)

- `List.with_capacity<i64>(N)` (`N = 1_000_000`)의 피크 원소 버퍼 크기가 `N * 8` 바이트(+ 할당기 정렬 여유) 이내이며, 2배 과할당(`> 1.1 * N * 8` 바이트)이 발생하지 않는다.
- `List.with_capacity<i64>(0)` 및 `List.with_capacity<()>(1_000_000)`의 원소 버퍼 할당량은 **0 바이트**다(중첩 `[[()]]`의 안쪽 리스트 원소 버퍼도 0 바이트).

### 6. 문서 및 정적 검사

- 영문·한국어 명세(`docs/spec/avocet-spec.md`, `docs/spec/avocet-spec.ko.md`) 및 관련 설계 문서 동기화.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `python tools/check-docs.py` 모두 통과.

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
4. **버퍼 재사용 및 회귀 검증 수단 부재:** `xs.clear()`는 현재도 네이티브·WASM 모두 버퍼를 해제하지 않고 용량을 유지하지만, 이를 관찰·검증할 읽기 전용 `xs.capacity` 속성이 없어 성능 계약이나 단위 테스트에서 용량 보존을 확인할 수 없다.

### 목표 (Goals)

- 새 문법·새 타입 없이 `[T]`와 `Pool.with_capacity<T>(n)`에 일관된 사전 예약 API를 제공한다.
- `List.with_capacity<T>(n)`과 `xs.reserve(additional)` 뒤 해당 개수만큼 `push`/`insert`할 때 버퍼 재할당이 0회가 되도록 보장한다.
- 용량이 이미 충분한 경우(단독 소유·공유·pinned 상태 모두) 할당이나 COW 복사를 일으키지 않는다.
- 기존에 지원하는 모든 리스트 원소 타입(스칼라, 힙 관리 참조, 중첩 리스트, `Id<T>`, `T?`, `Result<T, E>`, 크기 0 타입 `()`)과 4개 백엔드(Cranelift JIT, Cranelift Debug/AOT, LLVM Release, WASM)에서 동일한 의미를 보장한다.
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
- 사용자가 `List`를 가린 경우 기존 사용자 심볼이 우선한다. (가려진 스코프에서 정규 경로로 접근할 필요가 있는지는 [Unresolved Questions](#unresolved-questions)에서 다룬다.)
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
- `xs.capacity`는 읽기 전용 속성(`i64`)이다. `xs.capacity = 10` 같은 대입은 컴파일 오류로 거부한다. (`xs.capacity()` 메서드 형식의 병행 허용 여부는 [Unresolved Questions](#unresolved-questions) 참고.)

### 2. 길이와 용량의 의미론 및 원소 타입 일관성

#### 2.1 기본 불변식

- 모든 리스트 `xs`에 대해 항상 `0 <= xs.len <= xs.capacity`가 성립한다.
- `List.with_capacity<T>(n)` 반환 직후 `xs.len == 0`이며 `xs.capacity >= n`이다.
- `xs.reserve(additional)` 정상 반환 직후 `xs.len`과 `0..xs.len`의 모든 원소는 변하지 않으며 `xs.capacity >= xs.len + additional`이다.
- 인덱스 읽기·쓰기(`xs[i]`, `xs.get(i)`), `insert(0..=len)`, `remove`, `pop`, `slice`, 반복(`for`, `map`, `filter`, `fold` 등)의 유효 범위는 오직 `0 <= i < xs.len`이다. `[xs.len, xs.capacity)`는 미초기화 예약 공간이며 언어 수준에서 직접 접근할 수 없다.

#### 2.2 용량 계약의 범위 (하한 보장 원칙)

- API가 보장하는 계약은 **하한(`>=`)**뿐이다. 정확한 할당 크기나 성장 배수(예: 2배 vs `2*cap + 1`)는 백엔드·런타임 구현 세부 사항이며, 이식 가능한 프로그램은 `xs.capacity == exact_number`에 의존해서는 안 된다.
- `List.with_capacity<T>(0)`은 원소 버퍼를 할당하지 않으며(`data == null`, `capacity == 0`) 빈 리스트 `[]`와 동등한 비용을 가진다.
- `xs.reserve(additional)`이 실제로 버퍼를 확장할 때는 반복 호출에서도 분할 상환 $O(1)$ 성능을 유지하도록 `new_cap = max(len + additional, growth(cap))` (예: 네이티브 `max(req, cap * 2, 4)`, WASM `max(req, (cap << 1) | 1)`)을 사용한다. 반면 `List.with_capacity<T>(n)`은 사용자가 초기 총량을 직접 지정하므로 `n > 0`일 때 과도한 2배 반올림 없이 `n`을 그대로 요청 용량으로 할당한다.

#### 2.3 모든 원소 타입 지원 (크기 0 타입 포함)

네이티브의 [Value Layout](../design/memory/value-layout.md)과 WASM의 `stride` 표에 따라 다음 모든 `[T]`에 동일하게 적용된다.

| 원소 분류 | 저장 폭(`stride`) | 예약 버퍼 크기 |
| --- | --- | --- |
| 좁은 스칼라 (`bool`, `i8`/`u8`, `i16`/`u16`, `i32`/`u32`/`f32`) | 1 / 2 / 4 B | `cap * stride` B |
| 워드 스칼라·참조 (`i64`, `u64`, `f64`, `str`, 레코드, enum, `[U]`, `{K:V}`, `Pool<U>`, `U?`, `Result`, 클로저) | 8 B | `cap * 8` B |
| 2워드 비관리 값 (`i128`, `u128`, `Id<U>`, `Id<U>?`, `Duration`, `Instant`) | 16 B | `cap * 16` B |
| 크기 0 타입 (`()`, 빈 튜플/빈 구조체, `elem_size == 0`) | 0 B | **0 B (버퍼 미할당)** |

- **크기 0 타입(`[()]` 등) 특별 규칙:** `elem_size == 0`인 리스트는 원소 바이트를 저장하지 않으므로 `List.with_capacity<()>(n)`과 `xs.reserve(additional)`은 힙 원소 버퍼를 절대 할당하지 않는다(`data == null`). 이 경우 `xs.capacity`의 반환값 정책(요청 용량 기록 vs `i64::MAX` 같은 무한 용량 취급)은 [Unresolved Questions](#unresolved-questions)에서 대안과 권장안을 제시한다.

### 3. 메모리 모델: MVS, Perceus, COW, FBIP, FFI Pinning

#### 3.1 `xs.reserve(additional)`의 소유권·상태별 동작

`xs.reserve(additional)`은 **무조건 `make_unique`를 먼저 실행하지 않고, 용량 충분성 검사를 선행**한다.

| 리스트 상태 | `cap - len >= additional` (용량 충분) | `cap - len < additional` (용량 부족) |
| --- | --- | --- |
| **단독 소유** (`header == 0`, 스레드 로컬, 비고정) | **무연산** (0 할당, 0 복사) | 새 버퍼(`new_cap * stride`) 할당 → `0..len` 바이트 이동(자식 RC 변경 없음) → 기존 버퍼 해제 → `data`, `cap` 제자리 갱신 |
| **단독 소유 + `SharedAtomic`** (`kind == 01, rc == 0`, 비고정) | **무연산** (0 할당, 0 복사) | `Acquire` 동기화로 단독 소유 확인 후 새 버퍼 할당 → `0..len` 이동 → 기존 버퍼 해제 → 제자리 갱신 |
| **공유** (`rc > 0`, 스레드 로컬 또는 `SharedAtomic`) | **무연산** (0 할당, **0 COW 복사**, 공유 유지) | **단일 할당 COW+확장:** `new_cap` 용량의 새 리스트 1회 할당 → `0..len` 복사 → 관리 원소(`elem_rc`) 각각 `dup` → 수신자 슬롯에 저장 → 기존 공유 참조 해제(`release_copied_list`). 다른 바인딩의 리스트는 불변 |
| **단독 소유 + FFI Pinned** (`FLAG_PINNED == 1, rc == 0`) | **무연산** (0 할당, 0 복사, 핀 유지) | **RFC-0004 규칙 2 준수:** `new_cap` 용량의 새 비고정 리스트 할당 → `0..len` 소유권 이동(자식 `dup` 없음) → 기존 고정 리스트는 `unpin`까지 `park_with_dtor`로 보류 → 새 리스트를 수신자 슬롯에 저장 |
| **공유 + FFI Pinned** (`FLAG_PINNED == 1, rc > 0`) | **무연산** (0 할당, 0 복사, 핀·공유 유지) | `new_cap` 용량의 새 비고정 리스트 할당 → `0..len` 복사 + 관리 원소 `dup` → 기존 참조 해제(마지막 소유자면 `park_with_dtor`) |

**설계 핵심:**

1. **이중 할당 방지:** 기존 `avocet_cow_list`를 먼저 부르면 `len` 크기로 복사한 뒤 `reserve`에서 다시 `new_cap`으로 재할당하는 2회 할당이 발생한다. 따라서 용량 부족 시 공유/고정 경로는 **`avocet_list_reserve_cow(list, new_cap, elem_rc)`** 하나로 통합해 복사본을 처음부터 `new_cap` 용량으로 **단 1회** 할당한다.
2. **상위 컨테이너 COW:** 수신자가 `holder.items.reserve(n)`처럼 레코드·튜플·중첩 리스트 안의 필드/원소인 경우, 용량이 실제로 부족해 `items` 포인터가 바뀔 수 있을 때만 바깥 컨테이너(`holder`)의 COW가 필요하다. 구현 단순성을 위해 용량 충분 시 바깥 COW까지 건너뛸지, 아니면 바깥 컨테이너의 `make_unique`를 유지할지는 [Unresolved Questions](#unresolved-questions)에 명시한다.
3. **공유 상태에서 용량 충분으로 `reserve`가 무연산이 된 직후의 `push`:** 공유 리스트 `b = a`에서 `a.capacity`가 이미 충분해 `a.reserve(10)`이 COW 없이 반환된 뒤 `a.push(v)`가 호출되면, `push` 시점의 COW가 새 복사본을 만든다. 이때 기존 `avocet_list_copy`는 `len` 크기로 복사하므로 직전 `reserve`의 기대("이어지는 10회 `push` 무재할당")가 어긋날 수 있다. 이 상호작용의 정책도 [Unresolved Questions](#unresolved-questions)에서 대안과 권장안을 정리한다.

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

| 연산 | 결과 리스트의 용량 정책 | 근거 |
| --- | --- | --- |
| `List.with_capacity<T>(n)` | `len == 0`, `cap >= n` (`n == 0`이면 `cap == 0`, 버퍼 미할당) | 사전 예약 목적 |
| `xs.reserve(additional)` | `len` 불변, `cap >= len + additional` | 추가 공간 보장 |
| `xs.push(v)`, `xs.insert(i, v)` | `len < cap`이면 재할당 없이 `cap` 유지; `len == cap`이면 확장 | 분할 상환 $O(1)$ |
| `xs.pop()`, `xs.remove(i)` | **용량 보존** (`cap` 불변) | 버퍼 재사용 지원, 현재 런타임과 일치 |
| `xs.clear()` | `len = 0`, **용량 보존** (`cap` 불변) | 루프 내 버퍼 재활용 핵심 패턴, 현재 네이티브·WASM과 일치 |
| `xs[i] = v` | 단독 소유 시 `cap` 유지 | 제자리 갱신 |
| COW 복사 (`let b = a; a[0] = 1` 등) | 새 복사본은 `cap >= len`만 보장(원본의 잉여 용량 복사 의무 없음) | 불필요한 대형 버퍼 복제 방지 |
| `xs.clone()` | `cap >= xs.len`만 보장(잉여 용량 복사 의무 없음) | 값 의미론 일관성 |
| 비파괴 반환 메서드 (`slice`, `concat`, `reversed`, `sorted`, `sort_by`, `map`, `filter`, `enumerate`) | 결과 리스트는 `cap >= result.len`만 보장 | 결과 크기 기반 할당 |
| 리스트 리터럴 `[e0, ..., ek]` | `cap >= k` | 기존 리터럴 의미 유지 |

### 5. 오류 처리 정책

네 가지 실패 범주를 명확히 구분한다. 모든 실패 시나리오에서 호출 전에 실패가 확정되면 기존 리스트 `xs`의 `len`, 원소, `capacity`, 소유권은 변경되지 않는다.

| 실패 범주 | 발생 조건 | 처리 정책 |
| --- | --- | --- |
| **1. 음수 인수** | `List.with_capacity<T>(n)`에서 `n < 0`, 또는 `xs.reserve(additional)`에서 `additional < 0` | **런타임 트랩 권장** (호출 소스 위치와 음수 인수 보고). 상수 음수 리터럴의 컴파일 타임 거부 여부와 진단 코드 배정은 [Unresolved Questions](#unresolved-questions) 참고. |
| **2. 정수 오버플로** | `xs.len + additional`이 `i64::MAX` 초과 | **`E3021` (`integer_overflow`)** 트랩 ([RFC-0007](0007-checked-integer-arithmetic.md), [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md)와 일관). |
| **3. 주소 공간·용량 한도 초과** | `required * stride`가 `usize` 또는 타깃 할당기 상한 초과 (64비트 네이티브: `isize::MAX` 초과, WASM32: 선형 메모리 한도 초과) | **복구 불가능한 런타임 트랩** (네이티브: 전용 트랩 또는 capacity overflow 진단, WASM: `$trap_memory`). `xs` 상태 불변. |
| **4. 메모리 할당 실패 (OOM)** | 유효한 크기 요청이나 OS/호스트가 메모리를 공급하지 못함 | **복구 불가능한 종료/트랩** (네이티브 `handle_alloc_error`, WASM `$trap_memory`). [RFC-0021](0021-memory-exhaustion-optimization-policy.md)의 비복구 메모리 고갈 정책을 따름. |

> **참고 (`Pool.with_capacity`와의 정합):** 현재 `Pool.with_capacity<T>(n)`은 음수 `n`을 명시적으로 검사하지 않고 `usize`로 변환하는 결함이 있다. 본 RFC에서 리스트의 음수 인수 정책이 확정되면 `Pool.with_capacity<T>(n)`에도 동일한 음수 정책을 후속 정렬하는 것을 권장한다.

### 6. `xs.capacity` 공개가 컴파일러 최적화에 미치는 영향

`xs.capacity`는 내부 메모리 할당 상태를 언어에 노출하므로 컴파일러 최적화의 의미 보존 경계([RFC-0021](0021-memory-exhaustion-optimization-policy.md))와 직접 맞물린다.

1. **자동 사전 할당 (`bounds_flow.rs::annotate_counted_list_prealloc`):**
   - 현재 LLVM Release는 `let mut xs = []; while i < n { xs.push(...); i += 1 }`에서 자동으로 `avocet_list_new(n)`을 생성한다.
   - `capacity`의 명세가 **정확한 값이 아니라 하한(`cap >= len`, `cap >= requested`)만 보장**하므로, 자동 사전 할당이 `[]`의 초기 용량을 키우는 것은 명세를 위반하지 않는다.
   - 다만 `xs.capacity`를 명시적으로 읽는 변수가 존재하는 경우 최적화 유무에 따라 반환값이 달라질 수 있다는 점은 명세에 명시해야 한다(보수적 대안은 [Unresolved Questions](#unresolved-questions) 참고).
2. **MIR·MLIR 단독 소유 분석 (`uniqueness.rs`, `bounds_flow.rs`):**
   - `uniqueness.rs`의 `call_preserves_param`·`update_call_uniqueness`에 `.reserve`를 등록해야 `xs.reserve(n)` 뒤의 `xs.push(...)` 루프에서 단독 소유 증명이 유지된다. 등록하지 않으면 `reserve`가 단독 소유 증명을 지워 뒤따르는 `push` 루프에 COW 검사가 되살아나는 성능 회귀가 생긴다.
   - 반대로 단독 소유가 증명된 리스트의 `xs.reserve(additional)`은 공유 COW 분기를 생략하고 직접 인라인 `cap - len < additional` 검사 후 성장 경로만 호출할 수 있다.
3. **경계 검사 제거 (BCE, `bounds_flow.rs`) 및 TBAA ([RFC-0012](0012-llvm-list-alias-metadata.md)):**
   - `xs.reserve(additional)`은 `xs.len`을 바꾸지 않으므로 `bounds_flow.rs`에서 `xs.len` 관련 경계 증명(`idx < xs.len`)을 유지할 수 있다.
   - 단, `reserve`는 `xs.data`와 `xs.cap`을 바꿀 수 있으므로 LLVM에서 `reserve` 호출 이후에는 `list.header`(`!tbaa !9001`) 재적재 규칙을 그대로 따른다(외부 런타임 호출은 메모리를 변경할 수 있음).
   - `xs.capacity` 적재는 헤더 offset 8(`AVOCET_LIST_CAP_OFFSET`)에 `!tbaa !9001`(`list.header`)을 부여해 원소 쓰기(`!tbaa !9002`, `list.elem`)와 별칭되지 않음을 LLVM에 알린다.
4. **반복 융합 ([RFC-0018](0018-common-iteration-design.md)) 및 중간 리스트 제거:**
   - 중간 리스트에서 `xs.capacity`를 읽는 경우 해당 리스트는 관찰 가능한 사용처가 있으므로 제거 대상에서 제외된다. `capacity`를 읽지 않는 일반 파이프라인의 융합에는 영향이 없다.
5. **계약식(`requires`/`ensures`/`invariant`):**
   - `xs.capacity`를 계약식에 허용할 경우, 컴파일러 최적화에 따라 `ensures xs.capacity >= n`은 항상 성립하지만 `ensures xs.capacity == n`은 타깃·최적화에 따라 실패할 수 있다.

### 7. 백엔드별 구현 계획 (승인 후)

본 RFC 단계에서는 코드를 변경하지 않으며, 승인 후 다음 단계로 구현한다.

1. **프런트엔드 (`avocet-hir`, `stdlib/std`):**
   - `List.with_capacity<T>(n)` 정적 생성자 해석(가리기 규칙·명시적 제네릭·기대 타입 추론·금지 원소 타입 검사).
   - `[T]`의 `reserve(additional: i64) -> ()` 가변 메서드와 `capacity: i64` 읽기 전용 속성 등록.
   - LSP/MCP 심볼 인덱스·자동완성·진단 메시지 갱신.
2. **MIR (`avocet-mir`):**
   - `escape.rs`: `reserve` 수신자(및 상위 컨테이너)를 스택 승격 제외 대상에 추가.
   - `uniqueness.rs`: `.reserve`를 단독 소유 보존 목록에 추가하되, **`reserve` 앞에 무조건 `MakeUnique`를 삽입하지 않고** `reserve` 연산 자체가 용량 부족 시에만 COW를 수행하도록 하강 계약 정의.
   - `perceus.rs`: `reserve` 수신자 빌림/소유권 및 `with_capacity` 반환 소유권 처리.
3. **네이티브 런타임 (`runtime/avocet-rt/src/collections.rs`, `aot.rs`):**
   - `avocet_list_with_capacity_layout(n: i64, stride: usize, elem_size: usize) -> *mut u8`: 음수·오버플로·ZST 처리 포함.
   - `avocet_list_reserve_cow(list: *mut u8, additional: i64, elem_rc: i64, elem_size: usize) -> *mut u8`: 용량 충분 시 즉시 `list` 반환(0 할당·0 COW), 부족 시 단독/공유/pinned 경로를 단일 할당으로 처리.
   - `avocet_list_cap(list: *const u8) -> i64`: 헤더 `cap` 반환(null이면 0).
4. **Cranelift JIT & Debug/AOT (`avocet-codegen-cranelift`):**
   - 신규 런타임 심볼 3종 등록 및 `List.with_capacity`, `reserve`, `capacity` 하강(소스 위치 트랩 연동 포함).
5. **MLIR & LLVM Release (`avocet-codegen-mlir`):**
   - `avocet.list_reserve`, `avocet.list_cap` (또는 `avocet.alloc_list`의 동적 용량 피연산자) 하강.
   - `bounds_flow.rs`: `avocet.list_reserve`에 대해 `len` 기반 BCE 사실과 단독 소유 상태 유지.
   - `llvm_lower.rs`:
     - `xs.capacity`: 인라인 `load i64` at `AVOCET_LIST_CAP_OFFSET` with `!tbaa !9001`.
     - `xs.reserve`: `additional` 검사 + `len + additional` 오버플로 검사 + 인라인 `cap >= needed` 빠른 경로(`!prof !9010`), 부족 시에만 `cold` `avocet_list_reserve_cow` 호출.
6. **WASM (`wasm_runtime.wat`, `wasm_emit.rs`):**
   - `$list_with_capacity(cap: i64, stride: i32, zero_sized: i32) -> i32`: `len = 0`, `capacity = cap`으로 생성(음수/32비트 상한 검사 포함).
   - `$list_reserve(list: i32, additional: i64, managed: i32, zero_sized: i32) -> i32`: 용량 충분 시 무연산, 부족 시 단독 제자리 재할당 또는 공유 단일 할당 COW+확장.
   - `xs.capacity`: `i64.extend_i32_u(i32.load offset=8)` 인라인 방출.
7. **명세 및 문서 동기화:**
   - `docs/spec/avocet-spec.md`, `docs/spec/avocet-spec.ko.md`, `docs/design/memory/copy-on-write.md`, `docs/design/codegen/llvm.md`, `docs/design/codegen/wasm.md` 동시 갱신.

## Compatibility

- **하위 호환성 유지:** 기존 문법, `[T]` 타입 표현, 리터럴 `[]`, 기존 메서드(`len`, `push`, `pop`, `insert`, `remove`, `clear` 등)의 시그니처와 동작은 변경하지 않는다.
- **식별자 충돌 방지:** 사용자 코드에 `List` 타입·변수·임포트 별칭이 이미 존재하면 사용자 심볼이 내장 `List.with_capacity`를 가리므로 기존 프로그램이 깨지지 않는다.
- **속성 이름:** `[T]`에는 현재 `capacity`라는 내장 필드나 메서드가 없으므로 충돌이 없다. 사용자 `impl`로 `[T]`에 메서드를 추가하는 문법은 허용되지 않는다.
- **ABI 영향:** 네이티브 `AvocetList` 헤더(`len @0, cap @8, data @16, trace_id @24, stride @32`)와 WASM 리스트 헤더(`len @0, capacity @8, buffer @12, stride @16`)는 이미 `cap` 필드를 포함하므로 **기존 객체 레이아웃·ABI 변경이 전혀 필요 없다.**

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

구현 착수 전에 다음 사항의 결정을 확정해야 한다. 각 항목에 대안과 권장안을 병기한다.

1. **음수 인수(`n < 0`, `additional < 0`)의 처리 방식 및 진단 코드**
   - *대안 A (권장):* 런타임 트랩으로 거부(호출 위치와 음수 인수 보고). 리터럴 음수(`List.with_capacity<i64>(-1)`)는 컴파일 타임 오류로도 거부할지 결정 필요. 진단 코드는 신규 `E3027` (`invalid_capacity`) 배정 또는 기존 도메인 오류 코드 재사용 중 선택.
   - *대안 B:* 음수를 `0`으로 클램프(조용히 무연산). 계산 오류(`end - start < 0`)를 숨길 위험이 커 비권장.
2. **공유 리스트에서 용량이 충분해 `reserve`가 COW를 건너뛴 뒤 이어지는 `push`의 용량 보장**
   - 예: `let mut a = List.with_capacity<i64>(100); a.push(1); let b = a; a.reserve(50); a.push(2)`
   - *대안 A (권장):* `a.reserve(50)`은 `a.capacity (100) - a.len (1) >= 50`이므로 COW·할당 없이 즉시 반환한다. 이후 `a.push(2)`의 COW 복사는 기존 규칙대로 `len` 기반으로 복사되므로 `push` 시 재할당이 발생할 수 있으며, "공유 중 `reserve`는 공유 해제를 보장하지 않는다"고 명세에 명시한다.
   - *대안 B:* 공유 상태에서는 `cap`이 충분해도 `reserve` 시점에 COW를 강제한다. 이는 "용량 충분 시 불필요한 COW 금지" 요구와 정면 충돌하므로 비권장.
   - *대안 C:* `avocet_list_copy`가 기존 `cap`을 그대로 복사한다. 이는 `reserve`와 무관한 일반 공유 리스트 복사에서도 잉여 버퍼 메모리를 배증시키므로 비권장.
3. **중첩 수신자(`holder.items.reserve(n)`)에서 용량이 이미 충분할 때 바깥 컨테이너(`holder`)의 COW 여부**
   - *대안 A (권장):* `holder.items`의 `capacity - len >= additional` 검사를 바깥 `holder` COW보다 먼저 수행해, 용량이 충분하면 `holder`도 복사하지 않는다(완전 무연산).
   - *대안 B:* MIR의 기존 `containers(place)` 규칙대로 `holder`에는 먼저 `MakeUnique`를 넣고 `items`만 조건부 COW한다. 구현은 단순하지만 공유된 `holder`에서 불필요한 레코드 복사가 발생한다.
4. **`xs.capacity`의 호출 문법 및 계약식 허용 범위**
   - *호출 문법:* `xs.capacity` 속성만 허용(대안 A, 권장 — `Id.index`·`Id.generation` 및 명세 표기와 일관) vs `xs.len`/`xs.len()`처럼 `xs.capacity()` 메서드 형식도 병행 허용(대안 B).
   - *계약식:* `requires`/`ensures`/`invariant`에서 `xs.capacity`를 허용하되 하한 조건(`>=`)만 이식 가능하다고 문서화(대안 A, 권장) vs 계약식에서 금지(대안 B).
5. **크기 0 원소 리스트(`[()]` 등)의 `xs.capacity` 반환값**
   - *대안 A (권장):* 버퍼는 할당하지 않되(`data == null`), 헤더의 `cap` 필드에 요청된 논리 용량(`max(cap, len + additional)`)을 기록하고 `xs.capacity`는 그 값을 반환한다(모든 `[T]`에서 `with_capacity(n)` 후 `xs.capacity >= n`과 `xs.capacity`의 단조성이 동일하게 관찰됨).
   - *대안 B:* Rust `Vec<()>`처럼 항상 `i64::MAX`를 반환한다. `with_capacity(10)` 직후 `xs.capacity`가 `9223372036854775807`이 되어 직관과 다를 수 있고, WASM의 `i32` `capacity` 필드와 표현이 불일치한다.
6. **`xs.capacity`를 읽는 리스트에 대한 자동 사전 할당(`annotate_counted_list_prealloc`) 적용 여부**
   - *대안 A (권장):* `capacity`는 하한 계약(`>=`)이므로 자동 사전 할당을 그대로 허용한다([RFC-0021](0021-memory-exhaustion-optimization-policy.md)과 정합).
   - *대안 B:* 해당 리스트 슬롯에서 `avocet.list_cap` 읽기가 관찰되면 자동 사전 할당을 생략해 Debug와 Release의 `capacity` 반환값을 최대한 맞춘다.
7. **사용자 심볼이 `List`를 가린 경우의 정규 경로 제공 여부**
   - *대안 A (권장):* 1단계에서는 가리기 규칙만 적용하고 별도 모듈 경로는 추가하지 않는다([RFC-0026](0026-avocet-stdlib-and-builtin-bindings.md)의 표준 컬렉션 모듈 정리 시 `std.collections.List`와 함께 통합 검토).
   - *대안 B:* 처음부터 `std.collections.List.with_capacity<T>(n)` 정규 경로를 함께 제공한다.

## Verification

승인 후 구현 완료를 판정하기 위해 다음 5개 영역의 검증 계획과 정량적 완료 기준을 모두 충족해야 한다.

### 1. 정확성 및 백엔드 일치성

- **대상:** Cranelift JIT(`avocet run`/`avocet test`), Cranelift Debug/AOT, LLVM Release(`AVOCET_TEST_REQUIRE_LLVM=1`), WASM(`wasm32-wasip2`).
- **필수 테스트 케이스:**
  - `List.with_capacity<T>(n)` 명시적 타입 인수 및 기대 타입 추론(`let`, `return`, 함수 인자, 구조체 필드), 타입 미결정 시 컴파일 오류, 스코프 한정 타입 거부(`E2044`/`E6010`).
  - 사용자 정의 `struct List`·`let List` 가리기 시 기존 코드가 깨지지 않음.
  - 불변 바인딩 `reserve` 거부(`E2042`), `xs.capacity = 1` 대입 거부.
  - 원소 타입 매트릭스: `[i64]`, `[u8]`, `[i32]`, `[f32]`, `[f64]`, `[bool]`, `[i128]`, `[str]`, `[Record]`, `[[i64]]`, `[i64?]`, `[Result<i64, str>]`, `[Id<i64>]`, `[()]`.
  - 용량 보존: `push`, `insert`, `pop`, `remove`, `clear` 전후의 `len`·`capacity`·원소 일치.
  - 구조적 동등성: `capacity`가 서로 다른 동등한 리스트에서 `a == b`가 `true`, `a != b`가 `false`.
  - 공유·단독·FFI Pinned 상태에서의 `reserve`(용량 충분 vs 부족) 후 다른 바인딩 값 불변 및 핀 주소 보존 확인.
  - 오류 케이스: 음수 인수, `len + additional > i64::MAX`(`E3021`), 주소 공간 한도 초과 트랩(소스 위치 및 실패 후 기존 리스트 상태 불변 확인).
- **완료 기준:** 위 테스트가 4개 백엔드에서 100% 통과하고 출력 및 트랩 종류가 일치한다.

### 2. 메모리 안전성

- 네이티브 테스트 전체에서 `AVOCET_STRICT_ALLOC_AUDIT=1` 실행: **누수 0, 이중 해제 0, 레이아웃 불일치 0**(`len == 0 && cap > 0` 드롭, `clear()` 후 드롭, 공유/고정 `reserve` 포함).
- Linux CI에서 ASAN·LSan·TSAN 실행: **오류 0, 누수 0, 데이터 레이스 0**(`SharedAtomic` 리스트의 동시 참조 해제 + `reserve` 경합, FFI `pin` → `reserve` → `unpin` 순서 포함).
- WASM에서 `AVOCET_WASM_HEAP_STATS=1` 실행: **종료 시 잔여 라이브 객체 0**.

### 3. 할당 횟수 (정량 기준)

- `avocet_rt::alloc::alloc_stats()` 및 WASM `AVOCET_WASM_HEAP_STATS=1` 계측으로 다음을 검증:
  - `List.with_capacity<T>(N)` (`N = 10_000`) 후 `N`회 `push`: 원소 버퍼 재할당 **0회**(총 버퍼 할당 정확히 1회, `avocet_list_push` slow path 호출 **0회**).
  - `xs.reserve(K)` (`K = 10_000`) 후 `K`회 `push`: 원소 버퍼 재할당 **0회**.
  - 용량이 이미 충분한 단독·공유·pinned 리스트에 `xs.reserve(K)` 호출: 힙 할당 **0회**, COW 복사 **0회**.
  - `xs.clear()` 후 `N`회 재-`push`: 원소 버퍼 재할당 **0회**, `xs.capacity` 불변.

### 4. 실행 속도 (정량 기준)

- **회귀 없음:** 기존 CPU 4종(`numeric_loop`, `parser_scan`, `sort_bench`, `tree_update`) 및 언어 기능 리스트 벤치마크(`list_map_filter_fold`, `nested_list_matmul`, `record_sort`)에서 변경 전후 15회 교대 실행 중앙값 차이가 **+2.0% 이내**(통계적 회귀 없음).
- **개선 확인:** 런타임 동적 크기 `N` (`N = 400_000`, `1_000_000`)으로 리스트를 구축하는 벤치마크에서 `List.with_capacity<i64>(N)` + `N`회 `push`가 무예약 `[]` + `N`회 `push` 대비 재할당 제거로 **유의미하게 단축(15회 교대 중앙값 기준 20% 이상 단축 또는 C `malloc`+루프 대비 90% 이상)**.

### 5. 메모리 사용량 (정량 기준)

- `List.with_capacity<i64>(N)` (`N = 1_000_000`)의 피크 원소 버퍼 크기가 `N * 8` 바이트(+ 할당기 정렬 여유) 이내이며, 2배 과할당(`> 1.1 * N * 8` 바이트)이 발생하지 않는다.
- `List.with_capacity<i64>(0)` 및 `List.with_capacity<()>(1_000_000)`의 원소 버퍼 할당량은 **0 바이트**다.

### 6. 문서 및 정적 검사

- 영문·한국어 명세(`docs/spec/avocet-spec.md`, `docs/spec/avocet-spec.ko.md`) 및 관련 설계 문서 동기화.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `python tools/check-docs.py` 모두 통과.

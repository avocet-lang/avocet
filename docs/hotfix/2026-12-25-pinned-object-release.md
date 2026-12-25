# Hotfix: 고정(pinned) 객체를 고정 중에 해제·변경·누수하는 결함

상태: `draft` | 담당: `미정` | 작성일: `2026-12-25`

## 문제

### 현재 동작

`ffi.pin`으로 고정한 레코드·튜플·enum·옵션 상자(참조를 세는 자식이 있어 [`ReleasePlan`](../design/memory/release-plan.md)이 스캐너를 만드는 값)를 고정 중에 다루면 세 가지 결함이 생긴다. Cranelift Debug와 LLVM Release 모두 해당하고, `0.1.5`(`f31ad63`)도 R1과 같은 호출을 만든다.

- **해제 (use-after-free):** 마지막 소유자가 고정 중에 사라지면 런타임이 그 상자를 바로 해제한다. 이후 `guard.release()`의 `avocet_pin_exit`가 해제된 헤더를 읽는다. 외부 코드가 그 주소를 쓰고 있었다면 해제된 메모리를 읽거나 쓴다. 상자를 다른 레코드에 넣은 뒤 바깥 값을 놓거나, 고정한 레코드의 필드를 고치거나, 고정한 enum에 새 값을 대입해도 같다.
- **누수:** 고정한 레코드에 새 레코드를 대입하면 FBIP 재사용 경로가 고정된 이전 값을 재사용하지 않는다. 그러나 보류(park)하지도 않으므로 고정이 풀려도 해제되지 않는다.
- **제자리 변경 (LLVM만):** 고정한 레코드의 필드를 고치면 LLVM은 복사하지 않고 고정된 레코드를 그대로 고친다. 밀려난 자식(이전 `name` 문자열)은 그 자리에서 놓아 해제한다. 외부 코드가 보는 레코드의 내용이 바뀌고, 외부 코드가 그 필드의 이전 주소를 읽으면 해제된 메모리를 읽는다. Cranelift는 같은 코드에서 새 레코드로 복사한다. 두 백엔드의 동작이 다르다.

리스트와 문자열은 같은 상황에서 정상이다. 해제 함수가 `avocet_drop_with_dtor`를 거쳐 고정된 객체를 보류했다가 마지막 고정 해제 때 해제한다. 원소를 고칠 때는 고정을 검사해 버퍼를 새로 만든다.

### 기대 동작

- [FFI 설계](../design/runtime/ffi.md#고정pin)와 [지연 해제 설계](../design/memory/deferred-drop.md#invariants)대로, 고정된 객체의 마지막 소유자가 사라지면 객체를 보류하고 마지막 `avocet_pin_exit`에서 자식을 놓은 뒤 해제한다. 해제 경로(직접 해제, 지연 해제, 지연 해제 목록의 자식, FBIP 재사용, 쓰기 시 복사 뒤의 이전 값 해제)와 관계없이 같다.
- [RFC-0004](../rfcs/0004-zero-cost-ffi.md) 규칙 2대로, 고정된 객체를 고치면 제자리에서 고치지 않고 새 객체로 복사한다. 고정된 객체와 그 자식은 고정이 풀릴 때까지 그대로 남는다. 두 백엔드가 같다.
- 아래 재현 프로그램이 ASAN·LSan에서 오류와 누수 없이 끝나고, Cranelift·LLVM의 출력이 같다.
- 고정되지 않은 객체의 해제 순서·스택 깊이·지연 해제 통계와 성능은 바뀌지 않는다.

### 재현

Linux x86-64, ASAN 런타임(`tools/verify-map-asan.py`가 만드는 `target/asan-rt-external`), `cc` 래퍼 `clang -fsanitize=address -no-pie "$@" -lrt -lutil`. `AVOCET_CC`에 래퍼를, `AVOCET_RT_DIR`에 ASAN 런타임 디렉터리를 주고 `avocet build`(Cranelift Debug) 또는 `avocet build --release`(LLVM 1/1)로 빌드한다.

**R1, 고정 중 마지막 소유자 해제 (use-after-free):**

~~~avocet
pub struct Rec {
    name: str
    n: i64
}

pub fn main() {
    let r = Rec { name: "a" + "b", n: 1 }
    let g = ffi.pin(r)
    defer g.release()
    println(r.n)
}
~~~

~~~text
$ ./r1
1
ERROR: AddressSanitizer: heap-use-after-free ... READ of size 8
    #4 avocet_rt::pin::is_static          runtime/avocet-rt/src/pin.rs:111
    #5 avocet_pin_exit                    runtime/avocet-rt/src/pin.rs:146
freed by thread T0 here:
    #3 avocet_rt::deferred::reclaim       runtime/avocet-rt/src/deferred.rs:171
    #4 avocet_drop_deferred               runtime/avocet-rt/src/deferred.rs:238
~~~

LLVM Release도 같은 위치에서 heap-use-after-free다. 스코프 끝에서 지역 변수 `r`을 놓은 뒤 `defer`가 실행되므로, 고정이 남은 채 마지막 참조가 사라진다(LLVM IR에서 `avocet_drop_deferred` 다음에 `avocet_pin_exit`).

**R2, 고정한 값에 대입 (누수):** R1에서 `let mut r`로 바꾸고 `defer` 다음에 `r = Rec { name: "c" + "d", n: 2 }`를 넣는다. 두 백엔드 모두 레코드 24바이트와 문자열 19바이트(43바이트, 2개 할당)가 누수된다. LLVM은 기본 LSan 설정에서 보고되지 않는다. 가드 변수의 스택 슬롯에 이전 값의 주소가 남아 도달 가능한 것으로 잡히기 때문이다. `LSAN_OPTIONS=use_stacks=0:use_registers=0`으로 스택·레지스터 뿌리를 빼면 Cranelift와 같은 누수가 보고된다. 같은 설정에서 `ffi.pin`을 뺀 프로그램은 두 백엔드 모두 누수가 없다.

**변형 사례:** 모두 두 백엔드에서 실행했고, 해제한 곳은 모두 `avocet_drop_deferred`를 거친 `deferred::reclaim`이다.

| 사례 | 프로그램(R1의 `Rec` 사용) | Cranelift Debug | LLVM Release |
| --- | --- | --- | --- |
| enum 상자 | `let m = Msg.Set("a" + "b")`를 고정 | use-after-free | use-after-free |
| 옵션 상자 | `let o: str? = "a" + "b"`를 고정 | use-after-free | use-after-free |
| 튜플 | `let t = ("a" + "b", 1)`을 고정 | use-after-free | use-after-free |
| 다른 레코드의 필드 | 고정한 `r`을 `Outer { inner: r, k: 2 }`에 넣고 바깥 값을 놓음 | use-after-free (`avocet_drop_deferred_budget`의 자식 해제) | use-after-free (같음) |
| 필드 변경 | `let mut r` 고정 뒤 `r.n = 5`, `r.name = "c" + "d"` | use-after-free (복사 뒤 이전 값 해제) | use-after-free (제자리 변경 뒤 스코프 끝 해제) |
| 중첩 고정 | 같은 `r`을 `ffi.pin` 두 번 | use-after-free | use-after-free |
| enum 재대입 | `let mut m` 고정 뒤 `m = Msg.Set("c" + "d")` | use-after-free | use-after-free |

**검사 도구가 놓치는 범위:**

- `AVOCET_STRICT_ALLOC_AUDIT=1`은 `avocet test`의 JIT 인라인 테스트에만 적용된다(`check_jit_audit`). `avocet run`과 AOT 실행 파일은 검사하지 않는다.
- R2를 인라인 `test` 블록으로 옮기면 엄격 감사가 `reclaimed_on_teardown=2`로 실패한다.
- R1을 인라인 `test` 블록으로 옮기면 엄격 감사를 통과한다. 해제 뒤 읽기는 감사 항목(이중 해제, 배치 불일치, 종료 시 회수)이 아니기 때문이다. use-after-free는 ASAN으로만 잡힌다.

## 영향과 원인

- **영향받는 사용자·기능·타깃:** `ffi.pin`으로 레코드·튜플·enum·옵션 상자를 고정하는 네이티브 프로그램. Cranelift JIT·Debug AOT와 LLVM Release. 호출 인자 자동 고정(규칙 1)은 리스트와 `str`에만 적용되므로 이 결함은 `ffi.pin`에서만 생긴다. WASM은 FFI 고정을 쓰지 않는다.
- **원인 판단:**
  - **P1 (확인):** `avocet_drop_deferred_budget`과 `avocet_enqueue_deferred_child`가 참조 수가 0이 된 객체의 고정 여부를 보지 않는다. 그런 객체를 직접 해제하거나 목록에 넣고, 목록에서 꺼낸 객체도 검사 없이 해제한다([`deferred.rs`](../../runtime/avocet-rt/src/deferred.rs)). `avocet_drop_with_dtor`([`alloc.rs`](../../runtime/avocet-rt/src/alloc.rs))는 같은 경우 `park_pinned_object`로 보류한다. 레코드·튜플·enum·옵션 상자의 생성 해제 함수는 두 백엔드 모두 `avocet_drop_deferred`를 부른다(Cranelift [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/jit_ownership.rs)의 `compile_planned_release_graph`, LLVM [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs)의 `avocet.scan.N`). 위 표의 use-after-free는 모두 이 경로다.
  - **P2 (두 백엔드 확인):** `avocet_drop_reuse`는 단독 소유이면서 고정된 객체에 대해 null을 돌려준다. 이렇게 재사용을 막아 외부 코드가 보는 메모리는 지키지만, 객체를 보류하지 않는다. 호출자는 새 객체를 할당하고 이전 객체의 참조는 사라졌다고 본다. 그래서 `avocet_pin_exit`가 해제할 대상이 없다. 이 함수는 크기·정렬·해제 함수를 받지 않아 스스로 보류할 수 없다. LLVM은 재사용에 성공했을 때만 이전 필드를 놓으므로(`reuse_release`) 실패 경로에서 자식을 해제하지는 않는다.
  - **P3 (설계 불일치, 확인):** [RFC-0004](../rfcs/0004-zero-cost-ffi.md) 규칙 4는 "가드가 해제되기 전까지 객체의 RC는 최소 1 이상"이라고 쓰고, [`value_layout.rs`](../../crates/avocet-hir/src/value_layout.rs)의 주석도 가드가 +1 RC를 가진다고 쓴다. 그러나 두 백엔드는 `ffi.pin`을 `avocet_pin_enter` 하나로, `release()`를 `avocet_pin_exit` 하나로 하강한다. 참조를 잡는 런타임 함수 `avocet_pin_guard_acquire`는 Rust 임베딩용 `PinGuard<T>`만 쓴다. 그 짝인 `avocet_pin_guard_release`는 소멸 함수 없이 `avocet_drop`으로 놓으므로 자식이 있는 상자에는 그대로 쓸 수 없다. 지금 가드가 객체를 살려 두는 수단은 보류뿐이다. 그래서 P1·P2가 곧 규칙 4 위반이 된다.
  - **P4 (LLVM, 코드로 확인):** LLVM의 레코드 쓰기 시 복사 `avocet_cow_record`와 `avocet_cow_bytes`([`alloc.rs`](../../runtime/avocet-rt/src/alloc.rs))는 `ObjHeader::is_unique()`로 판단하는데, 이 함수는 고정 비트를 보지 않는다. 그래서 단독 소유이면서 고정된 레코드를 제자리에서 고치고, 생성 코드가 밀려난 자식을 `avocet_str_drop` 등으로 놓는다. Cranelift의 `branch_if_shared`([`jit_cow.rs`](../../crates/avocet-codegen-cranelift/src/jit_cow.rs))는 헤더 전체가 0인지 보므로 고정된 객체를 공유로 보고 복사한다. 그 뒤 이전 값을 놓을 때 P1을 만난다. `avocet_cow_record`는 복사 경로에서 이전 값의 참조를 "다른 소유자가 남으므로 해제하지 않는다"며 `drop_ref`만 한다. 고정된 단독 소유 객체를 복사하도록 바꾸면 이 가정이 깨지므로 보류할 방법이 함께 필요하다. 외부 코드가 이전 필드를 읽는 상황은 순수 Avocet으로 만들 수 없어 ASAN 재현은 하지 않았다. 생성 IR(`avocet_cow_record` 뒤 `avocet_str_drop(displaced)`)과 런타임 코드로 확인했다.
- **같은 판단을 쓰는 다른 함수 (조사 필요):** `avocet_map_cow_owned_v1`, `avocet_arena_cow_owned_v1`, `avocet_is_unique`도 `is_unique()`를 쓴다. `avocet_cow_list`도 같지만, 리스트는 원소를 고치는 함수가 고정을 검사해 버퍼를 새로 만들므로 영향이 없다(`v2` 재현 정상). 맵·풀을 `ffi.pin`할 수 있는지와, 할 수 있다면 같은 결함이 있는지는 1단계에서 확인한다.
- **근거:** 위 ASAN·LSan 출력, `0.1.5` 빌드의 R1 기계어(`avocet_drop_deferred` 호출), R1·R2·필드 변경의 LLVM IR, 런타임 해제 함수 조사(`avocet_drop_with_dtor`를 거치는 `avocet_drop`·`avocet_str_drop`·리스트 해제·`avocet_tagged_drop`·`avocet_closure_drop`·풀과 맵의 해제는 고정을 검사한다), 엄격 감사의 적용 범위(`check_jit_audit`).
- **명세상 제한인지 구현 결함인지:** 구현 결함이다. 명세([FFI 규칙](../spec/avocet-spec.ko.md))와 설계는 고정된 객체를 해제하지 않는다고 정하고, RFC-0004 규칙 2는 고정된 객체를 제자리에서 고치지 않는다고 정한다.

## 범위

### 포함

- P1: 지연 해제의 세 입구(직접 해제, 해제 중 목록에 넣기, 자식 넣기)에서 고정된 객체 보류
- `avocet_pin_exit`가 보류 객체의 스캐너를 부른 뒤 지연 해제 목록 비우기
- P2: FBIP 재사용 경로에서 고정된 단독 소유 객체 보류
- P3: 규칙 4의 "RC ≥ 1"을 어떻게 만족하는지 정하고, RFC-0004 이행 기록·설계·주석을 구현과 맞추기
- P4: LLVM 레코드 쓰기 시 복사에서 고정된 객체를 복사하고 이전 값을 보류. 맵·풀의 같은 판단 조사
- Cranelift·LLVM 회귀 사례, ASAN·LSan(스택 뿌리 제외) 검사, 엄격 감사 인라인 테스트

### 제외

- 리스트 버퍼의 고정 중 쓰기 시 복사(규칙 2): 이미 동작하고 바뀌지 않는다
- 비동기 콜백 스레드에서의 고정 해제 순서 변경
- 스코프 끝에서 지역 값 해제와 `defer`의 순서 변경(R1의 계기지만 언어 의미론이다)
- 엄격 감사를 `avocet run`과 AOT 실행 파일로 넓히는 일. 필요하면 [기술 부채](../roadmap/technical-debt.md)에 따로 기록한다
- native `ffi.addr_of`(현재 `E4017`) 지원

## 관련 계약과 설계

- 명세: [RFC-0004](../rfcs/0004-zero-cost-ffi.md) 고정 규칙 1·2·4, [명세의 FFI 고정 규칙](../spec/avocet-spec.ko.md)
- 설계 또는 ADR: [FFI 설계의 고정](../design/runtime/ffi.md#고정pin), [지연 해제](../design/memory/deferred-drop.md), [Perceus](../design/memory/perceus.md)(FBIP 재사용), [쓰기 시 복사](../design/memory/copy-on-write.md), [ReleasePlan](../design/memory/release-plan.md)
- 기존 회귀 테스트·사례: [`ffi_sqlite_pinning.avo`](../../tests/ui/pass/ffi_sqlite_pinning.avo)(리스트 가드), [`week59_values_e2e.rs`](../../crates/avocet-cli/tests/week59_values_e2e.rs)의 `native_c_callback_preserves_the_pinned_list_snapshot`, [`release_plan_e2e.rs`](../../crates/avocet-cli/tests/release_plan_e2e.rs)의 `opt_pin_guard.avo`(가드 타입 진단), 런타임 [`rt_deferred_drop_tests.rs`](../../runtime/avocet-rt/tests/rt_deferred_drop_tests.rs), [`verify-map-asan.py`](../../tools/verify-map-asan.py). 고정한 레코드·튜플·enum·옵션 상자의 해제와 변경을 검사하는 사례는 없다.

지연 해제 설계는 이 결함을 Invariants에 기록해 두었다. 수정 후 그 문장과 [기술 부채](../roadmap/technical-debt.md) 항목을 지운다. FFI 설계는 고정 중 쓰기 시 복사를 리스트에 대해서만 적고 있으므로, 레코드·enum 상자에 대한 규칙을 함께 적는다.

## 수정 계획

### 선택 사항 (P3)

| 안 | 내용 | 장점 | 단점 |
| --- | --- | --- | --- |
| **A. 런타임 보류 (권장)** | 가드는 지금처럼 고정만 한다. 참조 수가 0이 된 고정 객체는 해제 경로에 관계없이 보류하고 마지막 `avocet_pin_exit`가 해제한다. RFC-0004 규칙 4의 "RC ≥ 1"은 "고정이 풀릴 때까지 객체의 메모리와 내용이 유지된다"로 이행 기록에 적는다. | 해제 경로(P1)는 런타임만 바꾸므로 두 백엔드에 한 번에 적용된다. 리스트·문자열이 이미 쓰는 방식과 같다. P1의 ABI와 생성 코드가 바뀌지 않는다. | RFC 문구를 이행 기록으로 보완해야 한다. |
| B. 가드가 참조를 소유 | `ffi.pin`이 참조 하나를 더 잡고(`avocet_dup` + `avocet_pin_enter`), `release()`가 고정을 푼 뒤 `ReleasePlan`의 해제 함수로 그 참조를 놓는다. | RFC 문구와 그대로 맞는다. 가드가 살아 있는 동안 객체가 단독 소유가 아니므로 FBIP 재사용과 쓰기 시 복사가 자연히 복사로 간다. | 두 백엔드의 하강, MIR 소유권, 타입별 해제 함수 전달을 바꿔야 한다. 런타임의 `avocet_pin_guard_release`는 자식을 놓지 못해 그대로 쓸 수 없다. 해제 중 자식이 고정된 경우(다른 레코드의 필드)와 P4의 `is_unique()` 판단은 B만으로 해결되지 않아 A의 런타임 수정도 필요하다. |

A를 권장한다. B를 고르면 아래 2~4단계에 하강 변경을 더한다.

### 단계

1. [ ] **회귀 사례 먼저 추가:** R1·R2와 위 표의 변형을 픽스처로 만든다. Cranelift·LLVM에서 ASAN 런타임으로 실행해 지금 실패함을 테스트로 고정한다. R2 계열은 인라인 `test` 블록으로도 두어 엄격 감사가 잡게 한다. 맵·풀을 `ffi.pin`할 수 있는지 확인하고, 할 수 있으면 같은 사례를 더한다.
2. [ ] **P1 수정 ([`deferred.rs`](../../runtime/avocet-rt/src/deferred.rs)):** `avocet_drop_deferred_budget`과 `avocet_enqueue_deferred_child`에서 참조 수가 0이 되면 고정 여부를 먼저 본다. 고정이면 `park_pinned_object(ptr, size, align, child_scan)`으로 보류하고, 목록에 넣거나 해제하지 않는다. 반환값은 `avocet_drop_with_dtor`처럼 "지금 해제하지 않음"(`false`)으로 맞춘다. 고정 검사는 참조 수가 0이 된 뒤에만 하므로, 고정되지 않은 객체의 빠른 경로에는 헤더 비트 검사 하나만 더해진다. 0이 된 객체는 다른 소유자가 없어 다시 고정될 수 없으므로 목록에서 꺼낼 때는 검사하지 않는다. 이 단계로 위 표의 use-after-free가 모두 사라져야 한다(필드 변경의 LLVM 제자리 변경은 4단계).
3. [ ] **보류 해제 ([`pin.rs`](../../runtime/avocet-rt/src/pin.rs)):** `avocet_pin_exit`가 보류 객체의 소멸 함수를 부른 뒤 `avocet_drain_deferred(usize::MAX)`를 부른다. LLVM 스캐너는 자식을 `avocet_enqueue_deferred_child`로 목록에 넣으므로, 비우지 않으면 자식이 다음 해제까지 남는다. 해제 도중에 불리면 기존 재진입 규칙대로 바깥 해제가 처리한다.
4. [ ] **P2·P4 수정:** 고정된 단독 소유 객체를 FBIP 재사용(P2)이나 LLVM 레코드 쓰기 시 복사(P4)가 만나면 재사용·제자리 변경을 하지 않고, 이전 값은 보류한다. 두 런타임 함수 모두 소멸 함수를 받지 않으므로 아래 두 방법 중 생성 코드 변경이 적은 쪽을 고르고 근거를 결과에 적는다.
   - (a) 런타임 판단에서 고정 객체를 공유로 본다(`avocet_drop_reuse`는 고정 객체의 참조 수를 바꾸지 않고 null, `avocet_cow_record`·`avocet_cow_bytes`는 `is_reusable()`로 판단해 복사). 고정 객체의 이전 값은 생성 코드가 타입의 해제 함수로 놓아 2단계의 보류를 탄다. Cranelift의 쓰기 시 복사가 이미 이 모양이다.
   - (b) 크기·정렬·스캐너를 받는 재사용·복사 진입점을 추가한다.
5. [ ] **P3 문서 정리 (A안):** RFC-0004 이행 기록, [FFI 설계](../design/runtime/ffi.md#고정pin)(가드는 참조를 갖지 않고 보류로 유지됨, 레코드·enum 상자의 고정 중 쓰기 시 복사), [`value_layout.rs`](../../crates/avocet-hir/src/value_layout.rs) 주석, `avocet_drop_reuse`·`avocet_cow_record`의 주석, [지연 해제 설계](../design/memory/deferred-drop.md)의 Invariants를 고친다. [기술 부채](../roadmap/technical-debt.md) 항목을 지운다.
6. [ ] **검증과 기록:** 아래 표를 실행한다. 지연 해제 경로의 성능이 바뀌지 않았음을 [`measure_release_pair.py`](../../tests/benchmarks/value_storage/measure_release_pair.py)의 `pool_str_get`·`pool_msg`·`list_nested`로 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 R1·R2와 변형 | Cranelift Debug·LLVM Release를 ASAN 런타임으로 빌드해 `ASAN_OPTIONS=detect_leaks=1 LSAN_OPTIONS=use_stacks=0:use_registers=0`으로 실행 (`verify-map-asan.py`에 고정 픽스처 단계 추가) | ASAN 오류 0, LSan 누수 0, 두 백엔드 출력 일치, 고정을 뺀 대조 프로그램도 누수 0 | 수정 전 재현 완료(위 표), 수정 후 미실행 |
| 고정 중 쓰기 시 복사 | 필드 변경 사례의 LLVM IR과 런타임 단위 테스트(`avocet_cow_record`에 고정된 단독 소유 객체를 넘기면 새 객체를 돌려주고 원본·자식이 유지됨) | 두 백엔드 모두 복사 | 미실행 |
| 런타임 단위 | `cargo test --locked -p avocet-rt --features map-counters`: 고정 객체의 지연 해제·자식 넣기·중첩 고정·`pin_exit` 뒤 목록 비우기, `pin_stats().parked_frees`와 `alloc_stats()` 0 확인 | 전체 통과 | 미실행 |
| 엄격 감사 | R2 계열 인라인 `test` 블록을 `AVOCET_STRICT_ALLOC_AUDIT=1 avocet test`로 실행 | `reclaimed_on_teardown=0` (수정 전 2) | 수정 전 실패 확인, 수정 후 미실행 |
| 지연 해제 불변식 | `rt_deferred_drop_tests`(100만 노드, 예산 해제, DAG), `arena.rs`의 재진입 테스트 | 기존 통계 그대로 통과 | 미실행 |
| 전체 회귀 | `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked --workspace --no-fail-fast` | 실패 0 | 미실행 |
| 성능 | `measure_release_pair.py` 현재 대 수정 후 9회 교대 (`pool_str_get`, `pool_msg`, `list_nested`) | 차이 `±3%` 안 | 미실행 |
| 문서 | `python tools/check-docs.py` | 이 계획과 관련 문서 0건 | 미실행 |

## 위험과 복구

- **회귀 가능 영역:**
  - 지연 해제의 빠른 경로: 헤더 비트 검사가 하나 더해진다.
  - 고정 표의 잠금: 고정 객체만 잡는다.
  - 보류 객체의 소멸 함수는 스캐너라서 자식을 목록에 넣는다. 3단계의 목록 비우기가 빠지면 누수가 생긴다.
  - 다른 스레드에서 `release()`가 불리면 자식이 그 스레드의 지연 해제 목록으로 들어가 그 스레드에서 해제된다. 목록은 스레드별이므로 정합성은 유지된다. 이 경우를 테스트에 넣는다.
  - P4에서 `avocet_cow_record`의 판단을 바꾸면, 고정된 단독 소유 객체의 이전 값을 누가 놓는지가 바뀐다. 이중 해제나 누수가 없는지 ASAN과 엄격 감사로 확인한다.
- **복구:** 수정은 런타임 해제 함수 세 곳(A안)과 재사용·쓰기 시 복사 경로에 국한된다. 문제가 생기면 해당 커밋을 되돌린다.
- **배포 순서·호환성:** P1은 런타임 ABI를 바꾸지 않는다. P2·P4를 (b)로 고치면 런타임 진입점이 늘어나므로 생성 코드와 런타임 버전이 함께 배포되어야 한다. 이번 배포 전에 끝낸다.

## 결과

아직 구현하지 않았다. 수정 전 재현은 위 [재현](#재현)에 기록했다.

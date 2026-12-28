# Hotfix: 탈출 분석이 호출의 `Borrowed` 인자를 비탈출로 오판해 스택 승격하는 결함

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

같은 모듈의 함수나 메서드를 호출하면서 지역 구조체(`StructInit`) 또는 짧은 리스트 리터럴(`ListInit`)을 non-`mut` 매개변수(`ParamOwnership::Borrowed`)로 넘길 때, 호출 대상 함수가 그 인자를 `mut` 매개변수(또는 외부 함수·힙 컨테이너·반환값 등)에 저장해 함수 프레임 밖으로 탈출시키더라도 [escape.rs](../../../crates/avocet-mir/src/escape.rs)가 해당 값을 스택 승격(`StackStructInit` / `StackListInit`)한다.

이로 인해 **스택 프레임 주소가 힙 자료 구조 안에 저장되는 Use-After-Return(dangling stack pointer)** 및 **함수 반환 전 스택 슬롯 재사용에 의한 데이터 오염**이 발생한다.

1. `C:\avocet\gui`에서 `avocet run examples\m7`을 실행하고 `Data (100k)` 탭을 표시한 뒤 마우스 클릭 이벤트(탭 전환, 행/헤더 클릭, 스크롤 등)를 받으면 다음 오류로 비정상 종료한다.

```text
(avocet) C:\avocet\avocet\temp\avocet\gui>avocet --version
avocet 0.1.6

(avocet) C:\avocet\avocet\temp\avocet\gui>avocet run examples\m7
error: program terminated abnormally with Windows NTSTATUS 0xC0000005 (STATUS_ACCESS_VIOLATION: invalid memory access)
note: native libraries: avogui (gui); library directories: C:\avocet\gui\native\build\windows\lib
```

2. `m7_widgets_anim.exe --smoke`를 실행하면 `virtual_list (100k)` 통과 직후 `test_virtual_table` 내부의 `gui.set_scroll_offset` → `apply_scroll` → `rebuild`에서 직전 `Frame`을 해제하는 순간 100% 결정적으로 크래시한다(디버거/Debug Heap 아래에서는 `0xC0000374` `STATUS_HEAP_CORRUPTION`).
3. `Data (100k)` 탭의 크래시는 대량 데이터로 인한 메모리 부족(OOM)이 아니다. `VirtualTable`은 화면에 보이는 소수의 행만 가상화해 생성하며, 실패 원인은 `gui.ui`의 `visit<M>`이 `paint_rect(scene, geom.Rect { ... }, ...)`로 넘긴 `geom.Rect` 임시 객체가 스택에 할당된 채 `DrawCommand.FillRect.rect`에 저장되어 함수 반환 후 `avocet_drop` → `avocet_free` → `RtlFreeHeap`에 스택 주소가 전달되기 때문이다.
4. 루프 안에서 생성된 `StackStructInit`/`StackListInit`의 참조가 다음 반복의 동일 할당 지점(스택 슬롯 재사용 시점)까지 살아남거나 루프 외부로 누적되면, 함수가 반환되기 전에도 Cranelift/LLVM의 단일 스택 슬롯을 매 반복이 덮어써 데이터 오염(silent corruption)을 일으킨다.

### 기대 동작

- [탈출 분석과 스택 승격 설계](../../design/memory/stack-promotion.md#invariants)의 강화된 불변 조건을 만족해야 한다:
  > 스택 승격된 객체에 대한 모든 참조와 접근은 해당 객체의 스택 슬롯이 유효한 기간 안에서만 허용되어야 한다. 참조가 함수 프레임의 종료 또는 스택 슬롯의 재사용 이후까지 유지될 가능성이 있다면 스택 승격을 허용하지 않는다.
- `ParamOwnership::Borrowed` 호출 규약만으로 비탈출을 판단하지 않으며, 비탈출을 증명할 수 없는 파라미터·할당은 항상 힙에 유지한다.
- 반환값을 통한 객체 참조 탈출도 이번 Hotfix에서는 보수적으로 탈출 처리한다(반환값 한정 정밀 별칭 분석은 후속 성능 최적화 과제로 분리).
- 반대로 `manhattan(p)`·`rect_width(r)`처럼 스칼라 필드 읽기 및 순수 읽기만 수행하고 어떤 경로로도 탈출시키지 않음이 증명되는 같은 모듈 함수·메서드 호출에서는 기존과 동일하게 스택 승격과 0 RC 최적화가 유지되어야 한다.
- `C:\avocet\gui`의 `examples\m7`(`--smoke` 17개 항목 및 대화형 `Data (100k)` 탭 클릭·스크롤)과 최소 재현 및 전체 회귀 프로그램이 지원 백엔드에서 데이터 오염·메모리 오류·누수 없이 일치하게 실행되어야 한다.

### 재현

#### 실제 재현 (`C:\avocet\gui`)

```sh
cd C:\avocet\gui
avocet run examples\m7
# 또는 비대화형 100% 결정적 재현:
examples\m7\target\debug\m7_widgets_anim.exe --smoke
```

Windows 디버거로 `--smoke` 크래시를 포착하면 `DrawCommand.FillRect`의 `rect` 필드(`f0`)가 현재 `RSP`와 같은 스택 페이지 주소를 가리키고 있으며, 이를 `avocet_drop` → `avocet_free` → `RtlFreeHeap`으로 해제하려다 실패한다.

```text
RSP = 0x000000EFABF4ED00
DrawCommand at 0x000001F4F6D7C878: hdr=0x0 tag=0 f0=0x000000EFABF4EED8 f1=0x000001F4F6D7C828
  #04 ntdll!RtlFreeHeap
  #05 alloc::alloc::dealloc
  #06 avocet_rt::alloc::avocet_free (runtime/avocet-rt/src/alloc.rs:511)
  #07 avocet_rt::alloc::avocet_drop_with_dtor (runtime/avocet-rt/src/alloc.rs:658)
  #08 avocet_rt::alloc::avocet_drop (runtime/avocet-rt/src/alloc.rs:627)
  #09 drop_Rect -> dtor_DrawCommand (tag 0: FillRect) -> avocet_rt::deferred::drain_pending
      <- gui::rebuild <- gui::apply_scroll <- gui::set_scroll_offset <- test_virtual_table
```

#### 최소 독립 재현 (단일 파일, 외부 라이브러리 불필요)

```avocet
struct Rect {
    x: f32
    y: f32
    w: f32
    h: f32
}

struct Scene {
    rects: [Rect]
}

fn push_rect(scene: mut Scene, r: Rect) {
    scene.rects.push(r)
}

fn build_scene(scene: mut Scene) {
    let r = Rect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 }
    push_rect(scene, r)
}

fn clobber_stack(depth: i64) -> i64 {
    let a: i64 = 0
    let b: i64 = 0
    let c: i64 = 0
    let d: i64 = 0
    let e: i64 = 0
    let f: i64 = 0
    if depth <= 0 {
        return a + b + c + d + e + f
    }
    return clobber_stack(depth - 1)
}

pub fn main() -> i32 {
    let mut s = Scene { rects: [] }
    build_scene(s)
    let _ = clobber_stack(32)
    let first = s.rects[0]
    println("read after clobber: x={first.x} y={first.y} w={first.w} h={first.h}")
    s = Scene { rects: [] }
    println("after drop")
    return 0
}
```

현재 Avocet 0.1.6(`avocet emit-mlir` 및 `avocet run`) 결과:

```text
// avocet emit-mlir 발췌:
%4 = "avocet.stack_struct"(%0, %1, %2, %3) {ty = "Rect", ..., stack_promoted = true, ...} : (f32, f32, f32, f32) -> !avocet.obj
func.call @push_rect(%5, %4) : (!avocet.obj, !avocet.obj) -> ()

// avocet run 실행 출력:
read after clobber: x=0 y=0.0000000000000000000000000000000000000000009458764634192515 w=0.00000000000000000000000000000000000000000012051166793193427 h=0
error: program terminated abnormally with Windows NTSTATUS 0xC0000374 (STATUS_HEAP_CORRUPTION: heap corruption detected)
```

## 영향과 원인

- **영향받는 사용자·기능·타깃:** 같은 모듈의 헬퍼 함수·메서드로 지역 구조체(`StructInit`) 또는 짧은 리스트(`ListInit`, Debug ≤ 16 / Release ≤ 64 원소)를 넘기고 그 함수가 값을 `mut` 매개변수·반환값·외부 상태에 보관하거나, 루프 내 지역 할당의 참조가 다음 반복의 슬롯 재사용 시점까지 유지되는 모든 프로그램. 공통 MIR 패스(`avocet-mir`)의 결함이므로 **Cranelift JIT·Debug AOT, MLIR/LLVM Release(`avocet.stack_struct`/`avocet.stack_list`), WASM 백엔드 전체**에 영향을 미친다.
- **원인 판단:**
  - **P1 (직접 원인 — `ParamOwnership::Borrowed`와 `NoEscape`의 혼동):**
    [perceus.rs](../../../crates/avocet-mir/src/perceus.rs#L110-L116)에서 `ParamOwnership::Borrowed`는 모든 non-`mut` 매개변수의 기본 **호출 규약**(caller가 해제 책임을 지며, callee가 보관하려면 `dup`함)일 뿐 비탈출(no-escape) 속성이 아니다. 그럼에도 [escape.rs](../../../crates/avocet-mir/src/escape.rs#L968-L981)의 `check_rvalue_escapes`는 같은 모듈 함수의 `Borrowed` 매개변수에 넘긴 인자를 무조건 비탈출로 간주한다(`is_known_borrowed`).
  - **P2 (비반환 탈출 경로 누락 — `mut` 매개변수·`Eval`·스칼라 반환·외부 호출·클로저/비동기):**
    [escape.rs](../../../crates/avocet-mir/src/escape.rs#L172-L192)는 `MirRvalue::Call`의 반환값(`dst_key`)이 `needs_rc`일 때만 `alias_edges`를 추가한다. 따라서 반환값이 `()`(`Unit`)·스칼라(`bool`, `i64` 등)이거나 `MirInst::Eval`로 호출되면서 `Borrowed` 인자를 `mut` 매개변수(`scene: mut gfx.Scene`, `hits: mut HitLayout<M>` 등), 외부 모듈 호출(`gfx.fill_rect`), 클로저(`Lambda`), 비동기 작업(`AsyncSpawn`, `task.scope`/`spawn`), FFI에 보관하는 경로가 완전히 누락된다.
  - **P3 (스택 헤더 마스킹과 지연 크래시):**
    Cranelift의 `stack_object`([jit_ownership.rs](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs#L2970-L2980))와 LLVM의 `avocet.stack_struct` 하강([llvm_lower.rs](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs#L4144))은 스택 슬롯 앞 8바이트에 `StaticConst` 헤더를 쓴다. 이 때문에 `paint_rect` → `gfx.fill_rect` 실행 중의 `avocet_dup`은 오류 없이 no-op으로 통과하고 스택 주소가 `Scene.commands`에 저장된다. 함수 반환 후 스택 프레임이 덮어씌워진 뒤, 이후 프레임 교체 시 `avocet_drop`이 오염된 `ptr - 8` 값을 읽으면서 `0`이면 `RtlFreeHeap(스택 주소)`로 즉시 크래시(`0xC0000005`/`0xC0000374`), 양수면 현재 실행 스택을 `-1` 감소시켜 스택 손상을 일으키고, 우연히 `StaticConst` 비트(`0b10`)면 넘어가 간헐적 크래시처럼 보인다.
  - **P4 (동명 `.method` 등록 순서 의존 및 충돌):**
    [escape.rs](../../../crates/avocet-mir/src/escape.rs#L44-L51)가 `impl` 메서드를 단축 이름 `format!(".{}", m.sig.name)`으로 `callee_ownership`에 `.or_insert(...)` 등록하므로, 서로 다른 타입에 같은 이름의 메서드가 있으면 정의·등록 순서에 따라 첫 번째 타입의 정보만 적용되어 비탈출 판정이 충돌·오판될 수 있다.
  - **P5 (함수 반환 전 스택 슬롯 재사용에 의한 데이터 오염):**
    루프(CFG 사이클) 안의 할당 지점 `S: cur = StructInit(...)`가 만든 참조가 다른 바인딩(`prev = cur` 등)에 대입되어 다음 반복에서 `S`가 재실행될 때까지 살아남으면, 함수가 반환되지 않았는데도 동일 스택 슬롯에 새 반복의 값이 덮어씌워져 `prev`가 오염된다. 기존 `escape.rs`는 필드/원소 제자리 갱신(`updated && shared`)만 막을 뿐 할당 지점의 스택 슬롯 재사용 시점 생존(live-in)을 검사하지 않는다.
- **근거:**
  - Windows 디버거 크래시 덤프(`m7_widgets_anim.exe --smoke`, `DrawCommand.FillRect.rect` = `RSP + 0x1D8`, `RtlFreeHeap` 호출 스택).
  - 최소 독립 재현의 `avocet emit-mlir`(`avocet.stack_struct { stack_promoted = true }`) 및 `avocet run`(`NTSTATUS 0xC0000374`, 읽기 값 오염).
  - [crates/avocet-mir/src/escape.rs](../../../crates/avocet-mir/src/escape.rs#L36-L52), [L172-L192](../../../crates/avocet-mir/src/escape.rs#L172-L192), [L968-L981](../../../crates/avocet-mir/src/escape.rs#L968-L981).
  - [crates/avocet-mir/src/perceus.rs](../../../crates/avocet-mir/src/perceus.rs#L110-L116).
  - [crates/avocet-codegen-cranelift/src/support/ownership.rs](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs#L2970-L2980), [crates/avocet-codegen-mlir/src/lower.rs](../../../crates/avocet-codegen-mlir/src/lower.rs#L2962-L3065), [crates/avocet-codegen-mlir/src/llvm_lower.rs](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs#L3447-L4235), [crates/avocet-codegen-mlir/src/wasm_emit.rs](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs#L2322-L2465).
- **명세상 제한인지 구현 결함인지:** 명세상 제한이 아닌 **탈출 분석 구현의 건전성(soundness) 결함**이다. 별도의 RFC나 사용자 수준 라이프타임 문법 없이 [DESIGN-MEM-005](../../design/memory/stack-promotion.md#invariants)의 불변 조건을 복구·강화하는 Hotfix로 처리한다.

## 범위

### 포함

- **보수적 정책 확정 및 `Borrowed`·`NoEscape` 분리([escape.rs](../../../crates/avocet-mir/src/escape.rs)):**
  - `ParamOwnership::Borrowed` 호출 규약만으로 비탈출을 판단하지 않는다.
  - 비탈출을 증명할 수 없는 파라미터는 항상 탈출 가능(`true`)으로 처리한다.
  - **반환값을 통한 객체 참조 탈출(직접 반환, 필드/원소 추출 후 반환, 구조체/리스트/튜플/맵/옵션/`Result`/열거형에 담아 반환)도 이번 Hotfix에서는 보수적으로 탈출(`true`)로 처리**한다(반환값 한정 정밀 별칭 분석은 후속 성능 최적화 과제로 분리).
  - 스칼라 필드·원소 읽기(`p.x`, `r.bottom_right.x`, `xs[0]`)와 산술/비교 등 순수 읽기만 수행하는 함수의 기존 스택 승격 및 0 RC 최적화는 유지한다.
- **고정점 기반 함수 간 파라미터 탈출 요약(Interprocedural Parameter Escape Summary):**
  - **초기값:** 현재 `MirProgram`에 본문이 존재하는 모든 함수·메서드의 파라미터 요약 `param_escapes[fn_id][i]`를 `false`로 초기화한다(단, `ParamOwnership::Borrowed`가 아닌 `Owned`/`MutRef` 파라미터는 즉시 `true`). 현재 `MirProgram`에 본문이 없는 외부/교차 모듈/동적/미확인 호출 대상은 요약 테이블에 없으며 모든 인자를 `true`(탈출 가능)로 간주한다.
  - **본문 내 전이적 별칭 추적:** 각 함수 본문에서 파라미터로부터 도달 가능한 모든 값(`derived`: 직접 복사 `b = a`, 필드/원소 읽기 `f = a.field` 중 RC 타입, `Coalesce` `a ?? b`, `VariantField`/`UnwrapTry`/`PropagateTry`, 그리고 `derived` 값을 필드로 품는 `StructInit`/`StackStructInit`/`ListInit`/`StackListInit`/`TupleInit`/`MapInit`/`AllocAt` 등 중첩 복합 객체까지 고정점으로 전파)을 추적한다. Perceus·FBIP·Promote 패스가 삽입한 `DropReuse`, `AllocAt`, `PromoteAtomic`, `FfiPin`, `StrAppendOwned` 등도 빠짐없이 반영한다.
  - **직접 탈출 조건(파라미터 `i` → `true`):** `derived(i)`의 어떤 바인딩이든 아래 중 하나에 쓰이면 `param_escapes[f][i] = true`:
    1. `MirPlace::ReturnSlot` 대입 또는 `MirTerminator::Return { value: Some(op) }` 반환(단, `derived(i)`의 스칼라 필드/원소만 읽어 반환하는 경우는 제외).
    2. `MirPlace::Field` / `MirPlace::Index` 대입의 RHS로 들어가며 대입 대상 루트가 다른 `mut` 파라미터·외부 상태·탈출 가능한 변수이거나, `mut` 파라미터와 같은 호출에 넘겨지거나, 변경 내장 메서드(`push`, `insert`, `set`, `remove` 등)의 인자로 전달됨.
    3. `TupleInit`, `MapInit`, `AllocAt`, `DropReuse`, `PromoteAtomic`, `FfiPin`, `Lambda`, `AsyncSpawn`, `MirInst::ListMove`에 유입됨.
    4. 본문이 없거나 호출 대상을 확정할 수 없는 호출(외부/교차 모듈 함수, `value.__invoke`, `value.__closure$...`, 소유 생성자 `Ok`/`Err`/`Some`, FFI 호출 등)의 인자로 전달됨(단, 순수 스칼라 읽기 연산인 `len`, 수치 연산, 문자열 비교 등 안전한 읽기만 예외로 두거나 보수적으로 탈출 처리).
    5. 본문이 있는 같은 모듈 호출 `g(..., arg_j, ...)`에서 `param_escapes[g][j] == true`인 파라미터 위치로 전달됨.
  - **단조성·수렴 및 재귀 처리:** `false → true` 방향으로만 변하는 유한 불리언 격자 위에서 변화가 없을 때까지 고정점 반복하므로 유한 횟수 내 반드시 수렴한다.
    - 순수 읽기 재귀/상호 재귀(`fn walk(n: Node) -> i64 { walk(n) }`)는 어떤 탈출 조건도 촉발하지 않아 `false`로 수렴할 수 있고, 어느 한 분기라도 탈출(저장·반환·외부 호출 등)이 있으면 재귀/상호 재귀 사이클 전체로 `true`가 전파된다.
    - 호출 대상이 불확실하거나 간접 호출이 섞인 재귀는 요약 테이블 미등록으로 인해 즉시 `true`(보수적)로 처리된다.
- **정확한 함수·메서드 식별 및 등록 순서 독립성:**
  - `MirProgram`의 자유 함수는 `f.cfg.name`, `impl` 메서드는 구체화된 정규 이름(`m.cfg.name`, 예: `Type::method`)으로 등록한다.
  - 호출부에서 `callee`가 `.method` 단축 이름인 경우, 첫 번째 인자(수신자)의 MIR 타입(`place_ty`)으로부터 `Type::method`를 먼저 정확히 해소해 조회한다.
  - 수신자 타입으로 확정할 수 없거나 호출 대상을 유일하게 특정할 수 없으면, 단축 이름의 등록 순서에 의존하는 `.or_insert(...)`를 완전히 제거하고 보수적으로 탈출 가능(`true`) 처리한다.
- **스택 슬롯 유효 수명 검사(루프 내 스택 슬롯 재사용 방지):**
  - CFG에서 자기 자신으로 재도달 가능한 할당 지점 `S: dst = StructInit/ListInit(...)`(루프/사이클 내 할당)을 식별하고, `S`의 실행 직전 시점(`live_in` at `S`)에 `dst`와 같은 copy/alias/부모 컨테이너 그룹에 속한 바인딩이 살아 있으면(이전 반복의 스택 객체 참조가 슬롯 재사용 이후까지 유지될 수 있으면) 해당 할당을 `escaped`로 표시해 스택 승격을 금지한다.
- **설계 문서([stack-promotion.md](../../design/memory/stack-promotion.md)) 갱신:**
  - 강화된 스택 슬롯 유효 수명 불변 조건과 `Borrowed`/비탈출 분리, 고정점 파라미터 탈출 요약 알고리즘을 반영한다.
- **재발 방지 회귀 테스트 매트릭스 및 백엔드·성능 검증:**
  - MIR 단위 테스트([escape_analysis_tests.rs](../../../crates/avocet-mir/tests/escape_analysis_tests.rs)), E2E 실행 테스트(Cranelift JIT `AVOCET_STRICT_ALLOC_AUDIT=1`, Debug AOT, LLVM Release, 지원 범위 내 WASM), `C:\avocet\gui` `examples\m7` 검증, 기존 스택 승격 성능 비교.

### 제외

- 교차 모듈 요약의 `.clif-pack`·패키지 메타데이터 직렬화 및 인터모듈 스택 승격 최적화(별도 후속 최적화 과제).
- 반환값에 한정된 정밀 별칭 분석(후속 성능 최적화 과제로 분리).
- Perceus `ParamOwnership::Borrowed` 호출 규약 변경 및 사용자 수준 라이프타임 문법 도입.
- `C:\avocet\gui` 측 코드의 임시 우회 수정.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.ko.md)의 값 의미론(MVS) 및 메모리 안전성 보장.
- 설계 또는 ADR:
  - [탈출 분석과 스택 승격 (DESIGN-MEM-005)](../../design/memory/stack-promotion.md) — 본 Hotfix에서 스택 슬롯 유효 수명 불변 조건과 본문 기반 파라미터 탈출 요약 규칙을 함께 갱신한다.
  - [Perceus 참조 카운팅 (DESIGN-MEM-002)](../../design/memory/perceus.md) — `ParamOwnership::Borrowed` 호출 규약의 정의.
  - [MIR 검사와 최적화 파이프라인 (DESIGN-MIR-001)](../../design/mir/optimization-pipeline.md) — 패스 순서(`perceus` → `fbip` → `promote` → `escape` → `uniqueness`).
  - [지연 해제 (DESIGN-MEM-003)](../../design/memory/deferred-drop.md) — `Scene.commands`의 `DrawCommand` 해제 경로.
  - [백엔드 일치 기준](../../quality/backend-parity.md).
- 기존 회귀 테스트·사례:
  - [`escape_analysis_tests.rs`](../../../crates/avocet-mir/tests/escape_analysis_tests.rs)와 [`escape_analysis_stack_promotion.avo`](../../../tests/ui/pass/escape_analysis_stack_promotion.avo).
  - [`mvs_copy_on_write_tests.rs`](../../../crates/avocet-mir/tests/mvs_copy_on_write_tests.rs).
  - [`language_mvs_value_semantics_e2e.rs`](../../../crates/avocet-cli/tests/language_mvs_value_semantics_e2e.rs).

## 수정 계획

1. [x] [DESIGN-MEM-005](../../design/memory/stack-promotion.md)에 강화된 스택 슬롯 유효 수명 불변 조건, `Borrowed` 호출 규약과 비탈출의 분리, 고정점 파라미터 탈출 요약 알고리즘을 반영한다.
2. [x] `crates/avocet-mir/tests/escape_analysis_tests.rs`에 다음 회귀 매트릭스를 추가해 수정 전 실패를 확인한다:
   - `mut` 매개변수 리스트/필드 저장(`StructInit`·`ListInit`), `MirInst::Eval` 및 스칼라 반환과 동시 발생하는 비반환 탈출.
   - 반환값을 통한 직접·간접 참조 탈출.
   - 다단계 호출, 재귀 및 상호 재귀 함수(탈출하는 경우 vs 순수 읽기).
   - 중첩 구조체·복사본·필드/원소 별칭 경유 탈출.
   - 클로저·비동기 작업을 통한 파라미터 탈출.
   - 함수 반환 전 루프 내 스택 슬롯 재사용(`prev = cur` 및 루프 누적)에 의한 데이터 오염 방지.
   - 동명 메서드의 정의 및 등록 순서 독립성(A·B 순서 및 B·A 순서 모두 동일 결과).
   - 순수 읽기 함수(`manhattan`, `rect_width` 및 다단계 순수 읽기)의 스택 승격 및 0 RC 유지.
3. [x] `crates/avocet-mir/src/escape.rs`에 고정점 파라미터 탈출 요약, 전이적 별칭 추적, 수신자 타입 기반 메서드 식별(순서 독립), 루프 내 스택 슬롯 재사용 검사를 구현한다.
4. [x] MIR 단위 테스트·스냅샷과 Cranelift JIT(`AVOCET_STRICT_ALLOC_AUDIT=1`), Debug AOT, LLVM Release(`AVOCET_TEST_REQUIRE_LLVM=1`), 지원 범위 내 WASM E2E 실행 테스트를 검증하고 기존 스택 승격 관련 성능/RC 통계를 비교한다.
5. [x] 새 `avocet` 릴리스 바이너리를 빌드한 뒤 `C:\avocet\gui`의 `examples\m7`을 클린 빌드해 `m7_widgets_anim.exe --smoke` 17개 항목 통과를 확인하고, 이 계획과 검증 결과(환경 제약으로 미실행한 Linux ASAN/LSan 범위 포함)를 기록한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원인 특정 | `m7_widgets_anim.exe --smoke` 디버거 캡처 + 최소 재현 `avocet emit-mlir`/`avocet run` | `DrawCommand.FillRect.rect` 스택 주소 확인 및 `escape.rs` 오판 특정 | 통과 |
| 탈출 분석·MIR 단위 회귀 | `cargo test -p avocet-mir --test escape_analysis_tests --test mvs_copy_on_write_tests` (7/7, 13/13) | 탈출 가능·재귀·클로저/비동기·`Eval`+스칼라·반환 참조·루프 슬롯 재사용·동명 메서드(순서 독립) 모두 잘못된 스택 승격 0건; 순수 읽기(`manhattan`, `rect_width`) 스택 승격·0 RC 유지 | 통과 |
| 메모리 안전성·데이터 정확성·백엔드 일치 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test mvs_value_semantics_e2e` (8/8, `escape_borrowed_call_args.avo` 포함: JIT `AVOCET_STRICT_ALLOC_AUDIT=1`, Debug AOT, LLVM Release, `wasm32-wasip2` Node.js v24.22.3) | UAR·UAF·잘못된 해제·누수·값 오염 0건, 4개 실행 경로 출력 일치 | 통과 |
| Linux ASAN·LSan 검증 | Linux 환경 ASAN/LSan(가능 시 UAR 계측) | Windows 워크스페이스 환경 제약으로 미실행(대신 Windows Debug Heap 아래 `m7_widgets_anim.exe --smoke` 예외 0건 + JIT `AVOCET_STRICT_ALLOC_AUDIT=1` 검증; Linux CI에서 ASAN/LSan 추가 확인 필요) | 미실행(환경 제약) |
| 실제 GUI 검증 (`m7`) | `C:\avocet\gui`에서 Debug·Release(`1124/1145` LLVM 함수) 클린 빌드 후 `m7_widgets_anim.exe --smoke` 및 Windows Debug Heap 디버거 실행 | `smoke` 17개 항목 Debug·Release 모두 통과, Windows Debug Heap 예외 0건(`0x00000000`). 대화형 `Data (100k)` 탭 수동 마우스 클릭은 사용자 UI 확인 대상 | 통과(자동화) |
| 성능 회귀 확인 | `escape_analysis_stack_promotion.avo` 스냅샷(스택 승격 5건·0 RC 유지), `m7_widgets_anim.exe --bench`(Debug `avg_frame_ms=7.57ms`, Release `avg_frame_ms=7.50ms`, 120프레임 무오류 완주) | 순수 읽기 스택 승격·0 RC 유지; `gpu_scale_add_mlir`는 GPU/병렬 경계(`std.par.zip_map`) 리스트가 안전하게 `alloc_list`+`drop`으로 전환됨(커널 PTX/NVVM/SPIR-V/MSL 무변경) | 통과 |
| 전체 관련 회귀 | `cargo test -p avocet-mir`; `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-codegen-mlir`; `cargo test -p avocet-cli --test mvs_value_semantics_e2e` | 기존 소유권·COW·백엔드 회귀 모두 통과 | 통과 |
| 포맷·린트·문서 검사 | `rustfmt --edition 2024 --check ...`, `cargo clippy -p avocet-mir --tests -- -D warnings`, `.venv\Scripts\python.exe tools/check-docs.py`, `git diff --check` | 포맷·경고·링크·문서·공백 오류 0건 | 통과 |

## 위험과 복구

- **회귀 가능성이 있는 영역:**
  - 보수적 반환 탈출 정책으로 인해, 지역 레코드를 생성자 헬퍼에 넘겨 새 레코드로 돌려받은 뒤 함수 안에서만 쓰고 버리는 패턴은 이번 Hotfix에서 힙 할당으로 전환될 수 있다. 이는 건전성을 우선하는 의도된 선택이며, 성능 영향이 확인되면 별도 후속 최적화로 정밀 분석을 도입한다.
  - 루프 내 스택 슬롯 재사용 검사가 매 반복 안에서 생성·소비되고 다음 반복까지 살아남지 않는 정상적인 임시 객체까지 과도하게 힙으로 내리지 않도록 `S` 직전의 `live_in` 생존 집합을 정확히 계산해야 한다.
  - `gui` 예제 재검증 시 기존 `target/debug/cranelift-objects/*.clif-pack` 캐시가 구버전 컴파일 결과를 재사용하지 않도록 클린 빌드 또는 캐시 갱신을 확인해야 한다.
- **실패 시 복구:** 변경이 [escape.rs](../../../crates/avocet-mir/src/escape.rs), 테스트, 문서에 국한되므로 회귀 발견 시 단일 커밋으로 안전하게 되돌릴 수 있다.

## 결과

### 실제 변경 파일

- [`crates/avocet-mir/src/escape.rs`](../../../crates/avocet-mir/src/escape.rs): `CalleeTable`(수신자 타입 기반 순서 독립 메서드 해소), 고정점 함수 간 파라미터 탈출 요약(`compute_param_escape_summaries`·`param_may_escape_in_body`), 루프 내 스택 슬롯 재사용 검사(`keep_loop_slot_reused_values_on_heap`), `imported_structs`를 포함한 필드 타입 조회 구현.
- [`crates/avocet-mir/tests/escape_analysis_tests.rs`](../../../crates/avocet-mir/tests/escape_analysis_tests.rs): `mut` 매개변수(`StructInit`/`ListInit`), `Eval`+스칼라 반환, 다단계·재귀·상호 재귀, 반환 참조, 클로저·비동기, 루프 스택 슬롯 재사용, 동명 메서드 순서 독립성 회귀 테스트 6종 추가.
- [`tests/ui/pass/escape_borrowed_call_args.avo`](../../../tests/ui/pass/escape_borrowed_call_args.avo) 및 [`crates/avocet-cli/tests/mvs_value_semantics_e2e.rs`](../../../crates/avocet-cli/tests/language_mvs_value_semantics_e2e.rs): JIT 엄격 할당 감사(`AVOCET_STRICT_ALLOC_AUDIT=1`), Debug AOT, LLVM Release, WebAssembly(`wasm32-wasip2`, Node.js v24.22.3) 4개 경로의 E2E 회귀 테스트 추가.
- [`tests/ui/snapshots/gpu_scale_add_mlir.snap`](../../../tests/ui/snapshots/gpu_scale_add_mlir.snap): `scale_add`가 `std.par.zip_map` GPU/병렬 경계로 넘기는 입력 리스트가 `avocet.stack_list` 대신 `avocet.alloc_list` + `avocet.drop`으로 내려가도록 스냅샷 갱신(생성된 GPU 커널 PTX/NVVM/SPIR-V/MSL은 변경 없음).
- [`docs/design/memory/stack-promotion.md`](../../design/memory/stack-promotion.md): 강화된 스택 슬롯 유효 수명 불변 조건과 본문 기반 고정점 파라미터 탈출 요약 반영.

### 남은 제한 및 미검증 범위

- Linux ASAN/LSan(Use-After-Return 계측 포함)은 현재 Windows 환경에서 실행하지 못해 Linux CI에서 추가 확인이 필요하다.
- `C:\avocet\gui`의 `examples\m7`은 Debug(Windows Debug Heap 디버거 포함) 및 LLVM Release 모두에서 `--smoke` 17개 항목과 `--bench` 120프레임 메모리 무오류 실행을 확인했으며, 대화형 창에서의 수동 `Data (100k)` 탭 마우스 클릭은 사용자 측 UI 확인이 남아 있다.
- `tests/ui/pass/escape_borrowed_call_args.avo`는 네이티브 CFG가 아직 사용자 정의 `impl` 메서드 호출(`.touch`)을 지원하지 않아 자유 함수 기반으로 E2E를 검증했고, 동명 `impl` 메서드의 순서 독립성은 `escape_analysis_tests.rs`의 MIR 단위 테스트로 검증했다.

### 핵심 결론

**단순히 `fn(...)`과 `Option<Struct>` / `Option<str>`이 같은 본문에 함께 나타난다고 무조건 `E4017`로 차단되지는 않습니다.**

- 본문에 `fn(...)`이 등장하면 `jit_values::requires_native(cfg)`([jit_values.rs](file:///d:/dev/avocet/crates/avocet-codegen-cranelift/src/jit_values.rs#L94-L139))가 `true`가 되어 **트리 방출기 폴백(tree fallback)이 금지**되고, 해당 본문 전체가 네이티브 소유권 CFG 경로(`cfg_body_supported`)를 통과해야 합니다([jit_project.rs](file:///d:/dev/avocet/crates/avocet-codegen-cranelift/src/jit_project.rs#L183-L190)).
- 따라서 `fn(...)`이 없을 때는 트리 방출기로 조용히 통과하던 **네이티브 CFG 미지원 `Option<Struct>` / `Option<str>` 조합**이 `fn(...)`과 같은 본문에 함께 놓일 때 `E4017`로 차단됩니다.
- (참고) v0.1.1(`target/release/avocet.exe`)에서는 `check`가 `E4017`을 내고 `build`는 `AOT build failed: ... needs the native ownership path`를 출력했으며, 현재 HEAD(`target/debug/avocet.exe`, COR-3 반영)에서는 `build`도 `check`와 동일하게 `E4017`을 출력합니다.

---

### 테스트 결과 요약 (`tests/option_test`)

#### 1. `avocet build` + 실행 통과 (E4017 없음)
| 파일 | 확인 내용 | 실행 결과 |
| --- | --- | --- |
| [option_struct_local.avo](file:///d:/dev/avocet/tests/option_test/option_struct_local.avo) | `fn(...)` + 로컬 `Option<Item>` (`match`, `??`, `fn(bool) -> Option<Item>`) | `11, 1, 11, 1, 10, -1` |
| [option_str_local.avo](file:///d:/dev/avocet/tests/option_test/option_str_local.avo) | `fn(...)` + 로컬 `Option<str>` (`match`, `??`, `fn(bool) -> Option<str>`) | `[hello], [none], [hello], [default], hello, empty` |
| [option_str_field.avo](file:///d:/dev/avocet/tests/option_test/option_str_field.avo) | `fn(...)` + `struct State { status: Option<str> }` + `App { update: fn(State, i64) -> State }` | `5:ready` |
| [option_methods.avo](file:///d:/dev/avocet/tests/option_test/option_methods.avo) | `fn(...)` + `Option<Item>` / `Option<str>`의 `.unwrap_or(...)`, `.map(...)` | `5, 3, 5, 3` |
| [sample1.avo](file:///d:/dev/avocet/tests/option_test/sample1.avo) | (기존 파일) `fn(i64) -> i64` + 로컬 `Option<str>` `match` | `Avocet, 20` |
| [option_no_fn_contrast.avo](file:///d:/dev/avocet/tests/option_test/option_no_fn_contrast.avo) | **대조군**: `fn(...)` **없이** `State { selected: Option<Item>, status: Option<str> }` + `s.status = none` | `11` (트리 방출기 폴백으로 통과) |

그 외 [option_edge_cases.avo](file:///d:/dev/avocet/tests/option_test/option_edge_cases.avo), [option_more_cases.avo](file:///d:/dev/avocet/tests/option_test/option_more_cases.avo), [option_capture_and_containers.avo](file:///d:/dev/avocet/tests/option_test/option_capture_and_containers.avo) 내에서도 다음 함수들은 에러 없이 통과했습니다.
- `Option<str>` 클로저 캡처, `[Option<str>]`, `(Option<str>, i64)`, `enum StrMsg { SetStatus(Option<str>) }`, `StrBox { status: none }` 초기화, `b.status = Some(...)` 대입, `== Some("hi")` 구조적 동등성, 제네릭 `GenericApp<StrState, str>`
- 로컬 `mut Option<Item>` / `mut Option<str>` 재대입, `?` 연산자, `== none`, 자기 재귀 `struct Node { next: Option<Node> }`, `fn(Option<Item>) -> i64` / `fn(Option<str>) -> i64`

---

#### 2. `E4017`로 차단되는 정확한 조합과 원인

1. **비재귀 `Option<Struct>`를 다른 struct의 필드로 포함** — [option_struct_field.avo](file:///d:/dev/avocet/tests/option_test/option_struct_field.avo)
   - 진단: `error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the binding 'app' of type 'App' in this body yet.`
   - 원인: `native_record`([jit_ownership.rs](file:///d:/dev/avocet/crates/avocet-codegen-cranelift/src/jit_ownership.rs#L3078-L3095))가 struct 필드로 `Option<i64>`, `Option<str>`, 자기 재귀 `Option<Self>`만 허용하고 비재귀 `Option<OtherStruct>`는 허용하지 않음. (`gui.App`처럼 `State`에 `Option<Struct>` 필드가 있고 `update: fn(...)`과 함께 쓰일 때 바로 해당)

2. **`Option<Struct>`의 클로저 캡처, 리스트(`[Option<Struct>]`), 튜플(`(Option<Struct>, ...)`)** — [option_capture_and_containers.avo](file:///d:/dev/avocet/tests/option_test/option_capture_and_containers.avo)
   - 진단: `this lambda`, `the binding 'xs' of type '[Item?]'`, `the binding 'pair' of type '(Item?, i64)'` 각각 `E4017`
   - 원인: `tagged_variants`([jit_ownership.rs](file:///d:/dev/avocet/crates/avocet-codegen-cranelift/src/jit_ownership.rs#L3618-L3623))가 `Ty::Optional(Payload::Record(_))`에 `None`을 반환해 `released_capture`, `boxed_elem`, `native_tuple`에서 모두 제외됨. (`Option<str>`는 모두 통과)

3. **`Option<Struct>`를 페이로드로 갖는 `enum`** — [option_edge_cases.avo](file:///d:/dev/avocet/tests/option_test/option_edge_cases.avo#L73-L81)
   - 진단: `error[E4017]: ... does not support a parameter of type 'ItemMsg' in this body yet.`
   - 원인: `payload_kind`([jit_ownership.rs](file:///d:/dev/avocet/crates/avocet-codegen-cranelift/src/jit_ownership.rs#L3579-L3613))가 `Option<str>`만 처리하고 `Option<Record>`는 미지원.

4. **`Option<str>` struct 필드에 `none` 직접 대입 (`b.status = none`)** — [option_edge_cases.avo](file:///d:/dev/avocet/tests/option_test/option_edge_cases.avo#L33-L39)
   - 진단: `error[E4017]: ... does not support this operation producing 'str?' in this body yet.`
   - 원인: `MirPlace::Field` 대입 검사([jit_ownership.rs](file:///d:/dev/avocet/crates/avocet-codegen-cranelift/src/jit_ownership.rs#L1442-L1468))가 `MirOperand::ConstNone`을 허용하지 않고 `operand_ty(ConstNone)`도 `None`을 반환함. (`StrBox { status: none }` 초기화나 `b.status = Some(...)`는 통과)

5. **맵 값으로 `Option<str>` 또는 `Option<Struct>` 사용 (`{str: Option<str>}`, `{str: Option<Item>}`)** — [option_more_cases.avo](file:///d:/dev/avocet/tests/option_test/option_more_cases.avo#L83-L93)
   - 진단: `the binding 'm' of type '{str: str?}'`, `the binding 'm' of type '{str: Item?}'` 각각 `E4017`
   - 원인: `jit_values::value_kind`([jit_values.rs](file:///d:/dev/avocet/crates/avocet-codegen-cranelift/src/jit_values.rs#L11-L27))가 `Ty::Optional(_)`을 맵 값으로 지원하지 않음.

원하시면 위 미지원 케이스들(특히 비재귀 `Option<Struct>` struct 필드 및 `b.status = none` 필드 대입 등)을 네이티브 CFG 경로에서 지원하도록 구현하는 작업까지 이어서 진행할 수 있습니다.
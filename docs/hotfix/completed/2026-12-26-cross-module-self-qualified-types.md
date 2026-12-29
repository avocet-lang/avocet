# Hotfix: 교차 모듈 제네릭 특수화에서 자기 모듈 정규화 타입 누락(`E4017`)

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

다른 모듈의 타입을 타입 인자로 넘겨 제네릭 함수를 호출할 때, 그 타입 인자가 **전이적으로 제네릭 함수를 정의한 모듈 자신의 타입**을 필드로 포함하면 `avocet check`, `avocet build`, `avocet run`이 `E4017`로 실패한다.

`C:\avocet\gui`에서 `avocet run examples\m4` 및 `avocet check examples\m4`를 실행하면 다음 3건의 오류가 발생한다.

```text
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the call 'gui.event.run$m4__showcase_2eDemo' in this body yet.
  --> C:/avocet/gui/examples/m4/src/main.avo:127:18
   | let result = event.run<Demo>(Demo { id: id, state: initial, runtime: runtime })
   = not supported by native code generation
  --> C:/avocet/gui/examples/m4/src/main.avo:122:4
   = in this body
  help (p1, auto=false): Review the unsupported operation
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the call 'run' in this body yet.
  --> C:/avocet/gui/examples/m4/src/main.avo:245:9
   | run()
   = not supported by native code generation
  --> C:/avocet/gui/examples/m4/src/main.avo:240:8
   = in this body
  help (p1, auto=false): Review the unsupported operation
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support a return value of type 'Result<m4_showcase.Demo, gui.error.GuiError>' (gui.event.Key: missing concrete record or enum definition) in this body yet.
  --> C:/avocet/gui/src/event.avo:259:8
   | pub fn run<S: Handler>(handler: S) -> Result<S, error.GuiError> {
  help (p1, auto=false): Review the unsupported operation
summary: 3 error(s), 0 warning(s), 0 auto-fixable
```

세 번째 진단이 최초 원인이다. `gui.event` 모듈 안에서 특수화된 `gui.event.run$m4__showcase_2eDemo`의 반환 타입을 검사하면서, 정작 **`gui.event` 모듈 자신이 정의한 `Key` 열거형**을 `gui.event.Key: missing concrete record or enum definition`으로 찾지 못해 거부한다. 앞의 두 `E4017`은 `gui.event.run$m4__showcase_2eDemo`가 네이티브 선택에서 탈락한 데 따른 호출자 전파 진단이다.

### 기대 동작

다른 모듈의 제네릭 함수를 호출할 때 타입 인자가 전이적으로 제네릭 정의 모듈의 로컬 타입(구조체 또는 열거형)을 포함하더라도, MIR 패스·`ReleasePlanner`·`ValueLayouts`·Cranelift·LLVM Release가 해당 타입 정의를 정확히 찾아 `check`, `test`, `build`, `run`이 `E4017` 없이 통과하고 일관되게 실행되어야 한다.

### 재현

#### 실제 재현 (`C:\avocet\gui`)

```sh
cd C:\avocet\gui
avocet check examples\m4
avocet run examples\m4
```

Windows x86_64의 Avocet 0.1.6 개발 빌드에서 두 명령 모두 위 3건의 `E4017`을 보고하고 종료 코드 1로 끝난다.

#### 최소 독립 재현 (3모듈, 외부 라이브러리 불필요)

모듈 `a`가 열거형 `Key`와 제네릭 함수 `pass<T>`를 정의하고, 모듈 `b`가 `a.Key`를 필드로 갖는 구조체 `Holder`를 정의하며, `main`이 `b.Holder`를 품은 `Demo`로 `a.pass<Demo>`를 호출한다.

```avocet
// a.avo
pub enum Key {
    A
    Unknown(i64)
}

pub fn pass<T>(value: T) -> Result<T, i64> {
    return Ok(value)
}
```

```avocet
// b.avo
use a

pub struct Holder {
    pub key: a.Key
}
```

```avocet
// main.avo
use a
use b

struct Demo {
    holder: b.Holder
}

pub fn main() {
    let demo = Demo { holder: b.Holder { key: a.Key.Unknown(7) } }
    match a.pass<Demo>(demo) {
        Ok(out) => {
            match out.holder.key {
                a.Key.Unknown(code) => { println(code) }
                _ => { println(0) }
            }
        }
        Err(_) => { println(-1) }
    }
}
```

*(위 최소 재현의 실제 컴파일 실행은 수정 단계의 첫 회귀 테스트로 검증한다.)*

## 영향과 원인

- **영향받는 사용자·기능·타깃:** 교차 모듈 제네릭 함수·메서드를 사용하는 모든 멀티 모듈 프로젝트와 작업 공간(`check`, `test`, `build`, `run`, Debug Cranelift 및 Release LLVM 공통). 특히 라이브러리 하위 모듈(`gui.event`)의 제네릭 함수에 상위 모듈(`gui`, `gui.ui`)의 상태를 포함한 사용자 타입(`m4_showcase.Demo`)을 넘기는 콜백/핸들러 패턴 전체가 차단된다.
- **원인 판단:**
  1. **자기 모듈 정규화 이름의 비대칭 표현:** `gui.event` 모듈의 자체 타입 테이블(`mir.structs`, `mir.enums`)은 로컬 타입을 비정규화 이름(`"Key"`, `"Modifiers"`, `"Event"`)으로 보관한다. 반면 `gui.event`를 가져다 쓰는 다른 모듈(`gui`, `gui.ui` 등)의 구조체 필드와 열거형 페이로드는 해당 타입을 정규화 이름(`"gui.event.Key"`)으로 기록한다.
  2. **`project_types::foreign_types`의 누락:** [project_types.rs](../../../crates/avocet-mir/src/project_types.rs#L69-L113)의 `foreign_types(own, modules)`는 `idx == own`인 자기 모듈을 건너뛰고(`if idx == own { continue; }`), 다른 모듈(`idx != own`)의 구조체·열거형을 복사하면서 `qualify_ty`로 각 타 모듈의 로컬 타입만 정규화한다. 이때 타 모듈의 필드 안에 이미 들어 있던 **자기 모듈의 정규화 타입 이름(`"gui.event.Key"`)**은 자기 모듈의 로컬 이름(`"Key"`)으로 되돌리지 않는다.
  3. **`ReleasePlanner`·`ValueLayouts`·백엔드 조회 실패:** [jit_project::project_types](../../../crates/avocet-codegen-cranelift/src/support/project.rs#L482-L500)(Cranelift `check`/JIT 및 [aot.rs](../../../crates/avocet-codegen-cranelift/src/aot.rs#L728) Debug AOT)와 [prepare_native_release_module](../../../crates/avocet-codegen-mlir/src/native_release.rs#L290-L330)(LLVM Release)는 모두 `project_types::foreign_types` 결과를 자기 모듈의 비정규화 `structs`/`enums`와 합쳐 `ReleasePlanner::from_defs`와 `ValueLayouts::new`를 만든다. 따라서 `gui.event` 안에는 `"Key"`만 있고 `"gui.event.Key"` 정의는 없으므로, [release_plan.rs](../../../crates/avocet-mir/src/release_plan.rs#L493-L497)가 `m4_showcase.Demo` → `gui.Runtime<m4_showcase.Message>` → … → `gui.event.Key`를 추적하다 `missing concrete record or enum definition`을 반환한다.
  4. **MIR 교차 모듈 수집의 동일 누락:** [CrossModuleGenerics::collect_foreign_types](../../../crates/avocet-mir/src/cross_module.rs#L138-L183) 역시 `to_module_view`를 최상위 `type_args`에만 적용하고, `foreign_structs`/`foreign_enums` 내부 필드·페이로드의 `"{self.module}.<Local>"` 참조는 로컬 이름으로 정규화하지 않으며 `if module == self.module { continue; }`로 건너뛴다. 이 때문에 MIR 단계(`perceus`, `uniqueness`, `escape`, `monomorph`, `value_eq_glue`)에서도 같은 불일치가 잠복한다.
  5. **구현 중 확인된 연쇄 원인 — 트레이트 구현 메서드의 FBIP `Owned` 승격:** 위 정규화 누락을 해결한 직후 `examples\m4`와 `examples\m6`의 `gui.event.run$...`에서 `Demo::handle` 호출이 `E4017`로 드러났다. `impl event.Handler for Demo { fn handle(self, ...) }`가 본문 안에서 새 `Demo`를 생성해 [perceus.rs](../../../crates/avocet-mir/src/perceus.rs#L80-L89)의 FBIP 승격이 `self`를 `Owned`로 바꾼 반면, 트레이트 정의 모듈(`gui.event`)은 의존성 순서상 하위 모듈보다 먼저 하강되어 `Borrowed` 호출 규약을 가정했기 때문에 `can_call_native_import`가 소유권 불일치로 호출을 거부했다. 교차 모듈 제네릭 인스턴스와 마찬가지로 트레이트 구현 메서드(`imp.trait_name.is_some()`)도 균일한 `Borrowed` 호출 규약을 유지해야 한다.
- **근거:**
  - `C:\avocet\gui`의 `avocet check examples\m4` 진단(`gui.event.Key: missing concrete record or enum definition`, `event.avo:259:8`).
  - [crates/avocet-mir/src/release_plan.rs](../../../crates/avocet-mir/src/release_plan.rs#L455-L497)의 열거형/구조체 이름 조회.
  - [crates/avocet-mir/src/project_types.rs](../../../crates/avocet-mir/src/project_types.rs#L69-L113)의 `foreign_types`.
  - [crates/avocet-mir/src/cross_module.rs](../../../crates/avocet-mir/src/cross_module.rs#L138-L212)의 `collect_foreign_types`와 `to_module_view`.
  - [crates/avocet-codegen-cranelift/src/support/project.rs](../../../crates/avocet-codegen-cranelift/src/support/project.rs#L482-L500)와 [crates/avocet-codegen-mlir/src/native_release.rs](../../../crates/avocet-codegen-mlir/src/native_release.rs#L290-L330).
- **명세상 제한인지 구현 결함인지:** 명세상 제한이 아닌 **교차 모듈 타입 이름 정규화 구현 결함**이다.

## 범위

### 포함

- [project_types.rs](../../../crates/avocet-mir/src/project_types.rs)의 `foreign_types(own, modules)`가 생성하는 외래 구조체·열거형의 필드·페이로드(및 제네릭 타입 인자, 중첩 `List`/`Optional`/`Map`/`Tuple`/`Result`/`Fn`) 안에서 `own` 모듈의 로컬 타입을 가리키는 `"{own_module}.<Local>"` 이름을 로컬 이름 `"<Local>"`로 정규화.
- [cross_module.rs](../../../crates/avocet-mir/src/cross_module.rs)의 `collect_foreign_types`에서도 외래 구조체·열거형 필드·페이로드에 동일한 자기 모듈 뷰(`to_module_view`)를 적용해 MIR 패스(`perceus`, `uniqueness`, `escape`, `monomorph`, `value_eq_glue`)와 백엔드 타입 뷰를 일치시킴.
- `specialize_cfg_records`([jit_ownership.rs](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs#L465-L635)) 및 [native_release.rs](../../../crates/avocet-codegen-mlir/src/native_release.rs)에서 치환 후 생성되는 구체 제네릭 인스턴스 이름·필드에서도 자기 모듈 타입이 일관되게 해석되는지 점검.
- 자기 모듈 타입이 **구조체**인 경우, **열거형**(단위·페이로드·제네릭)인 경우, **제네릭 컨테이너**(`Runtime<M>`, `[T]`, `T?`, `{K: V}`, `Result<T, E>`)를 거쳐 순환 없이 되돌아오는 경우, 그리고 `m4`와 같은 트레이트 바운드 제네릭 함수(`fn run<S: Handler>`)의 회귀 테스트 추가.
- Cranelift JIT·Debug AOT 및 실제 LLVM Release 백엔드 일치와 `AVOCET_STRICT_ALLOC_AUDIT=1` 검증.

### 제외

- 공개 언어 문법, 모듈 가시성 규칙, 타입 시스템 의미론 변경.
- 자기 모듈 정의를 정규화 이름으로 중복 복제하는 우회책(단일 타입에 두 이름이 생기면 `ReleasePlanner` 노드·`ValueLayouts`·제네릭 특수화·동등 비교 함수가 중복되거나 불일치할 위험이 있음).
- `C:\avocet\gui` 측 소스의 우회 수정.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.ko.md)의 모듈·제네릭·트레이트 규칙.
- 설계: [값 배치](../../design/memory/value-layout.md), [범용 Map 값 저장 및 ReleasePlan](../../design/memory/generic-map-value-storage.md), [MIR 최적화 파이프라인](../../design/mir/optimization-pipeline.md), [백엔드 일치 기준](../../quality/backend-parity.md).
- 기존 관련 코드·회귀: [crates/avocet-mir/src/cross_module.rs](../../../crates/avocet-mir/src/cross_module.rs), [crates/avocet-mir/src/project_types.rs](../../../crates/avocet-mir/src/project_types.rs), [crates/avocet-cli/tests/map_matrix_e2e.rs](../../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs)의 멀티 패키지 테스트.

## 수정 계획

1. [x] 위 3모듈 최소 재현(구조체·열거형·제네릭 래퍼·트레이트 바운드 제네릭 함수 포함)으로 실패 회귀 테스트를 추가해 `missing concrete record or enum definition` `E4017`을 재현한다.
2. [x] `project_types::foreign_types`에서 외래 구조체·열거형의 필드와 열거형 페이로드 타입을 `own` 모듈 뷰로 정규화(`"{own_module}.<Local>"` → `"<Local>"`)하도록 수정한다. (불변식 `HirExpr` 내부 타입 참조가 있는지도 함께 점검한다.)
3. [x] `CrossModuleGenerics::collect_foreign_types`에서도 외래 구조체·열거형 필드·페이로드에 동일한 자기 모듈 뷰 정규화를 적용해 MIR 패스와 백엔드 간 타입 이름 일관성을 확보한다.
4. [x] `jit_project`, `aot.rs`, `jit_ownership::specialize_cfg_records`, `avocet-codegen-mlir`의 `prepare_native_release_module`이 수정된 단일 정규 뷰를 일관되게 소비하는지 검증한다. (`jit_project::foreign_methods`의 대상 타입·반환 타입에도 동일한 자기 모듈 뷰 정규화를 적용하고, 트레이트 구현 메서드가 `Borrowed` 호출 규약을 유지하도록 `perceus.rs`를 보완했다.)
5. [x] 최소 회귀 테스트(JIT `AVOCET_STRICT_ALLOC_AUDIT=1`, Debug AOT, 실제 LLVM Release)와 `C:\avocet\gui`의 `avocet check examples\m4` / `avocet build examples\m4` (및 `examples\m6`, `--release`, `--smoke`) 및 기존 멀티 모듈·Map·제네릭 회귀 테스트를 실행하고 결과를 아래에 기록한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원인 특정 | `C:\avocet\gui`에서 `avocet check examples\m4`/`m6` 실행 및 `project_types.rs`·`cross_module.rs`·`release_plan.rs`·`perceus.rs` 추적 | 최초 거부 지점(`release_plan.rs:495`)과 자기 모듈 정규화 이름 누락 및 트레이트 구현 `Owned` 승격 연쇄 원인 특정 | 통과 |
| 최소 재현 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test pkg_workspace_e2e cross_module_generic_resolves_self_qualified_field_types` (열거형·구조체·동명 충돌·제네릭 컨테이너·`handle(self) -> Result<RunControl<Self>, i64>` 트레이트 제네릭) | 수정 전 `E4017` 실패, 수정 후 `check`·JIT(`AVOCET_STRICT_ALLOC_AUDIT=1`)·Debug·LLVM Release 모두 통과 및 출력(`130 137`) 일치 | 통과 |
| 실제 재현(`gui`) | `C:\avocet\gui`에서 `examples\m4`·`examples\m6`의 `check`, `build`, `build --release`, Debug/Release `--smoke` 실행 | `m4`·`m6` 모두 `0 errors, 0 warnings`, Debug 및 LLVM Release(`m4` 1084/1097, `m6` 1064/1079) 빌드 성공, `--smoke` 4건 모두 통과 | 통과 |
| 백엔드 일치 | Cranelift JIT·Debug AOT·실제 LLVM Release(`AVOCET_TEST_REQUIRE_LLVM=1`) | Release에서 해당 특수화 함수가 누락 정의 오류 없이 하강되고 Debug와 동일 결과 | 통과 |
| 관련 회귀 | `cargo test -p avocet-mir`; `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-codegen-mlir`; `cargo test -p avocet-cli --test map_matrix_e2e --test week97_llvm_pools_maps_e2e --test pkg_workspace_e2e` | `mir`·`cranelift`·`mlir`·`map_matrix_e2e`(21/21)·`week97_llvm_pools_maps_e2e`(55/55) 전부 통과; `pkg_workspace_e2e`는 14/16 통과(샌드박스 `git fetch` 차단 2건 제외) | 통과(샌드박스 2건 제외) |
| 포맷·문서 검사 | `rustfmt --edition 2024 --check ...`, `cargo clippy -p avocet-mir -p avocet-codegen-cranelift -- -D warnings`, `.venv\Scripts\python.exe tools/check-docs.py`, `git diff --check` | 포맷·경고·문서·공백 오류 없음 | 통과 |

## 위험과 복구

- **회귀 가능성이 있는 영역:**
  - 다른 모듈이 같은 짧은 이름의 타입을 가질 때 `own` 모듈의 로컬 타입과 충돌하지 않도록 반드시 `"{own_module}."` 접두사 + `own_local_types.contains(local)` 조건으로만 접두사를 제거해야 한다.
  - 제네릭 구조체/열거형의 `invariant` 식이나 `value_eq_glue`가 외래 타입의 필드 타입을 참조할 때 이름 표기가 일치해야 한다.
  - 교차 모듈 심볼 이름(`GenericInstance::export_name`)은 이미 `to_module_view`를 거친 `type_args`를 사용하므로 심볼 ABI 변경 없이 내부 필드·페이로드 정규화만 일관되게 맞춘다.
- **실패 시 복구:** `project_types::foreign_types`, `collect_foreign_types`, `jit_project::foreign_methods`, `perceus.rs`의 변경은 격리되어 있어 회귀 발견 시 단일 커밋으로 되돌릴 수 있다.

## 결과

### 실제 변경 파일

- [`crates/avocet-mir/src/project_types.rs`](../../../crates/avocet-mir/src/project_types.rs): `qualify_ty_for_module` 추가 및 `foreign_types`가 외래 구조체 필드와 열거형 variant 페이로드의 `"{own_module}.<Local>"` 참조를 `own` 모듈 로컬 이름(`"<Local>"`)으로 정규화하도록 수정.
- [`crates/avocet-mir/src/cross_module.rs`](../../../crates/avocet-mir/src/cross_module.rs): `CrossModuleGenerics::collect_foreign_types`에서 수집한 외래 구조체·열거형 필드와 페이로드에 `to_module_view`를 적용해 MIR 패스(`perceus`, `uniqueness`, `escape`, `monomorph`, `value_eq_glue`)와 백엔드 타입 뷰를 단일화.
- [`crates/avocet-codegen-cranelift/src/support/project.rs`](../../../crates/avocet-codegen-cranelift/src/support/project.rs): `foreign_methods`의 대상 타입 키와 반환 타입도 `qualify_ty_for_module`로 정규화.
- [`crates/avocet-mir/src/perceus.rs`](../../../crates/avocet-mir/src/perceus.rs): 트레이트 구현 메서드(`imp.trait_name.is_some()`)는 교차 모듈 제네릭 인스턴스와 동일하게 `Borrowed` 호출 규약을 유지(`imp.trait_name.is_none()`)하도록 수정해 `examples\m4`·`m6`의 `Demo::handle` 호출 `E4017` 연쇄 오류까지 함께 해소.
- [`crates/avocet-cli/tests/pkg_workspace_e2e.rs`](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs): 열거형·구조체·동명 충돌(`SameName`)·제네릭 컨테이너·값 소비형 트레이트 메서드(`fn handle(self, k: Key) -> Result<RunControl<Self>, i64>`)를 포괄하는 3모듈 회귀 테스트 `cross_module_generic_resolves_self_qualified_field_types` 추가.

### 남은 제한 및 미검증 범위

- `pkg_workspace_e2e`의 `git fetch`를 수행하는 2개 테스트(`pkg_update_branch_advances_lock_and_keeps_old_snapshot`, `shared_transitive_update_ref_conflict_keeps_old_lock`)는 샌드박스 환경의 Git fetch 제약으로 실패했으며 본 변경과 무관하다.

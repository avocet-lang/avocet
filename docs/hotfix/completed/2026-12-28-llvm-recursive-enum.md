# Hotfix: LLVM Release가 자신을 담는 enum을 거부함

상태: `completed` | 담당: `미정` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

## 문제

### 현재 동작

자신을 직접 또는 구조체를 거쳐 담는 `enum`의 값을 만들면 LLVM Release 빌드가 실패한다. `check`는 통과하고 Debug는 올바르게 실행된다.

### 기대 동작

`check`를 통과한 재귀 `enum`은 Debug와 LLVM Release에서 같은 결과를 낸다. 해제할 때 누수나 이중 해제가 없다.

### 재현

```avocet
pub enum Op { Leaf, Neg(Op) }

fn depth(n: Op) -> i64 {
    return match n { Op.Leaf => 1, Op.Neg(m) => 1 + depth(m) }
}

pub fn main() { println(depth(Op.Neg(Op.Leaf))) }
```

Release는 `operation 'avocet.enum_variant': main`으로 실패한다. 2026-12-28에 Windows x86-64에서 확인했다.

| 타입 | Debug | Release |
| --- | --- | --- |
| `enum Op { Leaf, Neg(Op) }` | 정상 | 실패 |
| `struct Node { op: Op, id: i64 }`, `enum Op { Leaf, Neg(Node) }` | 정상 | 실패 |
| `struct Node { op: Op, id: i64 }`, `enum Op { Leaf, Add([Node]) }` | 정상 | 실패 |
| 재귀하지 않는 `enum Op { Leaf, Neg(Node) }` | 정상 | 정상 |

## 영향과 원인

- 영향받는 사용자·기능·타깃: 네이티브 LLVM Release에서 식 트리나 계산 그래프를 `enum`으로 표현하는 프로그램.
- 원인 판단: [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)의 `native_enum_variant`는 해제 배치에 재귀 참조(`^`)가 있으면, 그 참조가 자신의 리스트(`B(^n)`)일 때만 값을 만든다. 나머지는 태그 없는 `avocet.enum_variant`가 되어 이후 단계에서 거부된다.
- 근거: 위 표와 소스. 해당 주석은 Cranelift도 이런 `enum`을 만들지 않는다고 설명하지만 Debug는 정상 실행된다. 주석이 현재 동작과 맞지 않는다. `0.1.6-w3`(`RFC-0025`)에서 Cranelift와 MLIR/LLVM이 공통 `ReleasePlan`으로 통일된 뒤에도 과거 Cranelift 제한을 따르던 `self_list_only` 가드만 남아 있었다.
- 명세상 제한인지 구현 결함인지: 구현 결함.
- 코드 확인 근거 (제한 해제 전 검증):
  - **공통 `ReleasePlan`** ([`release_plan.rs`](../../../crates/avocet-mir/src/release_plan.rs)): `Builder::visit`이 `classify` 전에 `(ty, id)`를 `self.ids`에 선등록하므로 직접 재귀(`Op -> Op`), 구조체를 거친 재귀(`Op -> Node -> Op`), 구조체 리스트를 거친 재귀(`Op -> [Node] -> Node -> Op`), 두 `enum`의 상호 재귀(`A -> B -> A`), 옵션(`Op?`)·튜플(`(Op, i64)` / `(Op, Op)`)·Map(`{K: Op}`)·제네릭 `enum`(`Chain<T>`) 모두 유한한 `ReleaseId` 그래프로 닫힌다(`Invariants R3`).
  - **LLVM 인코딩과 해제 함수** ([`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs) `encode_release_plan`, [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs) `parse_release`·`collect_release_defs`·`emit_release`·`release_scanner`·`release_sizer`):
    - 직접 재귀 `enum Op { Leaf, Neg(Op) }` → `E#0(8;|16;^0@8)`
    - 구조체를 거친 재귀 `struct Node { op: Op, id: i64 }`, `enum Op { Leaf, Neg(Node) }` → `E#0(8;|16;R#1(16;^0@0)@8)`
    - 구조체 리스트를 거친 재귀 `struct Node { op: Op, id: i64 }`, `enum Op { Leaf, Add([Node]) }` → `E#0(8;|16;B(R#1(16;^0@0))@8)`
    - 두 `enum`의 상호 재귀 `enum Expr { Lit(i64), Neg(Term) }`, `enum Term { One, Wrap(Expr) }` → `E#0(16;|16;E#1(8;|16;^0@8)@8)`
    - 기존 리스트 재귀 `enum Node<M> { Leaf(M), Column([Node<M>]) }` → `E#0(16;|16;B(^0)@8)` (변화 없음)
    - 옵션·튜플·Map을 거친 재귀 → `O#1(^0)`, `R#1(16;^0@0,^0@8)`, `H@8` (`ValueDescriptorV1::drop_at`가 `emit_drop_value`를 통해 `avocet_drop_deferred`를 호출)
    - `release_scanner`는 본문 생성 전에 `self.dtors`에 심볼을 등록하므로 자기 참조와 상호 재귀 스캐너가 무한 재귀 없이 서로의 심볼을 가리킨다. `release_sizer`는 `null` 포인터를 `8`로 안전하게 처리하고 태그별 상자 바이트 크기를 선택한다.
  - **지연 해제** ([`deferred.rs`](../../../runtime/avocet-rt/src/deferred.rs), [`collections.rs`](../../../runtime/avocet-rt/src/collections.rs), [`values.rs`](../../../runtime/avocet-rt/src/values.rs)): 최상위 해제는 `avocet_drop_deferred`로 `IS_DRAINING = true`를 세우고 `drain_pending` 반복문으로 처리한다. 스캐너 내부의 상자 자식은 `avocet_enqueue_deferred_child`로 작업 목록에 넣고, 리스트 자식은 `avocet_list_drop_boxed`·`avocet_list_drop_sized`·`avocet_list_drop_with_drop_at`가 원소를 작업 목록에 넣은 뒤 `avocet_drain_deferred`의 재진입 가드로 즉시 반환하며, Map 자식은 `avocet_map_drop_v1` → `drop_at` → `avocet_drop_deferred`가 `IS_DRAINING == true`를 보고 작업 목록에 넣으므로 깊이 100만 이상에서도 O(1) 스택으로 해제된다.
  - **생성·`match`·복사·쓰기 시 복사(COW)**: 단위 변형(`MirOperand::EnumVariant`)은 제네릭 `enum`에서 `Ty::I64`를 대입해 `release_layout`을 검증하고 8B 태그 상자를 만든다. 튜플·구조체 변형(`MirRvalue::Call`·`StructInit`)은 `expected_avo_ty`의 구체 타입 인자로 배치와 해제 계획을 검증한다. `match`는 `avocet.variant_tag`·`avocet.variant_field`로 공통 `ValueLayouts::enum_box_layout` 오프셋을 읽는다. 복사(`avocet_dup`)와 구조체·리스트·Map COW(`avocet_cow_record`, `avocet_cow_list`, `avocet_map_cow_owned_v1`) 및 교체 값 해제(`emit_value_drop`, `avocet.reuse_release`)도 모두 공통 `ReleasePlan`을 사용한다.
  - **지원하지 않는 형태와 진단**:
    - 다형 재귀(`enum Poly<T> { Nil, More(Poly<[T]>) }` 등 무한히 새 구체 타입을 만드는 형태): `ReleasePlanner::visit`가 깊이 128·노드 4096 상한에서 `UnsupportedRelease`를 반환하고, 네이티브 `check`·`build`가 소스 위치가 있는 `E4017`로 거부한다.
    - 스코프 한정 타입(`TaskScope`, `TaskHandle<T>`, `ffi.View<T>`, `ffi.PinGuard<T>`)을 담은 재귀 `enum`: 프런트엔드에서 소스 위치가 있는 `E2044`·`E6010`으로 거부하며 `ReleasePlanner`도 독립적으로 거부한다.
    - 지원하지 않는 Map 키(`{f64: Op}` 또는 `{Op: i64}`)를 담은 재귀 `enum`: `ReleasePlanner`가 `unsupported Map key type`으로 거부하고 네이티브 `check`·`build`가 소스 위치가 있는 `E4017`로 보고한다.
    - `task.spawn` 캡처 승격 대상에 재귀 `enum`을 넣는 경우: `jit_task::promotable`이 `ReleaseClass::Variant`를 보수적으로 거부해 소스 위치가 있는 `E4017`로 보고한다.
    - 클로저를 거친 깊은 재귀(`enum Op { Leaf, Thunk(fn() -> Op) }`): 유한 깊이 생성·해제는 동작하지만, 클로저 사슬 해제의 비재귀화는 별도 이슈([11j](../2026-12-27-closure-chain-release-recursion.md)) 범위다.

## 범위

### 포함

- 직접 재귀, 구조체를 거친 재귀, 구조체의 리스트를 거친 재귀, 두 `enum`의 상호 재귀.
- 생성, `match`, 복사, 쓰기 시 복사, 해제, 제네릭 `enum`, 옵션·튜플·Map을 거친 재귀.

### 제외

- 재귀 타입의 구조적 동등 비교와 WASM 지원.
- 재귀 `enum`의 메모리 배치 변경.

## 관련 계약과 설계

- 명세: 의미는 바꾸지 않는다.
- 설계: [해제 계획](../../design/memory/release-plan.md), [지연 해제](../../design/memory/deferred-drop.md), [LLVM](../../design/codegen/llvm.md)
- 기존 회귀 테스트·사례: [`llvm_values_and_traps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs), [`release_plan_tests.rs`](../../../crates/avocet-mir/tests/release_plan_tests.rs), [`llvm_noalias_and_release_tests.rs`](../../../crates/avocet-codegen-mlir/tests/llvm_noalias_and_release_tests.rs)
- 새 회귀 테스트·사례: [`recursive_enums.avo`](../../../tests/llvm_values/recursive_enums.avo), [`llvm_recursive_enum_e2e.rs`](../../../crates/avocet-cli/tests/llvm_recursive_enum_e2e.rs)

## 수정 계획

1. [x] 공통 `ReleasePlan`이 위 재귀 형태를 모두 표현하는지, LLVM의 해제 함수가 재귀 참조를 같은 방식으로 처리하는지 확인한다.
2. [x] 확인된 형태의 제한을 없애고 틀린 주석을 고친다. 지원할 수 없는 형태가 있으면 이유를 기록한다.
3. [x] 형태별 픽스처를 JIT, Debug, Release에서 비교한다. 깊이가 큰 값의 해제가 스택을 넘기지 않는지도 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 표의 형태와 제네릭·옵션·튜플·Map·상호 재귀·기존 `Column([Node<M>])`를 JIT, Debug, `build --release`로 실행 (`cargo test -p avocet-cli --test llvm_recursive_enum_e2e`) | Cranelift 전환 없이 같은 결과 | 통과. Windows x86-64. Linux는 미실행 |
| 소유권 | `AVOCET_STRICT_ALLOC_AUDIT=1`과 할당·해제 수 비교 (`AVOCET_DUMP_MAP_COUNTERS=1`) | 누수와 이중 해제 0건 | 통과 |
| 깊은 값 | 깊이 100만의 값을 반복문으로 만들고 해제 (JIT, Debug, Release) | 스택 넘침 없이 정상 종료 | 통과. 여러 형태를 섞은 깊이 150만의 값도 세 방식에서 정상 종료 |
| 미지원 진단 | 다형 재귀·미지원 Map 키의 `avocet check` / `build` 검사 | 소스 위치가 있는 `E4017` 진단으로 거부 | 통과 |
| 단위·IR 검사 | `cargo test -p avocet-mir --test release_plan_tests`, `cargo test -p avocet-codegen-mlir` | 모든 새 단위·IR 테스트 통과 | 통과(146건) |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 문제 0건 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 리스트로 재귀하는 기존 `enum`(`Column([Node<M>])`)의 해제.
- 실패 시 복구: 제한을 되돌린다. 그동안 사용자는 `--allow-cranelift-fallback`을 쓰거나, 연산 번호와 입력 색인을 가진 구조체의 리스트로 그래프를 표현할 수 있다.
- 배포 순서: [0.1.9-w4](../../roadmap/schedule-0.1.9.md)에 배정했다. 텐서 접근 작업과 독립적이다.

## 결과

2026-12-28: 설계 문서([`llvm.md`](../../design/codegen/llvm.md))를 먼저 갱신한 뒤 [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)의 `native_enum_variant`에서 오래된 `self_list_only` 제한과 틀린 주석을 제거하고, 단위·IR·E2E 회귀 테스트([`release_plan_tests.rs`](../../../crates/avocet-mir/tests/release_plan_tests.rs), [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs), [`llvm_noalias_and_release_tests.rs`](../../../crates/avocet-codegen-mlir/tests/llvm_noalias_and_release_tests.rs), [`recursive_enums.avo`](../../../tests/llvm_values/recursive_enums.avo), [`llvm_recursive_enum_e2e.rs`](../../../crates/avocet-cli/tests/llvm_recursive_enum_e2e.rs))를 추가했다.

검증(2026-12-28, Windows x86-64): avocet-mir와 avocet-codegen-mlir 146건, CLI의 LLVM·메모리 E2E, `map-counters`를 켠 감사 28건이 통과했다. clippy 경고와 `cargo fmt --check` 차이는 없다. Linux와 전체 작업 공간 테스트는 실행하지 않았다.

다형 재귀(`Poly<[T]>`)를 거부할 때 계획기는 깊이 제한 128까지 재귀한다. 디버그 빌드에서는 스레드의 기본 스택 2 MiB로 부족해, 이 경우를 보는 단위 테스트는 스택이 16 MiB인 스레드에서 실행한다. CLI와 MCP는 같은 입력을 `E4017`로 거부한다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)

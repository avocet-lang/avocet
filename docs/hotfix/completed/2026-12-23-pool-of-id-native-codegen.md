# Hotfix: `Pool<Id<T>>`가 코드 생성에서 실패하는 결함 수정

상태: `complete` | 담당: 구현 완료 | 작성일: `2026-12-23`

## 문제

### 현재 동작

`Id<T>` 또는 `Id<T>?`를 담은 풀은 `check`를 통과하지만 네이티브 빌드가 내부 검증 오류로 끝난다. `hotfix` 브랜치 `91e8d8f`, x86_64 Linux에서 확인했다.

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

`Pool<Id<T>?>`도 같은 `check` 통과 후 Cranelift arena 삽입 호출에서 `i128`/`i64` ABI 불일치로 실패했다.

`> >`로 띄어 쓴 것은 [다른 결함](2026-12-23-nested-generic-closing.md) 때문이다. `Pool<i64>`와 `Pool<str>`은 정상이다.

### 기대 동작

지원하지 않는 동안에는 `check`, `run`, `build`가 모두 원본 위치와 함께 E4017을 보고한다.

### 재현

위 입력에 `avocet check`와 `avocet run`을 차례로 실행한다. 앞은 `ok: 0 errors`, 뒤는 위 오류다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 핸들을 풀에 저장하는 네이티브 프로그램. 잘못된 실행 파일이 만들어지지는 않는다.
- 원인 판단: 풀 런타임의 삽입·조회 ABI는 원소를 한 워드(`i64`)로 전달하지만 `Id<T>`와 niche `Id<T>?`는 두 워드(`i128`) 값이다. [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/calls.rs)의 `pool_layouts`에는 두 워드 원소 배치가 없고, 마지막 분기가 이를 한 워드 스칼라와 같은 `(0, 0, None)`으로 분류한다. `jit_ownership::cfg_body_supported`의 `storable` 지원 판정도 두 타입을 허용해 최초 진단 없이 잘못된 ABI 호출을 생성했다.
- 근거: 검증 오류가 `i128` 인자와 `i64` 매개변수의 불일치를 보고한다.
- 명세상 제한인지 구현 결함인지: 지원하지 않는 것은 현재 구현의 한계이고, `check`가 받아들이는 것은 결함이다.

## 범위

### 포함

- `Pool<Id<T>>`와 `Pool<Id<T>?>`를 E4017로 진단한다. `Pool<Id<T>?>`는 아직 실행하지 않았으므로 먼저 확인한다.

### 제외

- `Id<T>`를 풀에 저장하는 기능. 값 저장 배치를 바꾸므로 [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md)의 승인 뒤에 구현한다.

## 관련 계약과 설계

- 명세: [영문 명세](../../spec/avocet-spec.md)의 `Pool<T>`와 `Id<T>`.
- 설계 또는 ADR: [Pool과 핸들](../../design/memory/pool-and-handle.md), [값 레이아웃](../../design/memory/value-layout.md), [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md).
- 기존 회귀 테스트·사례: [Pool/Id JIT 및 LLVM 회귀](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs), [새로운 두 워드 풀 진단 회귀](../../../crates/avocet-cli/tests/memory_pool_id_layout_e2e.rs).

## 수정 계획

1. [x] `Pool<Id<T>>`와 `Pool<Id<T>?>`를 지역 변수, 실제 사용되는 구조체 필드, 매개변수, 반환값에서 재현했다. 각 조합은 `check`에서 받아들여졌고 `run`/build에서 검증 오류가 났다.
2. [x] `cfg_body_supported`의 Pool 원소 `storable` 판정에서 `arena_id`와 `Optional<arena_id>`를 제외했다. 기존 Pool 슬롯 ABI와 값을 넓히거나 새 레이아웃을 도입하지 않는다.
3. [x] 두 타입과 네 사용 위치 각각에 대해 `check`, `run`, `run --release`, `build`, `build --release`가 동일한 AI-JSON E4017 진단을 내는 회귀를 추가했다.
4. [x] 실제 LLVM lowering은 공통 native precheck가 E4017을 내므로 호출되지 않는다. RFC-0025가 승인·구현될 때 지원 진단을 제거할 위치와 범위를 확인했다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `cargo test -p avocet-cli --test pool_id_layout_e2e` | `Id<T>`·`Id<T>?`의 지역·필드·매개변수·반환에서 check/JIT/Debug/Release 요청이 같은 E4017을 보고 | 통과 |
| 기존 Pool/Id | `cargo test -p avocet-cli --test std_core_arena_e2e --test week97_llvm_pools_maps_e2e` | 기존 한 워드·문자열·레코드·enum Pool 및 LLVM Id/Map 테스트 유지 | 통과 (36 tests) |
| 포맷 | `rustfmt --edition 2024 --check crates/avocet-codegen-cranelift/src/support/ownership.rs crates/avocet-cli/tests/pool_id_layout_e2e.rs` | Rust 포맷 검사 통과 | 통과 |
| 문서·diff 검사 | `.venv/bin/python3 tools/check-docs.py`; `git diff --check` | 문서 링크·인덱스와 diff 검사 통과 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: `Pool<Id<T>>`의 ABI는 아직 미지원으로 남으며, `Pool<T>` 다른 원소 레이아웃의 지원 판정에 영향을 주지 않아야 한다.
- 실패 시 복구 또는 변경 되돌리기: `storable`의 두 워드 제외와 진단 테스트를 되돌리면 이전의 check/build 불일치가 돌아온다. 해당 코드는 RFC-0025의 layout-aware Pool 저장소 구현까지 유지한다.

## 결과

`Pool<Id<T>>`와 `Pool<Id<T>?>`가 `check`를 통과한 뒤 Cranelift에서 `i128` 원소를 `i64` arena ABI로 전달해 verifier 오류를 냈다. `cfg_body_supported`가 이 원소들을 지원 값으로 분류했기 때문이다. 지원 판정에서만 두 워드 Id와 niche Optional Id를 제외해, 지역 변수·사용된 구조체 필드·매개변수·반환값에서 `check`, `run`, Debug/Release build 요청이 모두 같은 E4017을 내도록 수정했다. 저장 배치와 Pool 런타임 ABI는 바꾸지 않았다.

회귀 테스트와 기존 arena/LLVM 테스트가 통과했다. Release 요청도 native precheck 단계에서 같은 진단으로 종료되므로 LLVM 직접 lowering은 이 타입에 실행되지 않는다. 두 워드 값을 실제 풀에 저장하는 지원은 별도 설계 및 RFC-0025 승인 이후 범위다.

## 후속

`0.1.6-w4`에서 풀을 `ValueDescriptorV1`으로 옮겨 `Pool<Id<T>>`와 `Pool<Id<T>?>`를 지원한다([풀 설계](../../design/memory/pool-and-handle.md)). 이 문서의 E4017 진단과 그 회귀 테스트는 실행 테스트로 바뀌었다.

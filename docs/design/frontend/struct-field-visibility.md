---
title: 구조체 필드의 공개 범위 검사
id: DESIGN-FE-004
type: design
status: active
implementation: verified
since: v0.1.8
last-reviewed: 2026-12-30
related: [RFC-0028, ADR-0031, DESIGN-FE-001]
---

# 구조체 필드의 공개 범위 검사

## Overview

[RFC-0028](../../rfcs/0028-struct-field-visibility.md)의 규칙을 컴파일러의 어디에서 어떻게 검사하는지 정한다. 규칙 자체는 RFC를 따르며 여기에서 반복하지 않는다.

| 단계 | 하는 일 | 진단 |
| --- | --- | --- |
| 파서 | variant 필드의 `pub` 거부 | `E1020` |
| HIR 타입 검사 | 필드 접근, 구조체 리터럴, JSON 변환의 접근 권한 검사 | `E4011` |
| WIT 생성 | 비공개 필드가 있는 record 거부 | `E4017` |

MIR, 런타임, 네이티브 백엔드는 바꾸지 않는다.

## Goals and Non-goals

**목표**

- 필드 이름을 쓰는 모든 식을 한 판정 함수로 검사한다.
- `check`, `build`, LSP, MCP가 같은 HIR 검사를 써서 같은 진단을 낸다.

**제외**

- `extern struct`의 읽기 전용과 생성 금지 규칙. [RFC-0026](../../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#내장-타입-extern-struct)이 정한다.
- 공개 필드에 비공개 타입을 쓰는 경우. [백로그](../../roadmap/backlog.md#검토-필요)에서 다룬다.

## Invariants

1. 필드의 공개 여부는 선언에서 정해지고, `StructFieldMeta`를 만드는 모든 곳에서 빠짐없이 전달된다.
2. 접근 권한은 검사 중인 식이 작성된 모듈로 판정한다. 제네릭 함수는 정의 모듈에서 한 번 검사하며, 구체화할 때 다시 판정하지 않는다. JSON만 타입이 구체화되는 호출 위치에서 판정한다.
3. 비공개 필드 하나의 접근은 오류 하나를 낸다. 오류를 낸 뒤에도 필드의 타입을 유지해 뒤따르는 타입 오류를 만들지 않는다.
4. `E4011`을 낸 필드에는 정의 위치를 기록하지 않는다. 비공개 메서드의 처리와 같다.
5. WIT에 실리는 record의 필드는 모두 공개다.

## Data Structures

- [`StructFieldMeta`](../../../crates/avocet-hir/src/lower.rs)의 `is_pub: bool`이 접근 권한을 정한다. 값은 필드의 출처에 따라 정한다.

| 출처 | `is_pub` |
| --- | --- |
| 이 모듈의 구조체 | 선언의 `pub` |
| 다른 모듈의 구조체 | export의 `HirStructField.is_pub` |
| enum variant의 필드 | 항상 `true`. HIR의 `HirStructField.is_pub`도 같다 |
| C 구조체, 런타임 레코드(`Url`, `IoError`, `JsonError`, `ProcessOutput`) | 항상 `true` |

- [`SymbolMember`](../../../crates/avocet-hir/src/index.rs)의 `is_pub`은 멤버를 부모와 같은 범위에서 쓸 수 있는지를 나타낸다. enum의 variant와 트레이트의 메서드는 항상 `true`다. LSP, MCP와 문서 생성이 함께 쓴다.
- AST의 `StructField.is_pub`은 variant 필드에서 항상 `false`이며 읽지 않는다.

## Algorithms

### 접근 판정

필드가 공개이거나 구조체가 현재 모듈의 것이면 접근할 수 있다. HIR에서 현재 모듈의 타입은 이름에 모듈 경로가 없고 다른 모듈의 타입은 `h.Counter`처럼 경로가 있으므로 이 이름으로 구분한다. 모듈의 import는 순환하지 않으므로, 현재 모듈의 타입이 경로가 붙은 이름으로 돌아오지 않는다.

`impl h.Counter`의 `self`도 타입 이름이 `h.Counter`이므로 따로 처리하지 않아도 거부된다.

### 필드 접근

`check_field_access`가 필드를 찾은 직후 판정한다. 대입과 복합 대입의 대상, 메서드의 수신자, `mut` 인자, 함수 값 필드의 호출도 이 함수로 필드를 읽으므로 따로 검사하지 않는다. 중첩 접근은 안쪽 식부터 같은 함수를 거치므로 단계마다 검사된다.

### 구조체 리터럴

1. 리터럴에 적은 필드를 찾은 뒤 판정한다. 접근할 수 없으면 필드 이름 위치에 `E4011`을 내고 값은 계속 검사한다.
2. 생략한 필드에 기본값이 없으면, 접근할 수 있을 때는 `E4009`를, 없을 때는 리터럴 위치에 `E4011`을 낸다.
3. 기본값이 있으면 지금처럼 정의 모듈의 기본값 함수를 호출한다. 판정하지 않는다.

variant 리터럴도 같은 코드를 쓰지만 필드가 항상 공개라 결과가 바뀌지 않는다. 구조체 자체가 비공개이면 그 오류만 내고 필드는 판정하지 않는다.

### JSON

[`supports_json`](../../../crates/avocet-hir/src/lower/std_json.rs)은 타입의 지원 여부만 판정한다. 지원하는 타입이면 `private_json_field`가 같은 순서로 필드를 따라가 접근할 수 없는 첫 필드의 경로를 찾는다. 지원하지 않는 타입은 기존 `E4014`가 먼저다.

두 곳에서 호출한다.

- `check_json_call`: `json.encode`, `json.decode<T>`와 같은 검사를 쓰는 `std.http.get_json<T>`
- 제네릭 함수와 메서드 호출의 제약 검사: `json.Serialize`나 `json.Deserialize` 제약에 구체 타입을 넣을 때. `impl<T: json.Serialize> Text for Of<T>`처럼 다른 트레이트의 `impl`이 JSON 제약을 가지면 그 제약까지 따라간다(`private_bound_field`).

제네릭 함수 안에서 타입 매개변수 `T`를 변환하는 호출은 통과시킨다. `T`를 구체 타입으로 정하는 호출이 검사하기 때문이다. 타입 표기의 제약 검사에서는 판정하지 않는다. `Of<Counter>`라는 타입을 쓰거나 값을 전달하는 것만으로는 변환이 일어나지 않는다.

### variant 필드의 파싱

[`parser.rs`](../../../crates/avocet-parser/src/parser.rs)의 `parse_struct_field`와 `parse_variant_field`는 `pub`만 다르게 처리하고 나머지는 `parse_field`를 함께 쓴다. variant 필드에 `pub`이 있으면 그 토큰 위치에 `E1020`과 `pub` 및 뒤따르는 공백을 지우는 자동 적용 패치를 내고 필드를 계속 읽는다. 패치는 주석과 줄바꿈을 지우지 않는다.

### WIT 거부

[`WitInterface`](../../../crates/avocet-codegen-mlir/src/wit.rs)가 미지원 타입과 함께 검사한다.

- `export_errors`는 진입 모듈의 구조체마다 비공개 필드를 확인하고, 있으면 `invalid_local`에 넣는다. 그 구조체를 쓰는 함수와 타입에는 같은 오류를 반복하지 않는다.
- `validate_named`는 다른 모듈의 구조체에서 비공개 필드를 찾으면 이유를 돌려준다. 호출한 쪽이 진입 모듈의 공개 선언 위치에 오류를 낸다.
- `WitExportError.private_field`로 이 오류를 구분해 도움말을 고른다.

`build`, `check`, `emit-mlir --emit-wit`가 모두 이 검사를 쓴다.

## Interfaces and Contracts

- LSP 자동 완성은 필드를 가진 타입의 모듈이 현재 모듈과 다르면 비공개 필드를 뺀다. [`features.rs`](../../../crates/avocet-lsp/src/features.rs)
- MCP 심볼 조회는 멤버마다 `is_pub`을 낸다.
- [`index.rs`](../../../crates/avocet-hir/src/index.rs)는 공개 enum의 variant 필드 설명을 `pub`과 관계없이 문서에 싣는다.
- 증분 검사의 [모듈 시그니처](../../../crates/avocet-hir/src/incremental.rs)에는 구조체 필드의 `pub`이 들어 있어, `pub`을 바꾸면 의존 모듈을 다시 검사한다.

## Error Handling and Edge Cases

- 계약식, 불변식, 필드 기본값은 선언한 모듈에서 검사하므로 그 모듈의 비공개 필드를 쓸 수 있다. 다른 모듈의 함수가 호출해도 같다.
- 존재하지 않는 필드는 기존 `E4008`이다. 비공개 필드와 구분한다.
- `E4011`에는 `pub`을 추가하는 패치를 붙이지 않는다.
- 다른 `E4017`의 도움말은 아직 지원하지 않는 기능이라고 안내하지만, 비공개 필드에는 필드를 모두 공개하거나, 구조체를 내보내지 않거나, 공개 필드만 있는 구조체로 변환하라고 안내한다.

## Performance Considerations

필드를 찾은 뒤 불리언 하나를 확인하므로 검사 시간에 영향이 거의 없다. JSON의 경로 탐색은 `supports_json`과 같은 깊이 제한을 따른다. 생성 코드는 바뀌지 않는다.

## Testing and Verification

| 테스트 | 대상 |
| --- | --- |
| [`struct_field_visibility_tests.rs`](../../../crates/avocet-hir/tests/struct_field_visibility_tests.rs) | 필드 접근의 모든 형태, 리터럴 표, 다른 모듈의 `impl`, 제네릭, JSON 경로, 계약식, 오류 위치와 개수 |
| [`variant_field_tests.rs`](../../../crates/avocet-parser/tests/variant_field_tests.rs) | variant 필드의 `pub` 오류와 패치, 포매터의 거부, 구조체 필드의 `pub` 유지 |
| [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs) | WIT 거부의 대상과 오류 개수 |
| [`language_struct_field_visibility_e2e.rs`](../../../crates/avocet-cli/tests/language_struct_field_visibility_e2e.rs) | 명령과 타깃의 진단 일치, 패키지 경계, 다른 모듈의 구조체를 거친 WIT 노출 |
| [`lsp_protocol_tests.rs`](../../../crates/avocet-lsp/tests/lsp_protocol_tests.rs), [`mcp_symbol_and_slice_tests.rs`](../../../crates/avocet-mcp/tests/mcp_symbol_and_slice_tests.rs), [`mcp_sibling_modules_tests.rs`](../../../crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs) | 자동 완성, 심볼 조회, `pub` 변경 뒤의 재검사 |

## Implementation Status

0.1.8에서 RFC-0028을 모두 구현했다. 소스 위치는 위의 각 절에 있다. RFC가 정한 대로 WIT에 싣는 구조체가 있는 예제와 테스트를 고쳤다.

## Known Limitations

- WASM 진입 모듈에서는 비공개 필드가 있는 타입을 공개할 수 없다. 호스트에 불투명한 핸들을 넘기는 방법은 제공하지 않는다.
- 호스트 언어가 C인 경우처럼 값의 메모리를 직접 다루는 코드로부터는 비공개 필드를 보호하지 못한다.

## Related Documents

[RFC-0028](../../rfcs/0028-struct-field-visibility.md) · [ADR-0031](../../adr/0031-struct-field-visibility.md) · [제네릭과 타입 추론](generics-and-type-inference.md) · [WASM](../codegen/wasm.md) · [패키지 모듈과 공개 범위](../../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위)

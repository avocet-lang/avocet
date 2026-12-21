---
title: 선언 Attribute
id: DESIGN-FE-002
type: design
status: active
implementation: partial
since: pending
last-reviewed: 2026-12-21
related: [RFC-0020, ADR-0020, RFC-0010, DESIGN-TOOL-002, DESIGN-MIR-001, DESIGN-CG-004]
---

# 선언 Attribute

## Overview

[RFC-0020](../../rfcs/0020-language-attributes.md)과 [ADR-0020](../../adr/0020-language-attributes.md)이 승인한 선언 Attribute(`@inline`, `@deprecated`, `@experimental`)의 내부 구조를 정한다. 공개 문법과 의미는 [명세](../../spec/avocet-spec.ko.md#선언-attribute)와 [EBNF](../../spec/grammar-ebnf.md)에 있으며 이 문서는 반복하지 않는다.

Attribute는 렉서 → 파서(AST) → HIR 검증·사용 위치 진단 → MIR 인라인 패스 → 백엔드 힌트의 순서로 흐른다. API 상태는 HIR에서 소비가 끝나고, 인라인 힌트만 MIR과 백엔드까지 간다. 같은 HIR metadata를 모듈 export, `avocet doc`, LSP, MCP가 함께 사용한다.

## Goals and Non-goals

- **목표:** 하나의 등록표로 모든 Attribute를 검증하고, 검증 결과를 타입이 있는 선언 metadata로 보존한다. `check`, `build`, `test`, LSP, MCP가 같은 진단을 낸다. 증분 분석이 Attribute 변경을 놓치지 않는다.
- **비목표:** 사용자 정의 Attribute, 조건부 컴파일, warning 억제, 강제 인라인, 모듈 간·제네릭 인라인의 새 구현, 패키지 metadata의 직렬화 형식 도입. 현재 의존 패키지는 소스를 다시 읽어 분석하므로([`workspace_modules.rs`](../../../crates/avocet-cli/src/workspace_modules.rs)) 별도 직렬화 형식이 필요 없다.

## Requirements

- 적용 대상, 인자, 진단 코드, Formatter 정렬 규칙은 명세와 RFC-0020을 따른다.
- [RFC-0010](../../rfcs/0010-document-comments.md) 문서 주석은 Attribute를 사이에 두어도 선언에 연결된다.
- `@inline`은 평가 순서, 소유권, 트랩, 계약, ABI를 바꾸지 않는다. API 상태는 빌드 성공 여부를 바꾸지 않는다.
- 이전 진단이나 metadata를 잘못 재사용하지 않는다.

## Design Principles

1. **한 번 검증하고 타입으로 넘긴다.** 원문 Attribute는 AST에만 있고, HIR 이후는 `FnSig.inline_hint`와 `ApiStatus`만 본다.
2. **상태는 선언에 붙고 사용 위치에서 소비한다.** 참조를 해석하는 지점이 곧 진단 지점이다.
3. **필요한 단계까지만 전달한다.** `ApiStatus`는 MIR에 들어가지 않는다.
4. **기존 경로를 재사용한다.** 진단 builder, 모듈 export, 문서 인덱스, MIR 인라이너와 MLIR 함수 attribute를 확장하고 새 계층을 만들지 않는다.

## Invariants

1. 등록표에 없는 이름, 허용되지 않은 대상, 잘못되거나 중복된 인자를 가진 Attribute는 HIR metadata에 들어가지 않고 오류를 하나 이상 남긴다.
2. 선언당 `InlineHint`는 최대 하나, `ApiStatus`의 deprecated·experimental 항목은 각각 최대 하나다.
3. trait 구현 메서드에는 `ApiStatus`가 없다. trait 메서드 호출의 상태는 trait 메서드 선언의 것이다.
4. 사용 경로 하나는 경고 종류별로 진단을 최대 하나 낸다. 진단에는 경로가 지나는 상태 선언이 모두 보조 위치로 들어 있다.
5. `@inline` 유무만 다른 두 프로그램은 같은 관찰 결과, 같은 트랩과 같은 진단을 낸다.
6. 모듈 interface 지문은 그 모듈의 공개 선언 `ApiStatus`와 `InlineHint`를 포함한다. 상태 선언의 원본 위치가 바뀌면 지문도 바뀐다.
7. `ApiStatus`만 바뀐 함수의 MIR 지문은 바뀌지 않는다.

## Data Structures

### AST

```text
Attribute     { name: Ident, args: Vec<AttrArg>, has_parens: bool, span }
AttrArg       { key: Ident, value: AttrValue, value_span, span }
AttrValue     = Str(String) | Interpolated | Invalid
```

`attrs: Vec<Attribute>` 필드를 [`ast.rs`](../../../crates/avocet-parser/src/ast.rs)의 `FnDecl`, `FnSignature`(trait 메서드와 `extern fn`), `StructDecl`, `EnumDecl`, `TraitDecl`, `ConstDecl`, `ImplDecl`, `UseDecl`, `TestDecl`, `StructField`, `EnumVariant`에 추가한다. 허용되지 않는 대상에도 필드를 두어 `E4022`를 HIR에서 정확한 위치로 낸다. 선언의 `span`은 지금처럼 첫 키워드(`pub` 등)에서 시작하고, Attribute는 각자 span을 갖는다. 빈 목록은 직렬화하지 않는다.

`has_parens`는 `@inline()`을 `@inline`과 구분해 `E4021`을 내기 위해 둔다. 값이 문자열 리터럴이 아니면 파서가 `Invalid`, 보간 문자열이면 `Interpolated`로 남기고 HIR이 `E4021`을 낸다. `value_span`은 Formatter가 값의 원래 표기를 보존하는 데 쓴다. 구문 자체가 깨진 경우만 파서가 기존 코드로 보고한다: 이름이나 `:`가 없으면 `E1021`, 값이 없으면 `E1023`, 닫히지 않은 괄호는 `E1025`.

### 등록표

```text
AttrSpec    { name, kind: AttrKind, targets: &[AttrTarget], args: &[AttrArgSpec] }
AttrArgSpec { key, value: String | NonEmptyString | PackageVersion }
```

[`avocet-parser/src/attributes.rs`](../../../crates/avocet-parser/src/attributes.rs)의 이름순 고정 배열 `BUILTIN_ATTRIBUTES` 하나다. Formatter(파서 크레이트)와 HIR 검증이 같은 표를 쓰도록 파서 크레이트에 둔다. `targets`는 [명세 표](../../spec/avocet-spec.ko.md#선언-attribute)의 대상 종류(`AttrTarget`)이고, `args`의 순서가 Formatter의 인자 정렬 순서(`argument_rank`)다. `replacement`는 `NonEmptyString`이다. 사용자 등록 경로는 없다.

### HIR metadata

```text
FnSig.inline_hint: bool
ApiStatus      { deprecated: Option<ApiState>, experimental: Option<ApiState> }
ApiState       { since, replacement, note: Option<String>, name: String, declaration: DiagnosticSpan }
ApiStatusTable = BTreeMap<String, ApiStatus>          (키: ApiKey::as_key)
ApiKey         = Fn | ExternFn | Type | Trait | Const | Method { ty, name } | TraitMethod { tr, name }
```

- `inline_hint`는 [`hir.rs`](../../../crates/avocet-hir/src/hir.rs)의 `FnSig`에 둔다. `MirFn`이 `sig`를 가지므로 MIR까지 별도 필드 없이 전달된다.
- `ApiStatus`는 선언 구조체마다 필드를 두지 않고 [`attributes.rs`](../../../crates/avocet-hir/src/attributes.rs)의 `ApiKey`(`fn:f`, `type:T`, `trait_method:Tr.m` 등) 문자열을 키로 한 표 하나에 둔다. `HirProgram.api_status`와 `ModuleExport.api_status`가 이 표다. 상태가 있는 선언만 들어 있으므로 상태 조회는 이름 해석 지점에서 표 하나를 찾는 일이다. `replacement`는 해석하지 않은 문자열이다.
- `ApiState.declaration`은 파일, 줄과 열을 미리 계산한 `DiagnosticSpan`이다. `strip_spans`는 `ByteSpan`만 지우므로 이 값은 남는다. 그래야 의존 모듈이 선언 모듈의 `SourceFile` 없이 보조 위치를 만들 수 있다.

## Algorithms

### 파싱

1. 렉서는 `@`를 `TokenKind::At`으로 만든다.
2. 파서는 선언을 시작할 수 있는 위치(최상위, `impl`·`trait` 본문, 구조체 필드, enum variant)에서 `@`가 보이면 `parse_attributes`로 목록을 읽고 다음 선언에 붙인다. `pub` 분기([`parser.rs`](../../../crates/avocet-parser/src/parser.rs)의 `parse_item`)보다 먼저 읽는다. 인자 오류 뒤에는 다음 `,`나 `)`까지 건너뛰어 오류를 하나만 낸다.
3. 매개변수, 문장(지역 `const` 포함) 시작, 구조체 `invariant` 앞의 `@이름`도 같은 함수로 읽고 파서가 `E4022`를 낸 뒤 버린다. 파서 오류이므로 이런 파일은 Formatter가 거부한다. 이름이 따라오지 않는 그 밖의 `@`는 식 위치에서 `E1023`이다.

### 문서 주석 연결

[`index.rs`](../../../crates/avocet-hir/src/index.rs)의 `documentation_before`는 선언 시작 위치에서 뒤로 주석을 찾는다. 선언에 Attribute가 있으면 `add_documentation`이 첫 Attribute의 시작 위치를 기준으로 찾는다. Attribute와 선언 사이의 문서 주석은 연결하지 않으며, Formatter가 이를 Attribute 앞으로 옮기지 않는다(주석 보존 원칙).

### 검증

HIR [`lower.rs`](../../../crates/avocet-hir/src/lower.rs)의 선언 수집 단계에서 선언마다 한 번 실행한다.

1. 이름을 등록표에서 찾는다. 없으면 `E4020`이고 대소문자만 다른 이름이 있으면 수정 패치를 붙인다.
2. 대상 종류가 `targets`에 없으면 `E4022`. trait 구현 메서드(`impl Trait for T`)의 상태 Attribute와 본문 없는 선언의 `@inline`이 여기에 걸린다. 필드, variant, `use`, `impl`, `test`에는 Attribute를 붙일 수 없다.
3. 같은 이름이 앞서 나왔으면 `E4023`(보조 위치: 첫 Attribute).
4. 인자 없는 Attribute에 괄호가 있으면 `E4021`. 같은 키가 앞서 나왔으면 `E4024`(보조 위치: 첫 인자).
5. 키가 `AttrArgSpec`에 없거나, 값이 `Invalid`·`Interpolated`이거나, `replacement`가 비었거나, `since`가 패키지 버전 형식이 아니면 `E4021`.
6. 오류가 없는 Attribute만 `inline_hint`·`ApiStatus`로 바꾼다.

패키지 버전 형식은 [`avocet-pkg`](../../../crates/avocet-pkg/src/lib.rs)의 `validate_registry_component`가 쓰는 규칙을 공개 함수 `is_valid_package_version`으로 분리해 레지스트리 경로 검사와 HIR이 함께 쓴다. `avocet-pkg`는 다른 avocet 크레이트에 의존하지 않으므로 `avocet-hir → avocet-pkg` 의존이 순환을 만들지 않는다.

### 사용 위치 진단

참조를 해석하는 각 지점이 `record_api_use(참조 span, 모듈, ApiKey)`를 부른다. 모듈이 없으면 현재 모듈의 표, 있으면 레지스트리의 그 모듈 export 표를 찾는다. 대부분 기존 `record_definition`(정의 이동용 기록) 바로 옆이다.

| 참조 | 해석 지점 |
| --- | --- |
| 함수 호출·함수 값 | 지역 호출, `check_ident`, 모듈 별칭 호출과 함수 값 |
| 메서드 호출 | `type_methods`의 `MethodMeta` 조회. `MethodMeta.trait_name`이 있으면 그 trait 메서드 선언의 상태, 없으면 고유 메서드의 상태 |
| 제네릭 제약을 통한 호출 | trait 경계 메서드 조회 |
| 타입 | `resolve_type`(가져온 타입), `record_named_type`(지역 타입), 구조체·variant 리터럴, variant 식과 패턴, 제네릭 제약, `impl Trait for` 의 trait 경로 |
| 상수 | `check_ident`의 모듈 상수와 가져온 상수 |

`impl Old { }`·`impl Tr for Old`의 대상 타입은 구현을 정의하는 위치이므로 사용 위치가 아니다. `resolve_impl_target`이 그 span 안의 기록을 지운다.

경로 통합: 기록은 해석하는 동안 `ApiUse { kind, span, state }`로 쌓이고 `lower_program` 끝에서 `api_use_diagnostics`가 진단으로 바꾼다. 종류별로 span 위치순으로 정렬해 앞선 기록의 span 안에 들어가는 기록을 같은 진단으로 합친다. 주 위치는 가장 바깥 span(예: `s.Kind`), 보조 위치는 선언별 `ApiState.declaration`이며 같은 선언은 한 번만 넣는다. 함수 값으로 얻은 뒤의 간접 호출은 원본을 알 수 없으므로 진단하지 않는다.

진단은 기존 [`Diagnostic::builder`](../../../crates/avocet-diag/src/ai_json.rs)와 `SpanRole::Secondary`로 만든다. 다른 파일의 보조 위치는 `ApiState.declaration`을 그대로 쓴다. [`code.rs`](../../../crates/avocet-diag/src/code.rs)의 `severity()` 경고 목록에 `W4025`, `W4026`을 추가했다.

### 인라인

MIR [`inline.rs`](../../../crates/avocet-mir/src/inline.rs)의 `run_hot_inlining_pass`를 확장한다.

- `inline_hint`가 있는 함수는 반복문 밖의 호출 위치에서도 후보가 된다. 크기 상한은 자동 후보의 상한을 그대로 쓴다. 상한을 올리는 것은 벤치마크 근거가 있을 때 별도로 결정한다.
- 적격성 검사 `build_inline_template`의 안전 조건(재귀, `mut` 매개변수, 계약, 루프, `defer`, `match`, 람다 등)은 그대로 둔다. 템플릿에는 어떤 깊이에도 `return`이 남지 않는다. 이 조건이 평가 순서, 계약과 소유권 보존을 지키는 근거이므로 힌트로 완화하지 않는다.
- `async fn`, 제네릭 함수, 다른 모듈 함수, `impl` 메서드 호출 대상은 현재 인라이너가 다루지 않으므로 힌트를 경고 없이 무시한다. 이 범위는 [Known Limitations](#known-limitations)에 둔다.
- `InliningStats`에 `hinted_callees`, `hinted_inlined_sites`를 추가해 적용 증거로 쓴다. 테스트 본문도 힌트가 있는 호출은 반복문 밖에서 인라인한다.

### 백엔드 전달

- MLIR: [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)가 최상위 함수와 `impl` 메서드의 `lower_cfg_body` 결과에 `mark_inline_hint`로 `avocet.inline_hint`를 넣는다. [`hot_opt.rs`](../../../crates/avocet-codegen-mlir/src/hot_opt.rs)의 `run_hot_loop_opt_pass`는 이 attribute가 있는 함수에 `llvm.alwaysinline`이 없으면 `llvm.inlinehint`를 붙인다. 휴리스틱이 이미 붙인 `alwaysinline`은 바꾸지 않고, 사용자 힌트로 `alwaysinline`을 만들지 않는다. `llvm_lower.rs`는 기존 방출 경로를 그대로 쓴다.
- Cranelift: 함수 단위 인라이너가 없으므로 MIR 결과만 사용한다.
- WASM: [`lib.rs`](../../../crates/avocet-codegen-mlir/src/lib.rs)의 `emit_wasm_component`는 `run_hot_loop_opt_pass`를 거치지 않고 자체 방출기로 바이너리를 만들므로 `inlinehint`를 전달할 경로가 없다. MIR 인라이너 결과만 사용한다.

### Formatter

[`fmt.rs`](../../../crates/avocet-parser/src/fmt.rs)의 `format_source`가 선언을 출력하기 전에 Attribute를 출력한다.

1. Attribute를 이름의 사전순으로 안정 정렬한다. 이름이 같은 중복은 원래 순서로 모두 남긴다.
2. 인자를 `ArgSpec.order`로 안정 정렬한다. 알 수 없는 키는 알려진 키 뒤에 원래 순서로 둔다. 중복 키는 모두 남긴다.
3. 줄 폭 안이면 한 줄, 넘으면 인자마다 한 줄과 끝 쉼표를 쓴다.
4. 각 Attribute·인자의 앞 주석과 같은 줄 뒤 주석은 그 항목과 함께 움직인다. 기존 `flush_comments_before`를 Attribute와 인자 시작 위치에도 적용한다.

Formatter는 파서 크레이트의 등록표에서 `argument_rank`로 인자 순서를 얻는다. 값은 `value_span`의 원래 표기로 출력한다. 한 줄 폭 상한은 100열이다.

## Interfaces and Contracts

| 소비자 | 계약 |
| --- | --- |
| 모듈 interface ([`incremental.rs`](../../../crates/avocet-hir/src/incremental.rs)) | `format_attributes`가 `item_signatures` 문자열 앞에 이름순 Attribute, 인자 원문과 선언 이름의 줄·열을 넣는다. trait·impl 항목은 메서드별로 넣는다. Attribute가 없는 선언의 문자열은 바뀌지 않는다 |
| 모듈 export ([`modules.rs`](../../../crates/avocet-hir/src/modules.rs)) | `ModuleExport.api_status`에 상태 표를 담고, `ExportedMethod.trait_name`으로 trait 구현 메서드를 구분한다. `strip_spans`는 `ApiState.declaration`을 보존한다 |
| MIR 지문 ([`incremental.rs`](../../../crates/avocet-mir/src/incremental.rs)) | `hash_mir_fn`은 `inline_hint`를 넣고 `ApiStatus`는 넣지 않는다. 인라인 결과는 이미 호출자 본문 해시에 들어간다 |
| 문서 인덱스 ([`index.rs`](../../../crates/avocet-hir/src/index.rs)) | `IndexedSymbol`에 `api_status`, trait 메서드용 `member_api_status`를 추가한다. [`docgen.rs`](../../../crates/avocet-cli/src/docgen.rs)의 HTML과 `llms.txt`는 상태와 `ApiState::summary`(`since`, `note`, `replacement`)를 시그니처 아래에 표시한다 |
| LSP ([`features.rs`](../../../crates/avocet-lsp/src/features.rs)) | `W4025`에 `DiagnosticTag.Deprecated`를 붙인다. 완성 항목의 deprecated 선언에 `CompletionItemTag.Deprecated`, 완성 문서와 hover에 상태를 표시한다. 다른 파일의 보조 위치와 패치 범위는 `RelatedFile`로 받은 그 파일 기준으로 계산한다 |
| MCP | `avocet_check`는 같은 진단을 낸다. `SymbolQueryMatch`에 `api_status`, `member_api_status`를 추가한다 |

## Error Handling and Edge Cases

- 오류가 있는 Attribute는 버리고 선언은 계속 분석한다. 한 선언의 Attribute 오류가 다른 진단을 막지 않는다.
- deprecated 선언 본문 안에서 다른 deprecated 선언을 써도 경고한다. 선언 자신에 대한 재귀 참조도 사용 위치이므로 경고한다.
- 구현 메서드 정의는 사용 위치가 아니다. `impl OldTrait for T`의 trait 경로가 사용 위치다.
- `extern fn`은 호출 가능한 심볼로 등록되지 않으므로 호출 진단 경로가 없다. 상태는 문서와 인덱스에만 나타난다.
- 표준 라이브러리 선언의 `since`는 툴체인 버전 형식으로 검증한다.
- 오류가 있는 파일에도 Formatter는 Attribute를 정렬하지만 중복을 지우지 않는다.

## Backend-specific Considerations

| 경로 | 인라인 적용 수단 | 현재 한계 |
| --- | --- | --- |
| Cranelift JIT·Debug/AOT | MIR 인라이너 | 같은 모듈의 비제네릭 최상위 함수만 대상 |
| LLVM Release | MIR 인라이너 + `inlinehint` | `inlinehint`는 LLVM 휴리스틱의 입력일 뿐이다 |
| WASM | MIR 인라이너 | 자체 방출기라 `inlinehint`가 없다 |

API 상태 진단은 HIR에서 끝나므로 백엔드와 무관하다. LLVM Release 검증에서 Cranelift fallback 결과는 LLVM 적용 증거로 인정하지 않는다.

## Performance Considerations

- 검증은 선언당 Attribute 수에 비례한다. 사용 위치 진단은 이미 하는 이름 해석에 상태 조회 하나를 더한다.
- `ApiStatus` 변경은 의존 모듈의 HIR 재검사를 일으키지만 MIR 지문을 바꾸지 않으므로 코드 생성 결과는 재사용된다.
- 상태 선언의 위치가 바뀌면 의존 모듈이 다시 검사된다. 상태가 있는 선언에만 해당하므로 일반 본문 편집의 증분 비용은 바뀌지 않는다.
- `@inline`은 코드 크기를 늘릴 수 있다. 성능 주장은 재현 가능한 벤치마크로만 한다.

## Testing and Verification

검증 항목은 [RFC-0020 Verification](../../rfcs/0020-language-attributes.md#verification)이 정한다. 불변 조건별 위치는 다음과 같다.

| 불변 조건 | 검사 위치 |
| --- | --- |
| 구문, 대상 위치 | [`avocet-parser/tests/attribute_tests.rs`](../../../crates/avocet-parser/tests/attribute_tests.rs), 등록표 단위 테스트 [`attributes.rs`](../../../crates/avocet-parser/src/attributes.rs) |
| 1–3 | [`err_attributes.avo`](../../../tests/ui/fail_hir/err_attributes.avo) AI-JSON 스냅샷(`E4020`~`E4024`, `W4025`, `W4026`), [`avocet-hir/tests/attribute_tests.rs`](../../../crates/avocet-hir/tests/attribute_tests.rs) |
| 4 | 같은 모듈·다른 모듈·별칭·경로 통합·span 없는 export: [`avocet-hir/tests/attribute_tests.rs`](../../../crates/avocet-hir/tests/attribute_tests.rs). 다른 패키지 경로는 아직 별도 테스트가 없다 |
| 5 | MIR 인라인: [`inline_hint_tests.rs`](../../../crates/avocet-mir/tests/inline_hint_tests.rs). `@inline` 유무 출력 비교(`run`, `test`, Debug·Release `build`): [`attributes_cli_e2e.rs`](../../../crates/avocet-cli/tests/attributes_cli_e2e.rs). LLVM `inlinehint`: [`llvm_noalias_and_release_tests.rs`](../../../crates/avocet-codegen-mlir/tests/llvm_noalias_and_release_tests.rs). 백엔드별 실행 비교는 검증 보고서에 남긴다 |
| 6 | `interface_hash_tracks_attributes_and_declaration_origin` ([`avocet-hir/tests/attribute_tests.rs`](../../../crates/avocet-hir/tests/attribute_tests.rs)) |
| 7 | `inline_hint_changes_the_mir_fingerprint` ([`inline_hint_tests.rs`](../../../crates/avocet-mir/tests/inline_hint_tests.rs)). `ApiStatus`는 `hash_mir_fn` 입력이 아니다 |
| 도구 | `avocet check`·`avocet doc`: [`attributes_cli_e2e.rs`](../../../crates/avocet-cli/tests/attributes_cli_e2e.rs). LSP: [`lsp_protocol_tests.rs`](../../../crates/avocet-lsp/tests/lsp_protocol_tests.rs). MCP: [`mcp_symbol_and_slice_tests.rs`](../../../crates/avocet-mcp/tests/mcp_symbol_and_slice_tests.rs) |
| Formatter | `avocet-parser`의 [`fmt_tests.rs`](../../../crates/avocet-parser/tests/fmt_tests.rs) |

## Implementation Status

부분 구현이다(2026-12-21).

- 구현·테스트 완료: 구문과 Formatter, 등록표와 HIR 검증(`E4020`~`E4024`), 같은 모듈·다른 모듈의 `W4025`/`W4026`과 경로 통합, 모듈 interface 지문, MIR 인라인 후보 확장과 `InliningStats`, MIR 지문, MLIR `avocet.inline_hint` → LLVM `inlinehint`, 문서 인덱스·`avocet doc`, LSP, MCP. 근거는 [Testing and Verification](#testing-and-verification)의 테스트다.
- 인라이너 결함 수정: `build_inline_template`이 본문 끝의 tail `if`에 든 `return`을 검사하지 않아, `if ... { return a } else { return b }`로 끝나는 helper를 인라인하면 그 `return`이 호출자를 빠져나갔다(`@inline` 없이 반복문 안 호출에서도 재현). 이제 tail `if`도 문장 형태와 같이 값으로 정규화하고, `return` 검사는 `visit_block_stmts`로 모든 깊이를 본다. 정규화 뒤 `return`이 남는 함수는 후보에서 뺀다. 회귀: `returning_if_tail_is_inlined_without_returns`, `inline_attribute_keeps_native_output`.
- 백엔드 검증: `inline_attribute_keeps_native_output`이 `@inline` 유무 두 프로그램의 출력을 `run`, JIT `test`, Debug `build`, LLVM Release `build`(clang 18.1.3 `-O3`), `wasm32-wasip2` 컴포넌트(Wasmtime 52.0.0)에서 비교한다. `AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_REQUIRE_WASMTIME=1`로 실행해 fallback이나 실행기 누락 없이 통과했다(2026-12-21).
- 남은 일: 다른 패키지 사이의 상태 경고 테스트와 [RFC-0020 Verification](../../rfcs/0020-language-attributes.md#verification) 결과 보고서.

## Known Limitations

- 인라이너는 같은 모듈의 비제네릭·비동기 아닌 최상위 함수만 다룬다. `impl` 메서드, 다른 모듈 함수, 제네릭과 `async` 함수의 `@inline`은 경고 없이 무시된다. `impl` 메서드의 힌트는 LLVM `inlinehint`로만 전달된다.
- WASM 경로는 `inlinehint`를 전달하지 않는다. MIR 인라인 결과만 적용된다.
- 함수 값을 거친 간접 호출에는 API 상태 경고가 없다.
- 문서 인덱스는 trait 구현 메서드에 trait 메서드 선언의 상태를 표시하지 않는다. 호출 경고는 낸다.
- LSP는 서버가 열지 않은 다른 파일의 보조 위치를 BMP 문자 기준 열로 변환한다. 그 줄에 BMP 밖 문자가 있으면 열이 어긋난다.
- Attribute와 선언 사이에 둔 문서 주석은 연결하지 않는다. 문서 주석은 첫 Attribute 앞에 둔다.
- 패키지 버전 형식은 레지스트리 경로 검사 수준이다(`"one"`도 허용). 매니페스트 명세가 형식을 정하면 함께 따른다.

## Related Documents

[RFC-0020](../../rfcs/0020-language-attributes.md) · [ADR-0020](../../adr/0020-language-attributes.md) · [명세](../../spec/avocet-spec.ko.md#선언-attribute) · [EBNF](../../spec/grammar-ebnf.md) · [문서 주석 설계](../tooling/documentation-comments.md) · [MIR 최적화 파이프라인](../mir/optimization-pipeline.md) · [LLVM 백엔드](../codegen/llvm.md) · [진단 코드](../../reference/diagnostics.md)

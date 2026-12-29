# RFC-0028: 구조체 필드의 공개 범위

- **상태:** Accepted
- **작성일:** 2026-12-25
- **승인일:** 2026-12-30
- **관련 구성 요소:** 언어 명세, 파서, HIR 타입 검사, 진단, JSON 코덱, WIT 생성, `avocet doc`, LSP, MCP
- **관련 문서:** [ADR-0031](../adr/0031-struct-field-visibility.md), [필드 공개 범위 검사 설계](../design/frontend/struct-field-visibility.md), [패키지 모듈과 공개 범위](../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위), [문법](../spec/grammar-ebnf.md), [WASM 설계](../design/codegen/wasm.md#interfaces-and-contracts), [RFC-0019](0019-structural-value-comparison.md), [RFC-0026](0026-avocet-stdlib-and-builtin-bindings.md)

## Summary

`pub`이 없는 구조체 필드는 그 구조체를 정의한 모듈에서만 이름으로 접근할 수 있게 한다. 다른 모듈에서 읽거나, 대입하거나, 구조체 리터럴에 쓰면 `E4011`로 거부한다. 필드가 있는 enum variant는 enum의 공개 범위를 따르며, variant 필드의 `pub`은 문법에서 뺀다. 비공개 필드가 있는 구조체를 WASM 컴포넌트의 WIT로 내보내면 `E4017`로 거부한다.

구조체 필드에 이미 쓸 수 있는 `pub`에 접근 규칙을 부여한다. 값의 메모리 배치와 실행 성능은 바뀌지 않는다.

## Motivation

함수, 메서드, 상수, 구조체, enum, 트레이트는 `pub`이 없으면 다른 모듈에서 쓸 수 없다. 필드에도 `pub`을 쓸 수 있고 `avocet doc`은 공개 필드만 문서화하지만, 컴파일러는 접근을 막지 않는다. 명세는 다른 모듈이 접근할 수 있는 항목을 `pub`으로 선언한 항목이라고 정할 뿐, 필드가 포함되는지는 밝히지 않는다.

```avocet
// h.avo
pub struct Counter {
    count: i64
    pub tag: i64 = 0
    invariant count >= 0
}

pub fn make() -> Counter {
    return Counter { count: 1 }
}
```

`h`를 가져온 다른 모듈에서 0.1.6으로 확인한 결과는 다음과 같다.

| 코드 | 현재 결과 |
| --- | --- |
| `h.make().count` | 값을 읽는다 |
| `c.count = 5` | 값을 바꾼다 |
| `h.Counter { count: 4 }` | 값을 만든다 |
| `json.encode(h.make())` | `count`를 출력한다 |
| `json.decode<h.Counter>(text)` | 입력의 `count`로 값을 만든다 |
| 비공개 메서드 호출 | `E4011` |

이 때문에 다음을 할 수 없다.

- **내부 상태 보호:** 핸들이나 토큰을 구조체로 감싸도 사용자가 그 값을 읽거나 위조할 수 있다. [RFC-0026](0026-avocet-stdlib-and-builtin-bindings.md)처럼 표준 라이브러리를 Avocet으로 작성하려면 이 보호가 필요하다.
- **내부 표현 변경:** 비공개로 의도한 필드의 이름이나 타입을 바꿔도 사용자 코드가 깨질 수 있다. [API 호환성 설계](../design/stdlib/api-compatibility.md)는 늘어날 타입을 생성 함수와 접근자로 공개하도록 권하지만, 언어가 이를 강제하지 못한다.

## Proposed Design

### 접근 규칙

1. 필드의 공개 경계는 **모듈**이다. 기존 비공개 함수와 메서드의 경계와 같다. 같은 패키지의 다른 모듈도 비공개 필드에 접근할 수 없다.
2. 구조체를 정의한 모듈의 모든 코드는 비공개 필드에 접근할 수 있다. 같은 파일의 `test` 블록과 자유 함수도 포함한다.
3. 접근 권한은 접근하는 코드가 **작성된 모듈**로 판정한다. 다른 모듈이 `impl h.Counter`나 `impl Show for h.Counter`를 작성해도 비공개 필드에 접근할 수 없다. 정의 모듈의 제네릭 함수는 다른 모듈의 타입으로 구체화해도 접근할 수 있다.
4. `pub`은 필드 이름의 접근만 정한다. 필드의 공개 범위는 구조체의 공개 범위를 넓히지 않는다.

필드 이름을 쓰는 모든 식에 같은 규칙을 적용한다. 읽기, 대입, 복합 대입, 중첩 대입(`c.inner.x = 1`), 필드를 수신자나 `mut` 인자로 쓰는 호출이 해당한다. 중첩 접근은 단계마다 검사한다.

### 구조체 리터럴

정의 모듈 밖의 리터럴은 다음과 같이 처리한다.

| 비공개 필드 | 결과 |
| --- | --- |
| 리터럴에 적음 | `E4011` |
| 생략했고 기본값이 있음 | 허용. 기본값은 기존 규칙대로 정의 모듈에서 평가한다 |
| 생략했고 기본값이 없음 | `E4011`. 이 모듈에서는 만들 수 없으므로 `E4009` 대신 보고한다 |

따라서 작성자는 기본값으로 외부 생성 여부를 정한다. 외부 생성을 막으려면 비공개 필드 하나에 기본값을 두지 않고, 값을 만드는 공개 함수를 제공한다. 외부 생성을 허용하는 설정 구조체에는 기본값이 있는 비공개 필드를 추가해도 기존 리터럴이 깨지지 않는다.

### Enum variant

`Rect { w: i64, h: i64 }` 같은 variant의 필드는 enum에 접근할 수 있으면 모두 접근할 수 있다. `match`가 variant의 내용을 다루려면 필드가 보여야 하고, 튜플 variant의 값에도 별도 공개 범위가 없기 때문이다. `avocet doc`은 공개 enum의 variant 필드를 모두 문서화한다.

variant 필드의 `pub`은 효과가 없으므로 문법에서 뺀다. 구조체 필드의 문법은 그대로다.

```text
EnumVariant    = IDENT [ "(" TypeList ")" | "{" { VariantField } "}" ] ;
VariantField   = IDENT ":" Type [ "=" Expr ] ;
```

variant 필드의 `pub`은 구문 오류 `E1020`으로 거부한다. 파서는 `pub`을 건너뛰고 필드를 계속 읽어 오류를 하나만 낸다. `pub`을 지워도 의미가 같으므로 삭제 패치를 자동 적용 대상으로 제안한다.

포매터는 바꾸지 않는다. `avocet fmt`는 구문 오류가 있는 파일을 포매팅하지 않으므로 이 `pub`을 지우지 않고 같은 `E1020`을 낸다.

숨겨야 하는 값은 비공개 필드가 있는 구조체로 감싸 variant에 넣는다.

### 필드 이름을 쓰지 않는 연산

| 연산 | 규칙 | 이유 |
| --- | --- | --- |
| 대입, 인자 전달, 반환, 컬렉션 저장 | 허용 | 값 전체를 다룰 뿐 내부를 드러내지 않는다. |
| `==`, `!=` | 허용. 비공개 필드도 비교한다 | [RFC-0019](0019-structural-value-comparison.md)의 구조적 비교를 유지한다. 같은지 여부만 드러난다. |
| `json.encode`, `json.decode<T>` | 모든 필드에 접근할 수 있는 모듈에서만 허용 | 인코딩은 비공개 값을 드러내고, 디코딩은 이를 위조한다. |
| WASM 컴포넌트의 WIT record | 비공개 필드가 있으면 `E4017`로 거부 | WIT record에는 필드의 공개 범위가 없어 호스트가 비공개 값을 읽고 위조할 수 있다. |

JSON의 접근 권한은 타입 인자가 구체 타입으로 정해지는 호출 위치의 모듈로 판정한다. `T: json.Serialize`를 받는 제네릭 함수를 호출할 때도 같다. 중첩 구조체의 필드까지 검사한다. 비공개 필드가 있는 타입의 정의 모듈은 `pub fn to_json(c: Counter) -> str` 같은 함수로 변환을 제공할 수 있다.

WIT 규칙은 `wasm32-wasip2` 타깃에만 적용한다. [지금 WIT에 싣는 구조체](../design/codegen/wasm.md#interfaces-and-contracts)를 검사한다.

- **진입 모듈의 비제네릭 `pub struct`:** 공개 함수가 쓰지 않아도 WIT에 실리므로 검사한다. 오류는 구조체 선언 위치에 낸다.
- **다른 모듈의 `pub struct`:** 진입 모듈의 공개 선언에서 직접 또는 간접으로 도달할 때만 검사한다. 오류는 그 타입을 노출한 진입 모듈 선언의 위치에 낸다.

컴포넌트 안에서만 쓰는 구조체는 비공개 필드를 가질 수 있다. 진입 모듈에서는 구조체의 `pub`을 빼고, 다른 모듈의 구조체는 진입 모듈의 공개 선언에 노출하지 않는다. 호스트에 값을 넘기려면 모든 필드가 공개인 구조체로 변환한다.

### 적용하지 않는 타입

튜플 원소, `use c`로 가져온 C 구조체 필드는 지금처럼 접근할 수 있다. `Url`, `IoError`, `JsonError`, `ProcessOutput`의 필드와 `Id<T>`의 `index`, `generation`은 이미 공개 계약이므로 유지한다.

런타임이 배치를 정하는 `extern struct`는 [RFC-0026](0026-avocet-stdlib-and-builtin-bindings.md#내장-타입-extern-struct)이 정한다. 그 필드의 `pub`에도 이 RFC의 모듈 경계를 적용하며, 읽기 전용과 생성 금지 규칙은 RFC-0026을 따른다.

### 진단과 도구

새 진단 코드는 만들지 않는다. 접근 위반에는 비공개 심볼 접근 `E4011`을, WIT로 내보낼 수 없는 구조체에는 대상 미지원 `E4017`을 쓴다.

```text
error[E4011]: Field 'count' of 'app.h.Counter' is private; mark it 'pub' to access it here.
   | println(c.count)
   = private field cannot be accessed outside its defining module
```

- 리터럴에서 생략한 필드는 이름을 밝히고 정의 모듈의 함수로 값을 만들라고 안내한다.
- JSON은 접근할 수 없는 필드의 경로를 밝힌다.
- WIT 오류는 구조체와 비공개 필드의 이름을 밝힌다.
- 공개 범위를 넓히는 것은 작성자의 결정이므로 `pub`을 추가하는 패치를 자동 적용 대상으로 제안하지 않는다.
- LSP 자동 완성은 접근할 수 없는 필드를 제안하지 않는다. MCP의 심볼 조회는 필드의 공개 여부를 표시한다.

### 구현 영향

접근 검사는 HIR에서 끝나며 MIR, 런타임, 네이티브 백엔드는 바뀌지 않는다. 모듈 export의 필드에는 이미 `is_pub`이 있지만, 필드 접근과 리터럴 검사가 쓰는 [`StructFieldMeta`](../../crates/avocet-hir/src/lower.rs)에는 전달되지 않는다. 증분 검사의 [모듈 시그니처](../../crates/avocet-hir/src/incremental.rs)에는 필드의 `pub`이 이미 들어 있다.

파서는 구조체와 variant의 필드를 [`parse_struct_field`](../../crates/avocet-parser/src/parser.rs) 하나로 읽으므로 둘을 구분해야 한다. WIT 거부는 [`wit_export_errors`](../../crates/avocet-codegen-mlir/src/wit.rs)의 기존 검사에 더한다. 이 검사가 쓰는 HIR 구조체 필드에는 이미 `is_pub`이 있다.

상세 구조는 [필드 공개 범위 검사 설계](../design/frontend/struct-field-visibility.md)에 있다.

## Compatibility

**소스 호환성을 깨는 변경이다.** 다른 모듈의 `pub` 없는 필드를 쓰던 프로그램은 컴파일되지 않는다. 다음 프로그램은 한 모듈로 되어 있어도 컴파일되지 않는다.

- variant 필드에 `pub`을 쓴 프로그램
- 비공개 필드가 있는 구조체를 WIT로 내보내는 WASM 프로그램

적용 방식과 영향은 다음과 같다.

- **이관:** 공개하려던 필드에는 `pub`을 붙인다. 내부 필드였다면 정의 모듈에 접근 함수나 생성 함수를 추가한다. 의존 패키지의 필드라면 그 패키지를 고쳐야 한다. variant 필드의 `pub`은 진단의 삭제 패치를 적용하거나 직접 지운다. WIT로 내보내는 구조체는 모든 필드에 `pub`을 붙이거나, 내보내지 않도록 구조체의 `pub`을 뺀다.
- **저장소 영향:** 여러 모듈로 된 `.avo` 예제와 테스트(`examples/packages`, `examples/elm`, `tests/ui/modules`, `tests/workspaces`, `tests/enum`, `tests/aot_error_msg`)를 텍스트로 검색한 결과, 비공개 필드가 있는 `pub struct`는 없었다. Rust 테스트에 포함된 소스와 외부 패키지에 미치는 영향은 구현할 때 전체 테스트로 확인해야 한다.
  - variant 필드의 `pub`은 `.avo` 파일에는 없고, Rust 테스트에 포함된 소스 두 곳(`packages_docs_registry_and_build_cache_e2e.rs`, `wasm_wit_tests.rs`)에 있다.
  - WIT 거부로 [`solar`](../../examples/wasm/solar/src/main.avo)와 [`words`](../../examples/wasm/words/src/main.avo) 예제, `tests/wasm`의 `list_push_cow.avo`와 `narrow_boundary.avo`를 고쳐야 한다. `cli_check_target_e2e.rs`처럼 WASM을 검사하는 Rust 테스트의 소스도 고쳐야 한다.
- **적용 방식:** 경고 기간 없이 한 릴리스에서 바로 오류로 바꾸고 `CHANGELOG`에 이관 방법을 적는다.
- **이후의 호환성:** 비공개 필드의 이름과 타입은 공개 계약이 아니다. 다만 기본값 없는 비공개 필드를 처음 추가하면 외부 리터럴이 깨지고, 비공개 필드를 처음 추가하면 외부의 JSON 변환과 WIT 내보내기가 깨진다. 필드 타입은 `==` 지원 여부에도 영향을 준다.

## Alternatives

- **현재 동작을 유지하고 명세에 적는다.** 깨지는 코드는 없지만 내부 상태를 보호할 수 없고, 필드의 `pub`은 문서에만 영향을 준다.
- **필드를 기본 공개로 하고 `private`을 추가한다.** 기존 코드는 유지되지만 다른 선언과 기본값이 반대가 되고 키워드가 늘어난다.
- **패키지를 경계로 한다.** 패키지 안에서 편하지만 함수, 메서드와 경계가 달라진다. 필요하면 모든 선언에 적용할 별도 공개 범위로 제안한다.
- **비공개 필드가 있으면 외부 리터럴을 모두 금지한다.** 규칙은 단순하지만, 설정 구조체에 비공개 필드를 추가할 때마다 기존 리터럴이 깨진다.
- **JSON을 어디서나 허용한다.** 현재 동작과 같지만 `decode`로 비공개 상태를 위조할 수 있어 접근 규칙이 무력해진다.
- **variant 필드의 `pub`을 계속 받아들인다.** 깨지는 코드는 없지만, 구조체에서는 접근을 정하는 `pub`이 variant에서는 효과가 없어 오해를 부른다.
- **포매터가 variant 필드의 `pub`을 지운다.** 이관은 쉬워지지만, 구문 오류가 있는 파일은 포매팅하지 않는다는 원칙에 예외가 생긴다.
- **비공개 필드가 있는 구조체를 WIT로 계속 내보내거나 경고만 한다.** 기존 컴포넌트는 유지되지만 호스트가 비공개 값을 읽고 위조할 수 있다.
- **먼저 경고하고 다음 릴리스에서 오류로 바꾼다.** 패키지 작성자에게 고칠 시간을 주지만, 임시 진단이 필요하고 그동안 내부 상태가 보호되지 않는다.

## Unresolved Questions

없다. 경고 기간, WIT 내보내기, variant 필드의 `pub`은 승인하면서 [ADR-0031](../adr/0031-struct-field-visibility.md)로 확정했다.

## 관련된 별도 문제

이 RFC로 해결되지 않으며 따로 다뤄야 한다.

- **모듈을 넘는 생성에서 `invariant`가 검사되지 않던 결함은 고쳤다.** 이 RFC와 관계없는 구현 결함이며 [hotfix](../hotfix/completed/2026-12-25-imported-struct-invariant.md)에서 해결했다.
- **다른 모듈 타입의 연관 함수를 호출할 수 없던 결함은 고쳤다.** 비공개 필드가 있는 타입은 `h.Counter.new()` 같은 생성 함수를 제공한다([ADR-0029](../adr/0029-associated-function-calls.md)).

## Verification

완료 판단에는 다음 증거가 필요하다.

- 다른 모듈과 다른 패키지에서 비공개 필드의 읽기, 대입, 복합 대입, 중첩 대입, 필드의 변경 메서드 호출, `mut` 인자 전달이 정확한 위치의 `E4011`로 거부된다. 같은 식이 공개 필드와 정의 모듈에서는 통과한다.
- 리터럴 표의 세 경우를 일반 구조체와 제네릭 구조체에서 확인한다.
- 다른 모듈의 고유 `impl`과 트레이트 `impl`은 거부되고, 정의 모듈의 제네릭 함수는 외부 타입으로 구체화해도 통과한다.
- variant 필드의 생성과 `match`, 구조적 비교, 값 전달과 컬렉션 저장은 기존 결과를 유지한다.
- variant 필드의 `pub`은 `check`와 `fmt`에서 `E1020` 하나로 거부되고, 삭제 패치를 적용하면 통과한다. 구조체 필드의 `pub`은 계속 허용된다.
- 비공개 필드가 있는 구조체를 WIT로 내보내면 `wasm32-wasip2`의 `check`와 `build`가 같은 위치의 `E4017`로 거부한다. 진입 모듈과 다른 모듈의 구조체, 리스트나 다른 레코드를 거친 노출을 확인한다. 내보내지 않는 구조체와 모든 필드가 공개인 구조체는 통과하고, 네이티브 빌드에는 영향이 없다.
- JSON의 직접 호출, 제네릭 제약을 거친 호출, 중첩 구조체에서 허용과 거부를 모두 확인한다.
- C 구조체, 런타임 레코드, `Id<T>`의 기존 필드 접근이 유지된다.
- `check`, `test`, `run`, `build`(Debug, Release, WASM), LSP와 MCP가 같은 진단을 낸다. 필드의 `pub`을 바꾸면 증분 검사가 의존 모듈을 다시 검사한다.
- 기존 테스트 전체와 저장소의 예제가 통과한다. 수정이 필요했던 소스는 보고서에 기록한다.
- 영문·한국어 명세, 문법 설명, 진단 레퍼런스와 `CHANGELOG`를 구현과 같은 커밋에서 고친다.

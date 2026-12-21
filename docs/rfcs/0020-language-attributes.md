# RFC-0020 — Language Attributes

- **상태:** Accepted
- **작성일:** 2026-12-21
- **관련 구성 요소:** Lexer/Parser, Formatter, HIR 이름 해석·타입 검사, 진단, MIR 인라인 패스, Cranelift, MLIR/LLVM, WASM, 패키지 metadata, `avocet doc`, LSP, MCP, 증분 캐시
- **관련 작업:** LANG-6, [0.1.4 일정](../roadmap/schedule-0.1.4.md), [RFC-0010](0010-document-comments.md), [RFC-0019](0019-structural-value-comparison.md)

## Summary

선언에 붙이는 공통 Attribute 문법과 검증 체계를 도입하고, 그 위에 built-in Attribute 세 가지만 정의한다.

| Attribute | 분류 | 효과 |
| --- | --- | --- |
| `@inline` | Optimization Hint | 인라인 후보로 우선 고려하도록 요청한다. 결과는 보장하지 않는다. |
| `@deprecated` | API Metadata | 사용 위치에 사용 중단 예정 warning을 낸다. |
| `@experimental` | API Metadata | 사용 위치에 미안정 API warning을 낸다. |

조건부 컴파일(`@cfg`)은 이 RFC의 범위가 아니다. 사용자 정의 Attribute, 강제 인라인, warning 제어 문법, 검증형·ABI·형식 검증 Attribute도 도입하지 않는다.

## Motivation

현재 언어에는 함수의 인라인 의도, API의 사용 중단 예정 상태와 미안정 상태를 표시할 수단이 없다. 문서 주석으로 적어도 컴파일러가 검증하지 못하고, 호출자에게 일관된 진단을 낼 수 없으며, `avocet doc`·LSP·MCP가 같은 상태를 보여 줄 근거가 없다.

Attribute를 기능마다 따로 추가하면 문법, 인자 검증, 진단, 캐시 처리 방식이 갈라진다. 따라서 하나의 공통 문법과 검증 체계를 먼저 정하고, 이번에 필요한 세 Attribute만 그 위에 정의한다.

조건부 컴파일은 제외한다. Avocet은 플랫폼 차이를 표준 라이브러리, HAL, 런타임과 패키지 계층에서 추상화하고, CPU/GPU 실행 선택, 백엔드 선택과 안전성 검사 정책은 컴파일러와 런타임이 관리한다. 선언 단위 조건부 컴파일은 target마다 다른 공개 API, 검사되지 않는 비활성 본문, manifest feature 체계를 함께 요구하므로 One-Obvious-Way와 플랫폼 독립성에 맞지 않는다. 조건부 컴파일이 반드시 필요한 구체적인 사례가 확인되면 별도 RFC에서 필요성과 대안을 검토한다.

## Proposed Design

### 설계 원칙

- **한 가지 형식:** Attribute는 `@name` 또는 `@name(key: value, ...)` 형식 하나로 쓴다.
- **닫힌 집합:** 컴파일러가 아는 built-in만 허용한다. 알 수 없는 이름과 인자는 오류다.
- **의미 불변:** 이번 Attribute는 평가 순서, 소유권, COW, 트랩, 계약, 타입 레이아웃과 ABI를 바꾸지 않는다.
- **힌트와 계약의 구분:** 최적화 힌트는 컴파일러가 무시할 수 있다. 향후 검증형 Attribute는 사용자의 선언만으로 참으로 간주하지 않는다.
- **필요한 단계까지만 유지:** metadata는 그것을 소비하는 컴파일 단계까지만 전달한다.

### 문법

`@`는 현재 렉서에서 알 수 없는 문자(`E1001`)이므로 새 토큰으로 추가해도 기존 소스와 충돌하지 않는다.

```ebnf
AttributedDecl = { Attribute } Decl ;
Attribute      = "@" IDENT [ "(" [ AttrArg { "," AttrArg } [ "," ] ] ")" ] ;
AttrArg        = IDENT ":" AttrValue ;
AttrValue      = STRING_LIT ;
```

- Attribute는 적용 대상 선언 바로 앞에 쓴다. `pub`, `async`, `extern` 같은 선언 키워드보다 앞에 둔다.
- Attribute 이름과 인자 이름은 대소문자를 구분한다. `@Inline`은 알 수 없는 Attribute다.
- 인자는 `key: value` 형식의 이름 있는 인자만 허용한다. 위치 인자는 없다. 이 형식은 구조체 리터럴 필드와 `ffi.callback(f, user_data: N)`의 이름 있는 인자와 같다.
- 이번 RFC의 인자 값은 문자열 리터럴뿐이다. 이스케이프는 기존 문자열 리터럴 규칙을 재사용한다. 보간(`{...}`)은 금지한다. 삼중 따옴표 문자열은 허용한다.
- 함수 호출, 이름 참조, 연산식 등 그 밖의 식은 인자로 쓸 수 없다. 상수 이름도 허용하지 않는다.
- 인자 없는 Attribute에 빈 괄호를 쓴 `@inline()`은 잘못된 인자 오류다. 인자가 모두 선택적인 Attribute는 괄호를 생략하고 `@deprecated`로 쓴다. 이 규칙으로 같은 의미의 철자가 하나만 남는다.
- 이름 있는 인자의 순서는 의미에 영향을 주지 않는다.

정적으로 거부하는 경우와 오류 범주는 다음과 같다. 진단 코드는 [진단](#진단)에 있다.

| 경우 | 범주 |
| --- | --- |
| `@` 뒤 이름 없음, `:` 대신 `=` 사용, 값 없음, 닫히지 않은 괄호 | 기존 구문 오류 (`E1021`, `E1023`, `E1025`) |
| 알 수 없는 Attribute 이름 | 알 수 없는 Attribute |
| 알 수 없는 인자 이름, 문자열이 아닌 값, 보간 문자열, 잘못된 버전 문자열, `@inline()` | 잘못된 인자 |
| 허용되지 않는 적용 대상 | 지원하지 않는 적용 대상 |
| 같은 선언에 같은 Attribute 두 번 | 중복 Attribute |
| 한 Attribute에 같은 인자 두 번 | 중복 인자 |

### 문서 주석과 Formatter

[RFC-0010](0010-document-comments.md)의 문서 주석은 Attribute를 사이에 두고도 다음 선언에 연결된다. Attribute는 일반 주석처럼 연결을 끊지 않는다. `avocet fmt`의 정규 형식은 다음과 같다.

```avo
/// Parses a value.
@deprecated(since: "0.2.0", replacement: "parse_fast", note: "Use the faster parser")
@inline
pub fn parse(input: str) -> Value {
    ...
}
```

- 문서 주석, Attribute, 선언 순으로 둔다. Attribute는 한 줄에 하나다.
- 여러 Attribute는 이름의 사전순으로 정렬한다. 이번 RFC에서는 `@deprecated`, `@experimental`, `@inline` 순이다. 현재 Attribute는 작성 순서가 의미에 영향을 주지 않으므로 정렬해도 의미가 바뀌지 않는다.
- 인자는 Attribute별 표준 순서로 정렬한다. `@deprecated`는 `since`, `replacement`, `note`, `@experimental`은 `since`, `note` 순이다.
- 한 줄 폭을 넘으면 인자를 한 줄에 하나씩 쓰고 마지막 인자 뒤에 쉼표를 둔다.
- 문자열 값의 철자는 보존한다.
- 주석을 보존한다. Attribute나 인자 앞 또는 같은 줄 뒤에 있는 주석은 정렬할 때 그 Attribute나 인자와 함께 움직인다.
- 중복 Attribute와 중복 인자를 제거하거나 합치지 않는다. 정렬 뒤에도 모두 남기며, 중복 진단은 컴파일러가 낸다.

Formatter round-trip은 정규 형식을 바꾸지 않아야 한다.

### 적용 대상

| 적용 대상 | 현재 문법 | `@inline` | `@deprecated` | `@experimental` |
| --- | --- | --- | --- | --- |
| 함수 | `FnDecl` | 허용 | 허용 | 허용 |
| 고유 메서드 | `impl T` 안의 `FnDecl` | 허용 | 허용 | 허용 |
| Trait 메서드 선언 | `trait` 안의 `FnSignature` | 금지 (본문 없음) | 허용 | 허용 |
| Trait 구현 메서드 | `impl Trait for T` 안의 `FnDecl` | 허용 | 금지 | 금지 |
| 외부 시그니처 | `ExternFnDecl` | 금지 (본문 없음) | 허용 | 허용 |
| 구조체 및 타입 | `StructDecl`, `EnumDecl` | 금지 | 허용 | 허용 |
| Trait | `TraitDecl` | 금지 | 허용 | 허용 |
| 모듈 | 선언 문법 없음 (파일이 모듈) | 금지 | 제외 | 제외 |
| 상수 | `ConstDecl` | 금지 | 허용 | 허용 |
| 필드 | `StructField` | 금지 | 제외 | 제외 |
| Enum variant | `EnumVariant` | 금지 | 제외 | 제외 |
| 매개변수 | `Param` | 금지 | 금지 | 금지 |
| 지역 변수 | `let` | 금지 | 금지 | 금지 |
| 일반 표현식 | 람다 포함 | 금지 | 금지 | 금지 |
| 그 밖의 선언 | `UseDecl`, `ImplDecl`, `TestDecl` | 금지 | 금지 | 금지 |

- 표에서 "금지"와 "제외"는 모두 지원하지 않는 적용 대상 오류다. "제외"는 이번 범위에서 빼고 별도로 검토할 대상이다.
- `@inline`은 인라인할 수 있는 본문이 있는 선언에만 적용한다. 본문 없는 trait 메서드 시그니처와 `extern fn`은 대상이 아니다. `async fn`도 본문이 있으므로 허용한다.
- `@deprecated`와 `@experimental`은 `pub` 선언, 내보내지 않은 모듈의 `pub` 선언(패키지 내부 공개)과 비공개 선언에 모두 적용할 수 있다.
- **Trait 메서드:** API 상태는 trait의 메서드 선언에 둔다. 구현체는 그 상태를 바꿀 수 없으므로 `impl Trait for T` 안의 메서드에 두 Attribute를 쓰면 오류다. 구현 메서드를 통한 호출(`user.show()`)과 제네릭 제약을 통한 호출(`x.show()`, `x: T`, `T: Display`)은 trait 메서드 선언의 상태로 경고한다. 구현 메서드를 정의하는 것 자체는 사용 위치가 아니므로 경고하지 않는다. trait 자체가 deprecated이면 `impl Trait for T`의 trait 참조가 사용 위치다.
- **Trait 기본 구현 메서드:** 현재 문법에서 trait 안에는 시그니처만 올 수 있다. 기본 구현 메서드가 도입되면 본문이 있으므로 `@inline`을 허용한다. 이 RFC는 기본 구현 메서드를 도입하지 않는다.
- **`extern fn`:** 컴파일러가 호출 가능한 심볼로 등록하지 않는 문서용 선언이다. 두 상태는 `avocet doc`과 API metadata에만 반영한다. 이 선언을 위한 별도의 호출 진단 경로는 추가하지 않는다.
- **모듈:** 선언 문법이 없으므로 이번 범위에서 제외한다. 이를 위해 모듈 선언 문법이나 파일 수준 Attribute 문법을 도입하지 않는다.
- **필드와 enum variant:** 이번 범위에서 제외한다. enum variant는 패턴 매칭과 exhaustive 검사에서 쓰이므로 그 규칙과 함께 별도로 검토한다.
- Attribute 지원만을 위해 새 선언 종류를 도입하지 않는다.

### 공통 Attribute 모델

Attribute를 문자열 metadata 목록으로 다루지 않는다. 파서는 이름, 인자, source span을 보존한 AST 노드를 만들고, HIR 검증 단계는 built-in 등록표를 사용해 각 Attribute를 의미 있는 타입 값으로 바꾼다.

등록표의 항목은 다음 정보를 갖는다.

| 항목 | 내용 |
| --- | --- |
| 이름 | `inline`, `deprecated`, `experimental` |
| 분류 | Optimization Hint 또는 API Metadata |
| 허용 대상 | 위 적용 대상 표 |
| 인자 | 이름, 값 종류(문자열, 패키지 버전), 필수 여부, 정규 순서 |

검증 결과는 선언별 HIR metadata로 남는다.

```text
InlineHint            : 있음/없음
ApiStatus.deprecated  : { since?, replacement?, note?, attr_span }
ApiStatus.experimental: { since?, note?, attr_span }
```

등록표는 고정된 built-in 집합만 갖는다. 사용자 등록 경로, 플러그인, 반영(reflection) API는 만들지 않는다.

향후 분류는 다음과 같다. 이번 RFC는 앞의 둘만 구현하며 나머지를 위한 코드나 추상화를 미리 만들지 않는다.

| 분류 | 예시 | 이 RFC |
| --- | --- | --- |
| Optimization Hint | `@inline`, `@cold` | `@inline`만 |
| Optimization Directive | `@noinline` | 제외 |
| API Metadata | `@deprecated`, `@experimental` | 둘 다 |
| Verified Contract | `@pure`, `@noalloc`, `@total` | 제외 |
| ABI / Representation | `@repr`, `@align` | 제외 |
| Formal Verification | `@verify`, `@lemma` | 제외 |

### `@inline`

```avo
@inline
fn square(x: i64) -> i64 {
    return x * x
}
```

`@inline`은 인자 없는 최적화 힌트다.

- Attribute가 없는 함수는 컴파일러가 인라인 여부를 자동으로 결정한다. 현재는 [MIR `inline` 패스](../design/mir/optimization-pipeline.md)와 LLVM이 결정한다.
- `@inline`은 해당 함수를 인라인 후보로 우선 고려하도록 요청한다. 실제 인라인 여부는 컴파일러와 백엔드가 정한다.
- 강제 인라인, 성능 향상, 코드 크기 감소를 보장하지 않는다.
- 인라인 의도는 HIR에서 MIR 함수 metadata로 전달한다. 백엔드가 각자 소스 Attribute를 다시 해석하지 않는다.
- 다음 경우를 일관되게 처리한다.
  - **재귀 함수:** 힌트를 받지만 재귀 호출 자체를 무한히 펼치지 않는다.
  - **함수 값:** 함수 값으로 얻은 간접 호출은 인라인하지 않을 수 있다. 직접 호출 위치의 힌트는 유지한다. 함수 값의 크기와 ABI는 바뀌지 않는다.
  - **제네릭:** 힌트는 각 단형화 인스턴스에 전달된다.
  - **모듈 간 호출:** 다른 모듈 함수의 힌트는 그 함수의 interface metadata에 남는다. 호출하는 쪽이 본문을 볼 수 없는 경로에서는 힌트를 적용하지 못할 수 있으며, 이 제약을 백엔드별 지원 범위에 기록한다.
  - **`async fn`:** 허용한다. 현재 MIR `inline` 패스가 다루지 않는 경우 힌트를 무시하며 별도의 경고를 내지 않는다. 비동기 실행 의미론과 ABI는 바뀌지 않는다. 적용 여부는 백엔드별 지원 범위에 기록한다.
- 인라인 여부에 따라 평가 순서, 소유권, MVS 배타적 접근 검사, Perceus `dup`/`drop`, COW, 정수·인덱스 트랩, `requires`/`ensures` 검사, 진단 위치와 ABI가 달라지면 안 된다.

`@noinline`, `@inline(always)`, `@inline(never)`는 이번 범위에서 제외한다. `@inline(...)`처럼 인자를 붙이면 알 수 없는 인자 오류다.

백엔드별 전달 방식은 다음을 제안한다. 정확한 휴리스틱은 상세 설계에서 정한다.

| 경로 | 전달 방식 |
| --- | --- |
| 공통 MIR | `inline` 패스가 `@inline` 함수를 자동 후보보다 우선해 검토한다. 크기·재귀 상한은 유지한다. |
| Cranelift JIT·Debug/AOT | 공통 MIR 패스의 결과를 사용한다. Cranelift 자체의 인라인 지원 여부는 상세 설계에서 조사한다. |
| LLVM Release | MIR 결과에 더해 LLVM 함수에 `inlinehint`를 붙인다. `alwaysinline`으로 바꾸지 않는다. |
| WASM | 현재 지원 경로에서 공통 MIR 결과를 사용한다. 추가 전달 여부는 상세 설계에서 조사한다. |

실제 인라인 적용 여부는 백엔드별 IR 또는 기계어로 확인한다. 성능 향상을 주장하는 경우 재현 가능한 벤치마크를 함께 남긴다.

### `@deprecated`

```avo
@deprecated(since: "0.2.0", replacement: "parse_fast", note: "Use the faster parser")
fn parse(input: str) -> Value {
    ...
}
```

기존 API를 유지하면서 사용 중단 예정 상태를 표시한다. 인자는 모두 선택적이다.

| 인자 | 의미 | 검증 |
| --- | --- | --- |
| `since` | Deprecated 상태가 시작된 패키지 버전 | 패키지 버전 문자열 규칙 |
| `replacement` | 권장 대체 API | 비어 있지 않은 문자열 |
| `note` | 추가 설명 | 문자열 |

- `since`는 Avocet 컴파일러 버전이 아니라 선언을 소유한 패키지의 버전이다. 툴체인과 함께 배포되는 표준 라이브러리는 툴체인 버전을 기준으로 한다.
- `since`는 패키지 버전 문자열의 형식만 검증한다. 매니페스트가 없는 단일 파일에도 같은 형식 검사를 적용한다. 현재 패키지 버전과 비교하지 않으므로 현재 버전보다 큰 값도 허용하며, 버전 비교로 Attribute의 효과를 켜거나 끄지 않는다.
- 현재 [매니페스트 명세](../spec/package-manifest.ko.md)는 `version`을 문자열로만 정의하고, 구현의 유일한 형식 검사는 레지스트리 배포 경로 검사(비어 있지 않음, `.`·`..` 아님, ASCII 영숫자와 `-`, `_`, `.`, `+`만 허용)다. `since`는 이 검사를 공통 함수로 재사용하며, 매니페스트 명세가 버전 형식을 더 엄격하게 정하면 그 규칙을 함께 따른다.
- `replacement`는 안내 문자열이다. 대체 심볼을 해석하거나 자동 수정 패치를 만들지 않는다. 이는 별도 기능으로 남긴다.

진단 정책은 다음과 같다.

- 선언 자체에는 경고하지 않는다.
- 같은 모듈, 같은 패키지, 외부 패키지에서 참조하면 경고한다.
- 함수와 메서드 호출, 함수 값 획득, 타입 참조(타입 주석, 구조체 리터럴, enum variant 경로, trait 제약과 `impl ... for`), 상수 참조를 포함한다.
- deprecated 선언의 본문 안에서 다른 deprecated API를 참조해도 경고한다. 별도의 억제 규칙은 두지 않는다.
- 별칭과 재노출은 원본 선언의 metadata를 보존한다. 현재 언어의 별칭은 `use ... as`뿐이며, 이를 거친 참조도 원본 선언 기준으로 경고한다.
- 같은 사용 위치에는 경고 종류별로 한 번만 경고한다. 하나의 사용 경로(`lib.OldType.make()`)가 deprecated 요소를 여러 개 지나면 하나의 진단으로 합치고, 각 선언의 위치, `since`, `replacement`, `note`를 모두 남긴다. 서로 다른 사용 위치의 경고는 각각 낸다.
- 경고의 주 위치는 사용 위치이고, 각 원본 선언 위치는 보조 위치다. AI-JSON의 `secondary` 위치를 사용한다.

API 제거 시점과 호환성 유지 기간은 패키지와 릴리스 정책을 따른다. 표준 라이브러리는 [API 호환성 설계](../design/stdlib/api-compatibility.md)의 규칙을 따른다.

### `@experimental`

```avo
@experimental(since: "0.1.5", note: "The API may change")
pub fn query_stream() -> Stream {
    ...
}
```

안정화되지 않은 API를 표시한다. 인자는 모두 선택적이다.

| 인자 | 의미 | 검증 |
| --- | --- | --- |
| `since` | Experimental 상태가 시작된 패키지 버전 | 패키지 버전 문자열 규칙 |
| `note` | 추가 설명 | 문자열 |

- 사용은 기본으로 허용하고 사용 위치에 warning을 낸다. 참조 종류, 별칭, 중복 방지와 위치 정보 규칙은 `@deprecated`와 같다.
- 명시적 opt-in을 요구하지 않는다. 패키지 feature나 컴파일러 feature gating과 연결하지 않는다.
- 실험적 언어 문법이나 미지원 기능을 활성화하지 않는다. 언어 의미론, 타입 레이아웃과 ABI를 바꾸지 않는다.
- 안정화와 Attribute 제거는 패키지 유지관리자가 정한다. 안정 API와 같은 버전 호환성을 보장하지 않는다.

`@deprecated`와 `@experimental`은 한 선언에 함께 쓸 수 있다. 두 상태는 독립적이며, 사용 위치에는 deprecated와 experimental 진단을 각각 하나씩 낸다. 경로 통합 규칙도 경고 종류별로 적용한다.

### 최적화와 안전성

- 최적화 힌트는 무시해도 프로그램 결과가 같다.
- 안전성 계약을 약화하는 Attribute는 도입하지 않는다. `@unchecked`, `@no_bounds_check`, `@no_overflow_check`, `@no_rc`, `@no_cow`, 검증되지 않은 `@noalias`와 `@assume`이 여기에 해당한다.
- 정수 오버플로, 인덱스 범위, 메모리 안전성과 그 밖의 필수 검사는 컴파일러가 안전성을 증명한 경우에만 제거한다. `@inline`은 이 증명의 근거가 되지 않는다. 인라인 뒤에 드러난 정보로 컴파일러가 증명한 경우는 기존 규칙대로 제거할 수 있다.
- MVS, Perceus, COW와 [검사 정수 산술](0007-checked-integer-arithmetic.md) 의미론을 그대로 유지한다.

### 컴파일 단계와 metadata

| Attribute | AST | HIR | MIR | Backend | Package metadata |
| --- | --- | --- | --- | --- | --- |
| `@inline` | 유지 | 검증 후 유지 | 함수 metadata | 필요 시 전달 (LLVM `inlinehint`) | 모듈 간 힌트가 필요한 경우 유지 |
| `@deprecated` | 유지 | 검증 후 유지, 사용 위치 진단 | 불필요 | 불필요 | 유지 |
| `@experimental` | 유지 | 검증 후 유지, 사용 위치 진단 | 불필요 | 불필요 | 유지 |

- Attribute 검증과 API 상태 진단은 HIR 이름 해석·타입 검사 단계에서 수행한다. 백엔드 선택 이전이므로 `check`, `build`, `test`, LSP, MCP가 같은 진단을 낸다.
- 함수 값으로 참조하면 참조 위치에서 경고한다. 원본 선언을 정적으로 알 수 없는 간접 호출에는 경고하지 않는다. 이를 위해 함수 값의 크기나 ABI를 바꾸지 않는다.

### 진단

기존 공통 진단 체계와 AI-JSON 형식을 사용한다.

Attribute 전용 범주는 오류 다섯 가지와 경고 두 가지다. 일반 구문 오류는 기존 코드(`E1021` 필요한 토큰 없음: `@` 뒤 이름이나 `:`, `E1023` 값 없음, `E1025` 닫히지 않은 괄호)를 재사용한다. Warning은 빌드를 실패시키지 않는다.

[`code.rs`](../../crates/avocet-diag/src/code.rs)는 `E`/`W` 접두사와 관계없이 네 자리 번호를 한 번만 쓴다(`W4013`, `W4019`). 4000번대에서 쓰지 않은 가장 작은 번호부터 다음과 같이 배정한다. 구현할 때 `code.rs`와 [진단 코드](../reference/diagnostics.md) 표에 함께 등록한다.

| 코드 | 범주 | 포함하는 경우 |
| --- | --- | --- |
| `E4020` | 알 수 없는 Attribute | 등록되지 않은 이름, 대소문자가 다른 이름 |
| `E4021` | 잘못된 Attribute 인자 | 알 수 없는 인자 이름, 잘못된 값 종류, 보간 문자열, 잘못된 버전 문자열, 인자 없는 Attribute의 빈 괄호 |
| `E4022` | 지원하지 않는 적용 대상 | 적용 대상 표의 "금지"와 "제외" |
| `E4023` | 중복 Attribute | 한 선언에 같은 Attribute 두 번 이상 |
| `E4024` | 중복 인자 | 한 Attribute에 같은 인자 두 번 이상 |
| `W4025` | Deprecated API 사용 | `@deprecated` 선언 참조 |
| `W4026` | Experimental API 사용 | `@experimental` 선언 참조 |

Attribute 전용 warning 제어 체계는 만들지 않는다. 현재 CLI에는 warning 억제나 warning-as-error 기능이 없다. `@allow`, `@warn`, `@deny`와 warning-as-error 정책이 필요하면 별도 RFC에서 공통 기능으로 설계한다.

### 패키지와 개발 도구

| 도구 | 처리 |
| --- | --- |
| Package metadata | 공개 선언의 `ApiStatus`를 interface metadata에 포함해 외부 패키지의 사용 위치 진단에 쓴다. |
| `avocet doc` | HTML과 `llms.txt`에 상태, 시작 버전, 대체 API, 설명을 표시한다. |
| `avocet fmt` | 위 정규 형식으로 출력한다. |
| LSP | 사용 위치 warning에 deprecated 태그를 붙이고, 완성 목록과 hover에 상태를 표시한다. |
| MCP | `avocet_check`가 같은 진단을 내고, 심볼 조회가 상태 정보를 반환한다. |
| `avocet check`/`build`/`test` | 같은 HIR 검증 결과를 사용한다. |

### 증분 컴파일과 캐시

- `@inline` 변경은 해당 함수와 그 함수를 인라인할 수 있는 호출자의 MIR 최적화와 코드 생성 결과를 무효화한다.
- `@deprecated`·`@experimental` 변경은 해당 선언을 참조하는 모든 모듈의 진단, API metadata, 문서와 IDE 결과를 무효화한다.
- API 상태만 바뀐 경우 코드 생성 결과를 재사용할 수 있도록 API 상태를 코드 생성 캐시 키와 분리한다.
- 진단과 metadata 캐시 키에는 API 상태를 반드시 포함한다. 이전 진단이나 metadata를 잘못 재사용하면 안 된다.

## Compatibility

- 현재 소스에서 `@`는 문자열 밖에서 쓸 수 없으므로 기존 프로그램의 의미는 바뀌지 않는다.
- 이 RFC를 지원하지 않는 컴파일러는 `@`를 `E1001`로 거부한다. 지원하는 컴파일러는 알 수 없는 Attribute를 오류로 거부해 오타를 숨기지 않는다.
- `@inline`을 붙이거나 빼도 프로그램 결과와 ABI는 같다. 바뀔 수 있는 것은 성능과 코드 크기뿐이다.
- `@deprecated`·`@experimental`을 붙이면 사용하는 쪽에 warning이 생기지만 기본 빌드 성공 여부는 바뀌지 않는다.
- 패키지 interface metadata 형식에 API 상태가 추가되므로 캐시 형식 버전을 올린다.

## Alternatives

- **문서 주석 규약만 사용:** 파서 변경이 없지만 컴파일러가 검증하지 못하고 사용 위치 진단을 낼 수 없다.
- **Rust식 `#[...]` 문법:** 익숙하지만 Avocet은 주석과 경로에 다른 기호를 쓰며, `@name(key: value)`가 기존 이름 있는 인자 형식과 더 가깝다.
- **`@inline`을 강제 인라인 지시로 정의:** 사용자 의도를 강하게 반영하지만 백엔드 간 같은 동작을 보장하기 어렵고 코드 크기와 결합된다.
- **`@experimental`을 opt-in으로만 허용:** 사용 통제는 강해지지만 feature 전파와 의존 관계 의미를 함께 설계해야 하며 이번 범위를 넘는다.
- **`@cfg` 도입:** target별 선언 선택이 가능하지만 target마다 다른 공개 API, 검사되지 않는 비활성 본문과 manifest feature 체계를 함께 요구한다. 플랫폼 차이는 표준 라이브러리, HAL, 런타임과 패키지 계층에서 다룬다.

## Unresolved Questions

없음. 2026-12-21 검토에서 다음을 결정하고 본문에 반영했다.

| 질문 | 결정 | 반영 위치 |
| --- | --- | --- |
| 모듈 대상 | 이번 범위에서 제외. 모듈 선언·파일 수준 Attribute 문법을 도입하지 않는다. | [적용 대상](#적용-대상) |
| Trait 구현 메서드 | 상태 Attribute는 trait 메서드 선언에만 허용하고 구현 메서드에서는 금지한다. 구현체를 통한 호출도 trait 선언의 상태로 경고한다. `@inline`은 본문 있는 구현 메서드에 허용한다. | [적용 대상](#적용-대상) |
| `extern fn` | 상태 Attribute를 허용해 문서와 API metadata에 반영한다. `@inline`은 금지한다. 별도의 호출 진단 경로는 추가하지 않는다. | [적용 대상](#적용-대상) |
| `async fn`의 `@inline` | 허용한다. 인라이너가 다루지 않으면 경고 없이 무시한다. | [`@inline`](#inline) |
| Enum variant | 필드와 함께 제외하고 패턴 매칭·exhaustive 검사와 함께 별도로 검토한다. | [적용 대상](#적용-대상) |
| `since` 검증 | 형식만 검사한다. 단일 파일에도 적용하고, 현재 버전보다 큰 값도 허용한다. | [`@deprecated`](#deprecated) |
| 중첩 경로 경고 | 한 사용 경로에서는 경고 종류별로 하나의 진단에 합치고 각 선언의 정보를 보존한다. | [`@deprecated`](#deprecated) |
| 진단 코드 | 오류 다섯 범주와 경고 두 범주를 채택하고 구문 오류는 기존 코드를 재사용한다. | [진단](#진단) |
| Formatter | Attribute는 이름의 사전순, 인자는 표준 순서로 정렬하고 주석과 중복을 보존한다. | [문서 주석과 Formatter](#문서-주석과-formatter) |

## Verification

승인 뒤 다음을 검증한다. 결과와 미지원 범위는 보고서에 기록한다.

**문법과 의미 분석**

- 정상·잘못된 Attribute 문법, 인자 타입과 값, 알 수 없는 Attribute와 인자, 중복 Attribute와 인자
- 적용 대상 표의 모든 허용·금지·제외 조합. trait 구현 메서드의 상태 Attribute 거부와 구현체·제네릭 제약을 통한 trait 메서드 호출 경고 포함
- 진단의 정확한 source span
- `since` 형식 검사: 매니페스트 있는 패키지, 단일 파일, 현재 버전보다 큰 값
- 문서 주석 연결과 Formatter round-trip. Attribute·인자 정렬, 주석 보존, 중복 보존

**인라인 최적화**

- `@inline` 유무에 따른 프로그램 결과 동일성
- 재귀 함수, 함수 값, 제네릭 단형화, 모듈 간 호출, 경고 없이 힌트를 무시하는 `async fn`
- 평가 순서와 트랩, `requires`/`ensures` 보존
- MVS, COW, Perceus 소유권 계약 보존
- 백엔드별 실제 인라인 적용 증거(MIR 통계, LLVM IR, 기계어)
- 성능과 코드 크기 회귀

**API 상태와 진단**

- 직접 호출, 같은 모듈·같은 패키지·외부 패키지 참조
- 함수 값, 타입, 상수 참조와 `use ... as` 별칭
- 경로 하나에 여러 상태 요소가 있을 때 경고 종류별 통합과 각 선언 정보 보존, 다른 사용 위치의 독립 경고
- 사용 위치와 원본 선언 위치
- `extern fn` 상태의 문서·API metadata 반영
- 두 상태를 함께 쓴 선언
- warning이 있어도 기본 빌드 성공
- Package metadata, `avocet doc`, LSP, MCP 결과
- 증분 컴파일과 캐시 무효화, 상태만 바뀐 경우의 코드 생성 재사용

**백엔드**

- Cranelift JIT, Cranelift Debug/AOT, 실제 LLVM Release, 현재 지원되는 WASM 경로에서 같은 결과와 같은 진단
- LLVM Release 검증에서 Cranelift fallback 결과를 LLVM 성공으로 간주하지 않는다.
- 백엔드별 인라인 지원 범위와 제한을 기록한다.

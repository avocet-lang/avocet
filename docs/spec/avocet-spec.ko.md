---
uri: avocet://spec/compact
spec_version: 0.4.24-ko
language: avocet
file_extension: .avo
cli: avocet
phase1_freeze: v0.1.0-alpha.2
phase2_release: v0.1.0-beta.1
phase3a_release: v0.1.0-beta.2
phase3b_release: v0.1.0-beta.3
phase4a_release: v0.1.0-beta.4
target: AI Coding Agents (Vibe Coding / MCP)
approx_tokens: ~4,500
---

# Avocet 언어 압축 명세서 (Compact Specification)

Avocet은 정적 타입·네이티브 컴파일·이기종(CPU, WASM, GPU) 언어다. Python의 간결함, Rust의 메모리 안전성, C의 실행 속도를 결합하되 **명시적 라이프타임(`'a`)과 가비지 컬렉터(GC)가 없다.**

> 본 문서는 영문본과 동일한 언어 계약을 스스로 정의하는 독립 명세이다. 영문과 한국어 본문은 같은 구조와 예외 코드를 공유하며 함께 검토한다.

## 1. 핵심 원칙 (Golden Rules)

1. **중괄호 블록, 세미콜론 생략:** 블록은 반드시 `{}`로 감싸며 문장 끝 `;`은 쓰지 않는다.
2. **경로 구분자는 `.` (점):** 모듈·열거형·연관 함수 모두 `.`을 사용한다(`std.fs`, `Unit.Celsius`). `::`는 문법 오류다.
3. **논리 연산자는 단어:** `and`, `or`, `not`을 사용한다(`&&`, `||`, `!` 금지).
4. **함수 경계 명시, 내부 추론:** 함수 매개변수와 값을 반환하는 함수의 반환 타입을 명시한다. `()`를 반환하는 함수는 `-> ()`를 생략할 수 있다. 지역 변수(`let`)는 타입을 추론한다.
5. **암묵적 형변환 금지:** 모든 숫자·타입 변환은 생성자 형태로 명시한다(`f64(x)`, `i64(u)`).

---

## 2. 기본 문법 및 타입 치트시트

| 개념 | Avocet 문법 | 비고 |
| :--- | :--- | :--- |
| 불변 / 가변 변수 | `let x = 10` / `let mut y = 0` | 기본 불변 |
| 구조 분해 | `let (a, b) = pair` / `let (x, (y, _)) = f()` | 튜플·이름·`_` 패턴을 중첩해 쓸 수 있다. 매치되지 않을 수 있는 패턴(`Some(v)`, 베리언트, 리터럴)은 `E4012`이며 `match`를 써야 한다 |
| 상수 | `const MAX: u32 = 100` | 타입 명시 필수. 선언 순서와 관계없다. `const A: i64 = B * 2`를 `B`보다 먼저 쓸 수 있다. 자기 자신에 의존하는 상수는 `E4007`이다. 옵션 상수는 `none`이나 상수 값을 담는다 |
| 기본 타입 | `i8..i64`, `u8..u64`, `f32`, `f64`, `bool`, `str` | UTF-8 문자열. 정수 리터럴은 타입 범위 안이어야 한다(`E4001`). 리터럴 바로 앞의 `-`는 리터럴의 일부이므로 `-9223372036854775808`은 `i64` 최솟값이다. 정수 산술과 정수 변환(64비트 부호 있는·없는 변환 및 실수→정수 포함)은 아래 규칙에 따라 범위를 검사한다 |
| 컬렉션 | `[T]` (리스트), `{K: V}` (맵), `(A, B)` (튜플) | 리터럴 `[1, 2]`, `{"a": 1}`, 빈 맵 `{:}`. 원소가 하나인 튜플은 `(T,)`이고, `(x)`가 `x`이듯 `(T)`는 괄호로 묶은 `T`다 |
| 문자열 보간 | `"val={x}, fmt={y:.2}"` | 중괄호 보간 기본 지원 (`{{`/`}}` 이스케이프). `{...}` 안에 문자열 리터럴 사용 가능 (`"{xs.join(",")}"`) |
| 문자열 이스케이프 | `\n` `\r` `\t` `\0` `\"` `\'` `\\` `\{` `\}`, `\x41`, `\u{AC00}` | `\xHH`는 ASCII(`00`–`7F`)만 나타낸다. `\u{...}`는 유니코드 스칼라 값을 16진수 1~6자리로 쓴다. 그 밖의 이스케이프는 `E1005`다. `\0`은 일반 문자지만 C에서는 그 위치가 문자열 끝이다(`as_c_str`) |
| Optional | `T?` (`Option<T>` 축약), 값은 `none` | `null`/`nil`/`None` 금지. `T?`를 기대하는 자리(바인딩, 인자, 필드, 반환, 분기)의 `T` 값은 `Some(value)`가 되며, 식은 `T`를 기대 타입으로 검사한다(`let n: u8? = 5`, `let xs: [i64]? = []`). `T`가 옵션이어도 같다. `(i64?)?` 자리의 `i64?` 값은 한 번 감싸므로 저장된 `none`과 없는 값이 구분되고, 리터럴 `none`은 가장 바깥의 `none`이다. 직접 쓴 `Ok(value)`, `Err(value)`, `Some(value)`의 payload도 이런 자리다. 이미 있는 `Result<T, E>`, 리스트, 튜플, 맵은 안쪽이 옵션인 타입으로 바꾸지 않는다(`E4001`). `==`의 피연산자는 감싸지 않는다. 옵션 함수 값은 `(fn(i64) -> i64)?`로 쓴다 |
| Result | `Result<T, E>` (`Ok(v)` / `Err(e)`) | 모든 실패 경로 명시 (`.map`, `.map_err`) |
| 중첩 | 8,192단계까지 | 블록, 식, 타입, 패턴이 다른 것 안에 있으면 한 단계가 늘고, 이어 쓴 연산자, 호출, 필드(`a + b + c`, `x.f().g()`)도 하나마다 한 단계씩 늘어난다. 더 깊은 코드는 `E1031`이다 |
| 람다 | `\|a, b\| a + b`, `\|\| expr`, `\|x\| { ... }` | 양방향 타입 추론 지원 |
| 함수 값 | `fn(State, Msg) -> State`; `update`, `ident<i64>`, `ui.text<Msg>`, `Msg.Set`, `\|x\| x + k` | 함수, 타입 인자를 명시한 제네릭 함수, 다른 모듈의 공개 함수, 튜플 variant 생성자, 람다를 값으로 쓴다. 시그니처가 하나인 동기 표준 라이브러리 함수도 값이다(`std.path.normalize`). `std.math.sqrt`는 기대하는 부동소수점 타입을 따르고, 없으면 `f64`다. `std.json.stringify`처럼 여러 타입을 받는 함수는 `E4001`이며, 호출하는 클로저를 쓴다. 인자·반환·캡처에는 모든 값 타입을 쓸 수 있고, 간접 호출의 소유권 규칙은 직접 호출과 같다. 매개변수 타입 앞의 `mut`는 함수 타입의 일부다(`fn(mut i64)`). 호출할 때는 가변 변수, 필드, 원소, Map 항목을 넘기며 그 자리의 값이 바뀐다. `mut` 인자의 규칙(`E2041`, `E2042`)도 같다. `mut` 매개변수가 있는 함수도 이 타입의 값이다(`let step = increment`). `fn(mut i64)`와 `fn(i64)`는 다른 타입이다(`E4001`). 타입을 적지 않은 클로저 매개변수는 기대하는 함수 타입의 `mut`를 따른다. `xs.map(\|x: mut i64\| ...)`처럼 기대하는 타입에 `mut`가 없는 자리에 클로저를 바로 적으면 값을 받아 자기 복사본을 바꾼다. 레코드(제네릭 레코드 포함), enum 페이로드, 리스트, 맵, 튜플, 옵션에 함수 값을 저장할 수 있다. 필드에 저장한 함수 값은 `app.update(s, m)`이나 `(app.update)(s, m)`으로 호출한다. 같은 타입에서 함수 값 필드와 이름이 같은 메서드는 `E4004`다. 함수 값은 동등 비교와 출력을 지원하지 않는다 |
| 모듈·가시성 | `use std.http` / `use std.json as j` | 모듈 간 접근에는 `pub`이 필요하다(`E4011`). CLI에 `.avo` 경로를 직접 넘기면 `use geo.shapes`는 진입 파일 디렉터리를 기준으로 `geo/shapes.avo`를 찾는다. 현재 매니페스트 빌드에서 `use geo`는 의존 패키지의 진입 모듈을 가리킨다. 다른 모듈의 타입은 모듈 이름이나 별칭으로 한정한다(`sh.Box`, `sh.Shape.Dot(p)`). 해석할 수 없는 `use`는 보통 `E4002`다. LSP와 MCP의 Git 의존성 잠금·캐시 진단은 [패키지 안내](../guides/avocet-pkg.md#잠금-파일이-바뀌는-시점)를 따른다. |
| 빌드·실행 | `avocet build [--release] [--allow-cranelift-fallback]` / `avocet run [--release] [--allow-cranelift-fallback] [-- ARGS]` | Debug는 Cranelift AOT를 사용한다. 호스트 네이티브 실행 파일 Release는 `async` 코루틴과 `task.scope`를 포함한 모든 함수를 MLIR과 LLVM `-O3`로 컴파일하고 `llvm-modules=i/m`과 `llvm-fns=k/n`을 보고한다. LLVM 컴파일러가 없거나 하강할 수 없는 함수가 있으면 기본값으로 실패(종료 코드 2)하며 원인 목록과 설치·설정 안내를 출력한다. `--allow-cranelift-fallback`을 지정하면 경고와 함께 혼합 LLVM/Cranelift 또는 전체 Cranelift 대체를 허용한다(작업 공간에서는 모듈마다 LLVM 오브젝트를 만들고 미지원 함수를 `모듈.함수`로 표시한다). 비호스트 `--target`, `--emit-obj`, `--fat`/`--strict-gpu`는 기존 Cranelift 경로를 유지한다. |
| 진입점 | `pub fn main()` / `pub fn main() -> i32` | 매개변수 없음: 인자는 `std.env.args()`로 읽는다. 반환한 `i32`가 종료 코드이며, `std.process.exit(code)`로 일찍 끝낼 수 있다. `main`은 `async`일 수 있고, 그 밖의 매개변수·타입 매개변수·반환 타입은 `E4001`이다 |
| API 시그니처 | `pub extern fn read_text(path: str) -> Result<str, str>` | 최상위 메타데이터 선언. `avocet doc`은 `pub` 선언을 포함한다. [표준 라이브러리의 선언](#외부-함수-선언)은 내장 구현에 연결된다 |
| 패키지 관리 | `Avocet.toml`, `Avocet.lock`, `avocet pkg <init\|add\|lock\|tree>` | 로컬 및 Git 의존성, 멀티 패키지 워크스페이스, 네이티브 C 라이브러리 설정 |
| 정규 포매터 | `avocet fmt <paths> [--check]` | 멱등 AST 기반 One-Obvious-Way 포매터. 문장·필드 등 형제 항목 사이의 빈 줄 하나는 시각적 구분으로 보존하며, 여러 빈 줄은 하나로 줄인다. 최상위 선언 사이에는 빈 줄 하나를 두되, 연속된 `use`나 연속된 `const`는 원래 빈 줄이 있을 때만 하나를 둔다. 주석 앞뒤의 빈 줄도 하나로 줄여 보존하지만, 여는 괄호 바로 뒤와 닫는 괄호 바로 앞, 문서 주석과 그 선언 사이의 빈 줄은 없앤다. 줄바꿈이 모두 CRLF인 파일은 CRLF를 유지한다. 괄호로 묶인 항목 사이에 줄을 차지하는 주석이 있으면 항목마다 한 줄로 쓰고 주석을 그 항목 옆에 둔다. 뒤따르는 주석을 뺀 줄이 100자를 넘으면 그 줄의 바깥쪽 목록부터 항목마다 줄을 나누고 끝에 쉼표를 붙인다. `Ok(Report { ... })`처럼 유일한 인자가 목록으로 끝나면 안쪽 목록을 나눈다. 연산식과 문자열은 나누지 않는다 |

### 패키지·워크스페이스 매니페스트

`Avocet.toml`은 제한된 TOML을 쓴다: 테이블·점 테이블, 따옴표 문자열, 문자열 배열, 의존성 inline table, `#` 주석을 허용한다. 숫자·불리언·단일 따옴표 문자열·`[[native.build]]` 외의 테이블 배열·테이블 밖 키는 허용하지 않는다. `[package]`, `[workspace]` 중 하나 이상이 필요하며 `[dependencies]`, `[native]`, `[[native.build]]`만 추가로 쓸 수 있다. 네이티브 테이블은 `[package]`가 필요하므로 workspace만 있는 매니페스트에는 둘 수 없다.

`[package]`에서 `name`은 필수이며 `std`와 `std.`으로 시작하는 이름은 쓸 수 없다. `name` 외에 `version`은 `"0.1.0"`, `edition`은 `"2026"`, `entry`는 `src/main.avo`가 없으면 `src/lib.avo`, `exports`는 `[]`가 기본값이다. 패키지 모듈 이름에서 `-`는 `_`로 바뀐다. `[workspace].members`는 매니페스트 기준 패키지 디렉토리 배열이고 각 회원은 자신의 `[package]`를 갖는다. `default-member`(`default_member` 동일시)는 `--package` 생략 시 `build`·`run`의 기본 회원을 정한다. 루트가 두 테이블을 모두 갖으면 루트 자체도 회원이다. `check`·`test`는 모든 회원을 처리하고 의존 패키지는 회원으로 포함하지 않는다.

`[dependencies]`의 값은 버전 문자열 또는 `path`를 갖거나 `git`과 선택 항목 `tag`를 갖는 테이블이다. `path`나 `git` 중 하나는 필요하고 의존 패키지의 `name`은 키와 같아야 한다. Git 의존성은 버전 태그가 가리키는 커밋이다. 버전 태그는 `MAJOR.MINOR.PATCH`이며 앞에 `v`, 뒤에 시험판 표기를 붙일 수 있다. `tag`를 생략하면 처음 잠글 때 가장 높은 정식 버전 태그를 고르고, `branch`와 `rev`는 오류다. registry가 활성화되기 전에는 버전만 지정한 의존성을 거부한다. 경로는 선언 매니페스트 디렉토리 기준이다. `Avocet.lock`은 Git 패키지의 태그와 커밋을 기록한다.

`[native]`와 `[native.windows]`, `[native.linux]`, `[native.macos]`는 `libs`, `lib-dirs`, `include-dirs`, `runtime-files`를 받는다. 각 경로는 선언 매니페스트를 기준으로 하며 타겟이 Windows·Linux·macOS이면 타겟 테이블을 선택한다(`check --target <TRIPLE>`과 `build --target <TRIPLE>`은 지정 타겟, `--target` 없는 `check`·`test`·`run`은 host 타겟). 목록은 기본 테이블 뒤에 플랫폼 테이블 순서로 붙으며 중복은 처음 위치를 유지한다. `libs`를 지정하면 C 헤더에서 추론한 라이브러리 이름을 대체한다. 각 패키지의 설정은 전이적으로 합성되고 정적 링크를 위해 의존 패키지 순서를 따른다. `-l`, `-L`, `-I` 명령줄 옵션은 매니페스트 설정 뒤에 더해지고 `-l`은 헤더 기본값도 대체한다. `build`는 runtime 파일을 출력 옆에 복사하고 `run`·JIT는 설정된 라이브러리 경로에서 찾는다. 의존 패키지 외로 나가는 native 경로는 금지하고 활성 타겟 경로는 존재해야 한다. 다른 패키지가 같은 runtime 파일 이름을 제공하면 내용이 같아야 한다. WASM은 native linking과 C import를 지원하지 않는다. 잘못된 키·타입·패키지 이름·없는 경로·충돌하는 동일 이름 runtime 파일은 진단 오류다.

`[[native.build]]` 항목 하나는 `build`, `run`, `test`가 패키지의 C 또는 C++ 소스로 만드는 공유 라이브러리 하나다. `name`, `language`(`"c"` 또는 `"cpp"`. `"cpp"`는 `.c` 파일도 받는다), `kind = "shared"`, `sources`는 필수이고 `include-dirs`, `defines`, `standard`(`"c11"`, `"c17"`, `"c++17"`, `"c++20"`), `libs`, `platforms`는 선택이다. 다른 설정이 없어도 프로그램이 이 라이브러리를 링크하고 `build`가 출력 옆에 복사한다. Windows에서는 MSVC, Linux에서는 GNU 도구 체인으로 호스트용만 빌드한다. `check`, `doc`, `pkg`, `build --emit-obj`, 언어 서버, MCP 서버는 컴파일러를 실행하지 않는다. 키와 규칙은 [매니페스트 표준](package-manifest.ko.md#6-nativebuild)에 있다.

### 문서 주석

문서 주석은 `///` 행 주석과 `/** ... */` 블록 주석이다. 공백과 빈 줄만 사이에 있는 연속 문서 주석은 같은 어휘 범위에서 다음 선언에 붙는다. 중간에 일반 주석이 끼면 붙지 않는다. `////`와 `/***`는 추가 표시까지 문서 내용에 포함한다. 내용은 프로그램 동작에 영향을 주지 않는 Markdown 메타데이터다. `avocet fmt`는 주석을 보존하고 연결된 선언 바로 앞에 둔다. `avocet doc`은 문서화된 공개 API를 HTML과 `llms.txt`에 담고, 문서 주석이 없어도 시그니처는 표시한다. 원시 HTML은 이스케이프하며, 링크와 이미지는 상대 URL과 `http`, `https`, `mailto`만 활성화한다. `//!`와 `/*! ... */`는 모듈 문서 주석이 아니다.

### 선언 Attribute

> **상태:** [RFC-0020](../rfcs/0020-language-attributes.md)대로 구현되었고 Cranelift JIT, Debug/AOT, LLVM Release, WebAssembly에서 검증했다. 결과는 [w8 검증 보고서](../reports/release-validation/0.1.4-w8-language-attributes.md)에 있다.

Attribute는 `@name` 또는 `@name(key: value, ...)` 형식으로 선언과 그 `pub`, `async`, `extern` 키워드 앞에 한 줄씩 쓴다. 문서 주석이 가장 앞에 오며 Attribute를 사이에 두어도 선언에 연결된다. 이름과 인자 이름은 대소문자를 구분한다. 인자는 이름 있는 인자만 쓰며 순서는 자유다. 값은 보간 없는 문자열 리터럴이고 일반 이스케이프를 따른다. 호출, 이름, 그 밖의 식은 인자가 될 수 없다. 아래 built-in만 존재하며 사용자 정의 Attribute와 조건부 컴파일은 없다.

| Attribute | 인자 | 적용 대상 | 효과 |
| :--- | :--- | :--- | :--- |
| `@inline` | 없음 | 본문이 있는 함수와 메서드(`async fn`, trait 구현 메서드 포함) | 인라인을 우선 고려하도록 요청한다. 무시될 수 있는 힌트이며 결과, 평가 순서, 소유권, 트랩, 계약, ABI를 바꾸지 않는다 |
| `@deprecated` | `since`, `replacement`, `note` (모두 선택) | 함수, 고유 메서드, trait 메서드 선언, `extern fn`, 구조체, enum, trait, `const` | 사용할 때마다 `W4025` 경고. 선언 자체는 경고하지 않는다 |
| `@experimental` | `since`, `note` (모두 선택) | `@deprecated`와 같음 | 사용할 때마다 `W4026` 경고. opt-in이나 feature 설정이 필요 없다 |

- `since`는 선언을 소유한 패키지의 버전이다(표준 라이브러리는 툴체인 버전). 패키지 버전과 같은 형식만 검사하며 현재 버전과 비교하지 않는다.
- 사용에는 같은 모듈·같은 패키지·다른 패키지에서의 호출, 함수 값, 타입 참조(주석, 리터럴, variant 경로, trait 제약, `impl ... for`)와 `const` 읽기가 포함된다. `use ... as` 별칭은 원본 선언으로 보고한다. 구현체나 제네릭 제약을 통한 trait 메서드 호출은 trait 메서드 선언의 상태로 보고하므로 trait 구현 메서드에는 `@deprecated`·`@experimental`을 쓸 수 없다. 사용 경로 하나는 경고 종류별로 최대 한 번 보고하며 관련 선언의 위치와 인자를 모두 포함한다. 경고는 빌드를 실패시키지 않는다. `check`, `build`, `run`, `test`는 두 진단 형식 모두에서 경고를 보고하며, 작업 공간 빌드를 캐시에서 재사용할 때도 보고한다. `run`은 컴파일러 진단을 표준 오류에 써서 표준 출력에는 프로그램 출력만 남긴다([CLI 레퍼런스](../reference/cli.md#진단-출력)).
- 두 상태 Attribute는 한 선언에 함께 쓸 수 있다. 모듈, 필드, enum variant, 매개변수, 지역 변수, 식, `use`, `impl`, `test`에는 Attribute를 쓸 수 없다.
- 오류: 알 수 없는 Attribute `E4020`, 잘못된 인자(알 수 없는 이름, 문자열이 아니거나 보간된 값, 잘못된 버전, 빈 `()`) `E4021`, 지원하지 않는 적용 대상 `E4022`, 중복 Attribute `E4023`, 중복 인자 `E4024`. 잘못된 구문은 기존 코드를 쓴다: 이름이나 `:`가 없으면 `E1021`, 값이 없으면 `E1023`, 닫히지 않은 괄호는 `E1025`.
- `avocet fmt`는 Attribute를 한 줄에 하나씩 이름순으로 정렬하고 인자를 위 표의 순서로 정렬한다. 주석을 보존하며 중복을 제거하지 않는다.

```avocet
/// Parses a value.
@deprecated(since: "0.2.0", replacement: "parse_fast", note: "Use the faster parser")
@inline
pub fn parse(input: str) -> i64? {
    return input.trim().parse_int()
}
```

### 첫 줄 shebang

`.avo` 소스의 바이트 오프셋 0에서 `#!`로 시작하는 줄을 LF·CRLF 또는 EOF까지 주석처럼 처리한다. 앞에 공백, UTF-8 BOM 또는 다른 줄이 있으면 `#!`에 기존 어휘 규칙을 적용한다. 포매터는 줄 내용을 파일 시작 위치에 보존하고, 진단은 원본 소스 위치를 사용한다. Avocet 도구는 이 줄의 내용을 명령이나 옵션으로 해석하지 않는다. CLI 실행 진입점은 `avocet run`이다.

### 패키지 모듈과 공개 범위

매니페스트 빌드에서는 `use`로 같은 패키지의 `.avo` 파일을 가져올 수 있다. 로컬 import에서는 패키지 진입 파일이 있는 디렉터리를 기준으로 점으로 구분된 경로를 해석한다. 하위 모듈에서 `use`를 사용할 때도 이 기준을 적용한다. `[package].entry`를 지정하면 해당 파일의 디렉터리를 기준으로 삼는다.

선택 항목인 `[package].exports` 배열에는 외부 패키지에 공개할 모듈의 전체 점 경로를 적는다. 목록을 생략하거나 비워 두면 모든 하위 모듈은 패키지 내부에서만 접근할 수 있다. 진입 모듈은 기존대로 `use pricing`으로 가져올 수 있다. 공개 모듈에서도 다른 모듈이 접근할 수 있는 항목은 `pub`으로 선언한 항목이다. 공개 목록에 있는 모듈은 진입 모듈에서 가져오지 않아도 컴파일 대상에 포함한다.

```toml
[package]
name = "pricing"
version = "0.1.0"
exports = ["amounts"]
```

진입 파일이 `src/lib.avo`라면 외부 패키지는 `use pricing.amounts`로 `src/amounts.avo`를 가져올 수 있다. `src/internal.avo` 같은 파일은 해당 모듈 경로를 공개 목록에 추가하기 전까지 `pricing` 패키지 내부에서만 접근할 수 있다.

`use` 경로의 첫 부분이 가져오는 쪽에서 참조할 수 있는 의존 패키지 이름과 일치하면, 전체 경로를 그 패키지에서 해석한다. `use pricing.amounts`는 `pricing` 패키지의 공개 목록에서 `amounts`를 찾는다. 하위 모듈이 없거나 비공개이면 오류를 내며, 가져오는 쪽에 로컬 `pricing/amounts.avo`가 있어도 탐색하지 않는다. 일치하는 패키지 이름이 없을 때 로컬 경로를 탐색한다. 표준 라이브러리와 FFI import는 기존 규칙을 적용한다.

공개 시그니처에는 비공개 타입을 쓸 수 없다(`E4028`). `pub fn`, `pub` 메서드, `pub trait`의 모든 메서드에서 매개변수와 반환 타입을 검사하며, 리스트·맵·튜플·옵션·`Result`·함수 타입·타입 인자 안에 있는 타입도 포함한다. 대상 타입이 비공개이거나 비공개 타입 인자를 가진 `impl`의 메서드는 다른 모듈이 호출할 수 없으므로 제외한다. 타입 매개변수는 비공개 타입이 아니며, `pub extern fn` 메타데이터는 검사하지 않는다. 이 규칙은 모든 타깃에서 같다. 타입을 `pub`으로 공개하거나 함수에서 `pub`을 뺀다.

```avocet error=E4028
struct Row { id: i64 }

pub fn first(rows: [Row]) -> i64 {   // E4028: `Row`가 비공개
    return rows[0].id
}
```

구조체 필드도 `pub`이 없으면 정의한 모듈에서만 이름으로 쓸 수 있다(`E4011`). 읽기, 대입, 메서드 호출의 수신자, `mut` 인자, 구조체 리터럴에 같은 규칙을 적용한다. 권한은 코드를 작성한 모듈로 정하므로, 다른 모듈은 `impl`을 작성해도 비공개 필드에 접근할 수 없다. 값 전체의 전달, 저장, `==` 비교는 어디서나 할 수 있다.

```avocet
pub struct Counter {
    count: i64          // 이 모듈에서만 이름으로 쓴다
    pub tag: i64 = 0
}
```

다른 모듈의 구조체 리터럴은 기본값이 있는 비공개 필드를 생략해야 한다. 기본값이 없는 비공개 필드가 있으면 다른 모듈은 리터럴로 값을 만들 수 없으므로(`E4011`), 정의 모듈이 생성 함수를 제공한다.

enum variant의 필드는 enum과 공개 범위가 같으며 `pub`을 쓸 수 없다(`E1020`).

WASM 컴포넌트가 내보내는 구조체에는 비공개 필드가 있을 수 없다(`E4017`). 진입 모듈의 제네릭이 아닌 `pub struct`와, 진입 모듈의 공개 선언이 사용하는 다른 모듈의 구조체가 해당한다. 호스트가 WIT record의 모든 필드를 읽고 쓸 수 있기 때문이다.

패키지 모듈 간 함수 호출은 네이티브 빌드에서 지원한다. 현재 WebAssembly 빌드는 이런 호출을 만나면 하향 변환 오류를 보고한다.

`impl`에서 `self` 없이 선언한 함수는 타입에 속하며 타입 이름으로 부른다(`Point.origin()`, `lib.Counter.new()`). 값에 이어 부르거나(`p.origin()`), `self`가 있는 메서드를 타입으로 부르거나(`Point.moved()`), 타입 매개변수로 부르면 `E4008`이다. 제네릭 타입의 타입 인자는 인자와 기대 타입에서 추론한다. 직접 적을 때는 함수 이름 뒤에 쓰고(`Box.empty<i64>()`) 타입의 매개변수를 먼저 적는다. 타입과 이름이 같은 지역 변수, 상수, 함수가 있으면 그 이름은 타입을 가린다. enum의 variant와 같은 이름의 함수는 선언할 수 없다(`E4004`). 공개 여부, 기본 인자, `await`, 계약식의 규칙은 다른 함수와 같다.

트레이트 구현은 트레이트 메서드의 `self`와 모든 매개변수의 타입과 `mut`를 그대로 따른다(`E4001`). 한 타입은 `impl` 블록을 나누어도 이름마다 고유 메서드 하나, 트레이트마다 구현 하나만 가진다(`E4004`). 타입 이름에는 선언과 같은 수의 타입 인자를 적는다(`E4003`). 제네릭 트레이트의 구현은 타입 인자를 쓴다(`impl Convert<str> for Celsius`). 트레이트의 타입 매개변수는 그 인자를 뜻한다. 타입 인자가 달라도 같은 트레이트의 구현이므로 한 타입에 하나만 둘 수 있다. 제약에는 제네릭 트레이트를 쓸 수 없다(`E4003`). 한 타입이 구현한 여러 트레이트가 같은 이름의 메서드를 선언할 수 있다. 제약(`T: Named`)을 통한 호출은 그 트레이트의 메서드를 부른다. 타입에 직접 호출하면 고유 메서드를 부르며, 고유 메서드가 없고 여러 트레이트가 선언했으면 `E4008`이다.

트레이트는 모든 종류의 타입에 구현할 수 있다. 구조체와 enum, 다른 모듈과 표준 라이브러리의 타입, 내장 타입(`i64`, `str`), 내장 형태(`[T]`, `{K: V}`, `T?`, `Result<T, E>`, 튜플, 함수 타입), 타입 인자를 정한 제네릭 타입(`impl Tag for Box<i64>`)이 대상이다. 모든 타입을 한 번에 대상으로 삼을 수는 없다(`impl<T> Tag for T`, `E4001`). 트레이트 없이 메서드를 선언하려면 프로그램이 정의한 이름 있는 타입이어야 한다(`E4001`). 구현은 타입이 대상과 맞고 타입 인자가 구현의 제약을 만족할 때 적용된다. 이름이 같으면 내장 메서드가 트레이트 메서드보다 앞선다. 제약을 통한 호출은 이때도 트레이트의 메서드를 부른다. 직접 또는 간접으로 사용하는 모듈이 이미 그 타입에 구현한 트레이트를 다시 구현하거나, 그런 모듈 둘을 함께 사용하면 `E4004`다.

제네릭 함수, 자체 타입 매개변수가 있는 메서드, 제네릭 impl의 메서드는 프로그램이 사용하는 타입 인자 조합마다 한 번씩 컴파일한다. `ui.text<Msg>("x")`나 `mid.wrap(user)`처럼 다른 모듈이나 패키지에서 호출하면서 호출하는 쪽의 타입을 쓰는 경우도 같다. 각 인스턴스는 정의한 모듈이 컴파일하므로 그 모듈의 비공개 항목을 사용할 수 있다. 인스턴스는 모든 인자를 빌려서 받는다. `f<T>(x: T)` 안의 `f([x])`처럼 점점 커지는 타입으로 자신을 다시 부르는 제네릭 함수는 인스턴스가 끝없이 필요하므로 `E4031`이다. 타입 인자의 중첩이 64단계를 넘거나 타입이 1,024개를 넘게 모이면 이 오류를 표시한다.

인자로 정해지지 않는 타입 인자는 기대 타입에서 정한다. 기대 타입은 `let` 타입 주석, `return`, 매개변수, 구조체 필드, 리스트 원소, `if`·`match` 분기, 기본값에서 온다. 기대 타입은 중첩 호출 안쪽까지 전달되므로, `ui.Node<Msg>`를 반환하는 함수에서 `return ui.column([ui.text("a")])`는 `column<Msg>`와 `text<Msg>`를 호출한다. 리스트·튜플·옵션 값 안의 인자도 타입 매개변수를 정하고(`first([1, 2])`, `left((x, 1))`, `or_else(none, 4)`), 리스트의 한 원소가 나머지 원소의 타입을 정할 수 있다(`column([text("a"), button("b", Msg.Inc)])`). 인자가 우선하며, 인자의 타입이 기대 타입과 충돌하면 `E4001`이다. 어느 것으로도 정해지지 않는 타입 매개변수는 그 이름을 밝힌 `E4001`(`Cannot infer type parameter 'M' of 'text' ...`)이며, 타입 인자를 적는 패치를 함께 제안한다. 제네릭 enum variant(`Node.Text("x")`, `Node.Empty`)와 제네릭 구조체 리터럴(`Box { items: [] }`)도 같으므로, 바인딩에 타입을 적거나 타입 인자를 명시한다. 다른 모듈의 제네릭 함수 제약(`lib.first_name`의 `T: Named`)은 그 모듈의 트레이트로 대조하므로, 호출하는 쪽에서 `lib.Named`를 구현한 타입도 제약을 만족한다. 구조체와 enum의 타입 인자는 타입을 적거나 값을 만드는 모든 곳에서 선언의 제약을 만족해야 하며(`E4014`), `impl<T> Ranked<T>`는 `Ranked`가 `T`에 선언한 제약을 쓸 수 있다. `impl`의 제약은 그 안의 모든 메서드에서 성립하며, 이 메서드를 호출하려면 타입 인자가 제약을 만족해야 한다(`E4014`).

타입 주석이 없는 `let`의 값이 타입 일부를 열어 두면(`none`, `Ok(x)`, `Err(e)`, `[]`, `{:}`), 나머지는 타입을 기대하는 사용처에서 정한다. 사용처는 대입, `return`, 꼬리 식, 타입 주석이 있는 `let`, 인자, 구조체 필드, 튜플·리스트 원소, enum payload, 바인딩이 합류하는 `if`·`match` 분기다. 따라서 `Id<Item>?`를 반환하는 함수에서 `let out = none` 뒤의 `return out`은 `out`을 `Id<Item>?`로 저장한다. 타입이 열려 있을 때 만든 복사본(`let copy = out`)도 같은 타입을 갖는다. `T?` 자리의 일반 값은 `Some(value)`로 감싸지므로 바인딩은 `T?`가 아니라 `T`를 갖는다. 어느 사용처도 타입을 정하지 않는 바인딩에는 타입을 적는다.

기본값이 있는 매개변수와 필드(`size: i64 = base_size()`, `items: [i64] = []`)는 생략할 수 있다. 기본값은 선언한 타입의 일반 식이다. 다른 매개변수, `?`, 자기 자신은 쓸 수 없다. 값을 생략한 호출이나 생성마다 주어진 값을 평가한 뒤 기본값을 다시 평가한다. 기본값의 이름은 선언한 모듈에서 해석한다. 따라서 다른 모듈의 함수·메서드·구조체·구조체 variant의 기본값은 그 모듈의 비공개 항목을 쓸 수 있고, 호출하는 쪽의 같은 이름의 항목으로 바뀌지 않는다. 다른 모듈의 기본값은 `check`, `test`, 네이티브 빌드에서 동작한다.

### 외부 함수 선언

문서에 함수 시그니처를 기록하려면 파일 최상위에서 `[pub] extern [async] fn`을 사용한다. 시그니처에는 제네릭 매개변수, 반환 타입, `requires`·`ensures` 절을 넣을 수 있다. 시그니처나 마지막 계약 절에서 선언을 마치며, 함수 본문과 세미콜론은 생략한다.

```avocet
pub extern fn read_text(path: str) -> Result<str, str>
pub extern async fn get_json<T: Deserialize>(url: str) -> Result<T, str>
pub extern fn sleep(d: Duration)
```

`avocet doc`은 공개 시그니처와 계약 내용을 문서에 포함한다. 프로그램에 쓴 이 선언은 메타데이터이므로 호출 가능한 심볼을 등록하거나 계약을 실행하지 않는다. 내장 API를 호출하려면 `use std.fs`처럼 해당 표준 라이브러리 모듈을 가져온다. C와 Python의 함수는 각각 `use c`와 `use py`로 가져온다. [제로 코스트 C / Python FFI](#7-제로-코스트-c--python-ffi)

표준 라이브러리의 소스에서는 같은 선언이 툴체인의 구현에 연결된다. `use std.*`는 항상 툴체인에 내장된 소스에서 해석하며, 프로그램의 `std/` 폴더나 패키지가 대신할 수 없다. `std` 모듈이 `pub`으로 선언하지 않은 함수와 타입은 존재하지 않는다(`E4002`). 연결된 함수의 `requires`와 `ensures`는 일반 함수의 계약과 같은 규칙으로 검사하며(`E3012`, `E3013`), 위반은 프로그램의 호출 위치를 가리킨다. 비동기 함수는 처음 실행될 때 `requires`를, 정상 완료할 때 `ensures`를 검사한다.

`extern struct`는 툴체인이 값의 배치를 정하는 타입이다. 표준 라이브러리에서만 선언할 수 있다(`E4036`).

```text
pub extern struct Id<T> {
    pub index: u32
    pub generation: u32
}
```

이 타입의 값은 표준 라이브러리의 함수와 메서드만 만든다. 필드는 읽기 전용 속성이며, 리터럴 생성, 필드 대입, 구조체 패턴으로 분해하는 것은 `E4037`이다. `std.arena`의 `Pool`과 `Id`, `std.time`의 `Duration`과 `Instant`, `std.net`, `std.http`, `std.db`의 핸들, `std.tensor.Tensor`가 해당한다. `std.url.Url`, `std.io.IoError`, `std.json.JsonError`, `std.process.ProcessOutput`은 일반 `pub struct`다.

### 제어 흐름 및 데이터 정의

```avocet
pub struct User {
    pub id: u64
    pub name: str
    pub age: u8 = 0            // 기본값 지원
    invariant age <= 150       // 생성할 때와 `age`가 바뀔 때 검증
}

pub enum Status {
    Active
    Suspended(str)
}

pub enum Maybe<T> {              // 제네릭 enum: `Maybe.Just(5)`의 타입은 `Maybe<i64>`
    Just(T)
    Nothing
}

pub struct Box<T> {
    value: T
}

pub trait Display {
    fn show(self) -> str
}

impl Display for User {
    fn show(self) -> str {
        return "{self.name} (#{self.id})"
    }
}
```

```avocet fragment=statements
let b = Box<str> { value: "a" } // 구조체 리터럴의 명시적 타입 인자
let mut t = (1, "one")
t.0 = 2                          // 튜플 원소 대입(공유 중이면 copy-on-write)

// if와 match는 값을 반환하는 표현식
let msg = match status {
    Status.Active       => "ok"
    Status.Suspended(r) => "blocked: {r}"
}

for item in items { println(item) }
for i in start..end by step { println(i) } // 끝을 포함하지 않는 정수 범위
while n > 0 { n -= 1 }
```

정수 범위는 반열림 범위이며 `step` 방향에서 `end`에 도달하기 전의 값을 포함한다. `start`, `end`, 명시적 `step`은 같은 구체 정수 타입이어야 하고 기본 step은 `1`이다. 리터럴 0 step은 타입 검사 오류이며 동적 0 step은 반복 시작 시 트랩한다. 음수 step은 부호 있는 정수에서만 허용한다. 방향이 맞지 않거나 양 끝이 같으면 빈 범위다. `enumerate()`는 인덱스 0부터 시작하는 `(i64, item)` 쌍의 소유 목록을 즉시 만든다. 리스트와 범위는 각 원소를, Map은 순서가 보장되지 않는 방문 순서의 `(key, value)`를 `item`으로 사용한다.

### 기본 라이브러리 (`std.core`, `std.collections`, `std.arena`, `std.fs`, `std.path`, `std.time`, `std.env`, `std.io`, `std.process`)

내장 메서드는 `use` 없이 쓴다. `value.clone()`은 모든 값 타입에서 독립된 값을 반환하며, 타입이 직접 선언한 `clone`이 있으면 그 메서드를 호출한다. 리스트 `push`, `pop`, `insert`, `remove`, `clear`는 copy-on-write로 수신자를 변경한다. 요소를 제거한 `pop()`과 `remove(index)`는 `Some(value)`를 반환하고, 빈 리스트이거나 범위 밖 index면 `none`을 반환한다. `insert(index, value)`는 `0..=len`를 허용하며 범위 밖에서는 트랩을 발생시킨다. `clear()`는 unit을 반환한다. 이 메서드는 Cranelift JIT, Cranelift Debug/AOT, LLVM Release와 WASM에서 지원한다. 다른 리스트 메서드는 새 값을 반환한다. `map`, `filter`, `count`, `fold`는 트랩이나 관찰된 태스크 취소로 실행이 끝나지 않는 한 모든 원소를 방문하고, `find`, `any`, `all`은 결과가 정해지는 첫 원소에서 멈춘다. 이 메서드들은 즉시 리스트 순서대로 실행하며 방문한 원소마다 클로저를 정확히 한 번 호출한다. 빈 리스트에서 `map`과 `filter`는 `[]`, `count`는 `0`, `find`는 `none`, `any`는 `false`, `all`은 `true`, `fold`는 초깃값을 반환한다. `fold`는 각 호출의 결과를 다음 호출의 누적 상태로 넘기고 마지막 상태를 반환한다. 클로저가 원본 변수를 바꿔도 순회하는 원소, 순서와 길이는 달라지지 않는다. 호출 안에 직접 쓴 클로저는 감싼 함수의 지역 변수를 읽고 `mut` 변수를 바꿀 수 있으며, 바꾼 값은 다음 호출과 메서드 이후의 코드에서 보인다. 감싼 코드가 `await`를 쓸 수 있는 곳에서는 클로저도 쓸 수 있고, 한 호출이 끝난 뒤에 다음 원소를 처리한다. 클로저의 `return`은 호출 안에 직접 쓴 클로저와 클로저 값에서 모두 그 클로저의 현재 호출만 끝낸다. 호출 안에 직접 쓴 클로저에는 `?`를 쓸 수 없다(`E4015`). 없는 메서드를 호출하면 `E4008`이 나며, 다른 언어에서 흔히 쓰는 이름(`length` → `len`, `to_uppercase` → `to_upper`)에는 안전한 이름 변경 패치가 붙습니다.

| 수신자 | 메서드 |
| :--- | :--- |
| `str` | `len`, `is_empty`, `contains`, `starts_with`, `ends_with`, `find(s) -> i64?`, `trim`, `trim_start`, `trim_end`, `to_upper`, `to_lower`, `replace(from, to)`, `repeat(n)`, `split(sep) -> [str]`, `lines`, `chars`, `slice(start, end)`(바이트 오프셋), `compare(s) -> i64`, `parse_int() -> i64?`, `parse_float() -> f64?`, `pad_left(width, fill)`, `pad_right(width, fill)`. `<`/`<=`/`>`/`>=`로 문자열을 비교합니다 |
| 숫자 | `to_str`, `abs`, `min(x)`, `max(x)`, `clamp(lo, hi)`. 부동소수점은 `to_fixed(digits)`와 `sqrt()`도 지원합니다 |
| `[T]` | `len`, `is_empty`, `push`, `pop() -> T?`, `insert(index, value)`, `remove(index) -> T?`, `clear()`, `get(i) -> T?`, `first`, `last`, `contains`, `index_of -> i64?`(둘 다 `==`로 비교), `slice(start, end)`, `concat`, `reversed`, `sorted`(숫자·`bool`·`str`), `sort_by(\|a, b\| a < b)`(안정 정렬), `sum`, `min`/`max -> T?`, `join(sep)`(`[str]`), `enumerate() -> [(i64, T)]`, `map`, `filter`, `any`, `all`, `count`, `find -> T?`, `fold(init, \|acc, x\| ...)` |
| `{K: V}` | `contains(key) -> bool`: 값을 읽거나 복사하지 않고 키 존재 여부를 확인합니다. `get(key) -> V?`: 키가 있으면 소유 값을, 없으면 `none`을 반환합니다. `remove(key) -> V?`: 키를 삭제하고 소유 값을 반환하거나, 키가 없으면 `none`을 반환합니다. `keys() -> [K]`: 순서가 보장되지 않는 소유 키 목록을 반환합니다. `enumerate() -> [(i64, (K, V))]`: 순서가 보장되지 않는 방문 순서로 항목과 0 기반 인덱스를 담은 소유 목록을 반환합니다 |
| `Pool<T>` | `Pool.new<T>()`, `Pool.with_capacity<T>(n)`, `insert(v) -> Id<T>`, `get(id) -> T?`, `set(id, v) -> bool`, `remove(id) -> T?`, `contains`, `len`, `is_empty`, `clear` |
| `Id<T>` | 불투명 핸들의 읽기 전용 `index`, `generation`(`u32`), 풀 식별자를 포함한 `==`. 풀에서만 생성할 수 있습니다. 내부 핸들은 비공개 풀 식별자 `u64`와 `(generation << 32) \| index` 워드로 이루어진 128비트 값입니다. `Id<T>?`는 같은 크기의 무할당 값입니다 |
| `std.fs` | `read_bytes`, `write_bytes`, `read_text`, `read_lines`, `write_text`, `write_new`, `append_text`, `exists`, `is_file`, `is_dir`, `create_dir`(상위 디렉터리 포함), `list_dir`(정렬됨), `file_size`, `modified_ms`, `copy`, `rename`, `rename_new`, `remove_file`, `remove_dir`, `remove_dir_all`, `temp_dir`, `current_dir`. 실패할 수 있는 호출은 `Result<T, str>`를 반환하며 오류 문자열은 `NotFound:`, `PermissionDenied:`, `AlreadyExists:`, `DirectoryNotEmpty:` 같은 고정된 종류 이름으로 시작합니다. `write_text`와 `rename`은 기존 대상을 덮어쓰고, `write_new`와 `rename_new`는 기존 목적지를 보존하며 `AlreadyExists:`를 반환합니다 |
| `std.path` | 디스크를 읽지 않는 문자열 연산이며 모든 OS에서 `/`를 씁니다: `join`, `parent -> str?`, `file_name`, `stem`, `extension`, `with_extension`, `is_absolute`, `normalize`, `components`, `to_native`, `separator` |
| `std.env` | `args() -> [str]`(프로그램 경로와 각 인자를 UTF-8로 담으며, JIT `test`에서는 `[소스 파일]`), `var(name) -> str?` |
| `std.io` | `eprint(text)`, `eprintln(text)`: 버퍼 없이 표준 오류에 씁니다. `print(value)`와 `println(value)`는 표준 출력에 씁니다. `println`은 LF를 덧붙입니다. `read_line() -> Result<str?, std.io.IoError>`는 표준 입력을 읽습니다 |
| `std.process` | `exit(code)`: 표준 출력을 비우고 종료 코드 `code`로 프로세스를 끝내며, 남은 `defer` 본문은 실행하지 않습니다. 본문은 `return` 대신 이 호출로 끝나도 됩니다. `avocet test`에서는 실행 전체가 끝납니다. `run`은 자식 프로세스를 실행하고 출력을 수집합니다 |
| `std.time` | `now() -> Instant`, `unix_ms()`, `sleep(d)`, `sec`/`ms`/`us`/`ns(n)`, `secs_f64(x) -> Duration`. `Duration`: `+`, `-`, `==`, `<`, `as_nanos`/`as_micros`/`as_millis`/`as_secs`, `as_secs_f64`, `mul`, `div`, `abs`, `"{d}"` → `1.5s`. `Instant`: `elapsed`, `since(earlier)`, `plus(d)`, `<` |

문자열 보간의 서식 지정자는 `{value:[[fill]align][+][0][width][.precision][type]}`입니다. 정렬은 `<` `>` `^`, 타입은 정수용 `x` `X` `b` `o`와 부동소수점용 `e`(지수 표기)입니다. `str`과 `bool`에는 채움 문자·정렬·너비만 쓸 수 있습니다. 잘못된 지정자는 `E4016`입니다.

모듈 함수는 `std.fs.read_text(p)`로 부르거나 `use std.fs` 뒤에 `fs.read_text(p)`로 부른다. `std.fs`, `std.path`, `std.time`은 네이티브 타깃과 `wasm32-wasip2` 컴포넌트에서 실행된다. 게스트의 파일 접근에는 호스트가 미리 열어 준 디렉터리가 필요하다. 게스트의 `fs.temp_dir()`는 `/tmp`를 반환하므로 임시 파일을 쓰려면 호스트가 `/tmp`를 열어 주어야 한다. `std.io.read_line`도 `wasm32-wasip2`에서 실행된다. `std.env`, `std.process`, `std.io`의 표준 오류 출력은 네이티브 타깃에서 지원한다.

`std.fs.write_new`는 목적지 파일을 배타적으로 생성한 뒤 본문을 쓴다. 생성 이후 쓰기에 실패하면 새 파일에 일부 데이터가 남을 수 있다. `std.fs.rename_new`는 Windows에서 덮어쓰기 플래그 없이 이동한다. 그 외 네이티브 타깃과 WASI에서는 파일의 하드 링크를 목적지에 만든 뒤 원본을 삭제한다. 링크 생성 이후 원본 삭제에 실패하면 두 경로가 남을 수 있다. 성공하면 목적지가 파일을 가리키고 원본 경로는 사라진다.

`exists`, `is_file`, `is_dir`는 찾을 수 없거나 메타데이터 조회가 실패하면 `false`를 반환한다. 실패할 수 있는 파일 연산은 `NotFound`, `PermissionDenied`, `AlreadyExists`, `InvalidInput`, `InvalidData`, `Interrupted`, `NotADirectory`, `IsADirectory`, `DirectoryNotEmpty`, `Unsupported`, `Other` 등 타깃의 오류 종류를 접두사로 반환한다. 지원하는 네이티브 오류에는 `FileTooLarge`와 `TimedOut`도 있다. WASI 오류 분류의 기본값은 `Other`다. 접두사 이후의 OS 오류 상세는 표시용이다.

`Id<T>`는 풀 식별자, 슬롯 인덱스, 세대 번호로 구성된다. 새 풀은 프로세스 안에서 재사용하지 않는 0이 아닌 고유한 64비트 식별자를 받는다. identity equality는 이 세 값을 비교하며, 같다는 사실만으로 어느 handle이 현재 live 객체에 접근할 수 있음을 뜻하지 않는다. 다른 풀의 ID를 `get`·`remove`에 넘기면 `none`, `contains`·`set`에 넘기면 `false`를 반환한다.

새 슬롯의 generation은 1이다. Live 슬롯은 nonzero generation과 value를, Free 슬롯은 nonzero generation과 빈 value를 가지며 free list에 정확히 한 번 존재한다. Retired 슬롯은 generation 0과 빈 value를 가지며 free list에 존재하지 않고 영구적으로 재사용하지 않는다. `u32::MAX`보다 작은 generation의 live 슬롯을 제거하거나 `clear`하면 generation을 하나 올려 Free로 만든다. generation이 `u32::MAX`인 live 슬롯을 제거하거나 `clear`하면 Retired로 만든다. generation 0은 내부 retired sentinel일 뿐 live Id에 발급하지 않고 nonzero live/free generation을 0으로 바꾸지 않는다. generation은 순환하지 않으며 `clear`는 기존 Free·Retired 슬롯을 바꾸지 않는다. 저장소 재배치 또는 capacity 축소는 풀 식별자, 논리 slot index/generation 이력과 retired 상태를 보존하며 과거 Id를 다시 발급하게 해서는 안 된다.

Pool identity 공간이 소진되면 `Pool.new` 또는 `Pool.with_capacity`는 `E3026`(`pool_identity_exhausted`)으로 trap하고, 재사용 가능한 슬롯도 새 `u32` 슬롯 index도 없으면 `Pool.insert`는 `E3026`(`pool_slot_identity_exhausted`)으로 trap한다. 이 identity 고갈은 메모리 부족이나 target 주소 공간 고갈과 다른 실패 원인이다. 두 진단은 `kind`, `operation` field를 포함하고 실패한 call을 가리킨다. 인자 평가는 기존 계약을 따르며, identity 고갈 실패는 Pool의 slot·generation·free list membership·live value 또는 입력값 소유권을 바꾸지 않는다.

풀의 값 복사본과 copy-on-write 분기는 풀 식별자를 공유하므로 복사 전 ID가 양쪽에서 해석된다. 복사 후 각 복사본에서 독립적으로 만든 ID가 같은 슬롯·세대를 가리킬 수 있으며 서로 다른 값을 가리킬 수 있다. 런타임은 이 충돌을 검출하지 않으며, 복사 이후 만든 ID를 다른 복사본과 섞지 않는 것은 프로그래머의 책임이다. Pool identity는 프로세스 지역이고 영속 식별자가 아니다. `Id<T>`는 128-bit 무할당 handle을 유지하며 이번 변경으로 새 Map key 타입이 되지 않는다.

### 문자열과 표준 출력

삼중 큰따옴표(`"""`)로 멀티라인 `str`을 작성한다. 여는 구분자 바로 뒤와 닫는 구분자 바로 앞의 줄바꿈을 포함해 구분자 사이의 공백, 들여쓰기, LF, CRLF를 모두 보존한다. 보간 바깥에서 이스케이프되지 않은 첫 삼중 따옴표가 리터럴을 닫는다. 이스케이프와 보간은 일반 문자열과 같은 규칙을 따른다. `avocet fmt`는 멀티라인 리터럴의 철자를 보존한다.

`left + right`는 두 `str` 값을 순서대로 연결해 UTF-8 문자열을 만든다. 한쪽 피연산자가 문자열이면 다른 쪽도 문자열이어야 한다.

`print(value)`는 서식화한 값을 표준 출력에 쓴다. `println(value)`는 같은 값을 쓰고 LF 하나를 덧붙인다. 빈 값이거나 값이 이미 줄바꿈으로 끝나도 LF를 덧붙인다. 기본 출력 타입은 `str`, 정수, 부동소수점, `bool`이다. 문자열은 따옴표나 이스케이프 없이 쓰고, 정수는 자릿수 구분자 없는 10진수로 쓴다. 부동소수점은 값의 가장 짧은 10진 표현을 사용하며, `f32`는 서식화 전에 `f64`로 확장한다. 불리언은 `true` 또는 `false`로 쓴다. 이 규칙은 직접 출력과 `{value}` 보간에 모두 적용된다. 보간 서식 지정자는 위 규칙을 따른다. 정수의 `x`, `X`, `b`, `o`는 각각 16진수, 대문자 16진수, 2진수, 8진수를 선택한다. 부동소수점의 `e`는 지수 표기를 선택한다. `.precision`은 숫자의 소수 자릿수 또는 문자열의 최대 유니코드 스칼라 값 개수다. 채움, 정렬, 부호, 0 채움, 너비는 파싱된 지정자를 따른다. `bool`과 `str`은 채움·정렬·너비를 받고, `str`은 정밀도도 받는다.

이름 있는 사용자 정의 값은 해당 타입이 `fn show(self) -> str`을 제공하는 `Display`를 구현한 경우에만 출력하거나 보간할 수 있다. `T: Display` 제약이 있는 타입 매개변수의 값도 같다. Avocet은 `show`를 호출해 반환된 문자열을 따옴표나 이스케이프 없이 쓴다. `Display` 값에 서식 지정자를 사용하면 반환된 문자열에 `str` 규칙을 적용한다. 튜플·리스트·맵·옵션·결과 같은 내장 복합 값과 `Display` 구현이 없는 사용자 정의 타입은 컴파일 오류이며 내부 표현을 출력하지 않는다. 사람이 읽는 형식의 `avocet test`에는 테스트 출력이 표시된다. AI-JSON과 에디터 및 MCP 테스트 연동의 출력은 결과 보고에 사용한다.

### 바이너리 파일, URL, MIME 타입

`std.fs.read_bytes(path) -> Result<[u8], str>`는 파일 전체를 읽는다. `std.fs.write_bytes(path, bytes) -> Result<(), str>`는 새 파일을 만들거나 기존 파일을 비운 뒤 전달한 바이트를 그대로 쓴다. 두 함수는 네이티브 타깃과 WASI에서 호스트가 미리 열어 준 디렉터리를 지원한다.

`std.url.parse(input) -> Result<std.url.Url, str>`는 네이티브와 WASI에서 절대 URL을 파싱한다. 결과 필드는 `scheme: str`, `host: str?`, `port: i64?`, `path: str`, `query: str?`, `fragment: str?`이다. 알려진 기본 포트는 `none`으로 정규화한다. 경로, 쿼리, 프래그먼트는 퍼센트 인코딩이 적용된 URL 표현을 사용한다. `std.mime.from_extension(extension) -> str?`는 일반적인 확장자를 대소문자 구분 없이 조회하며 앞쪽 점 하나를 허용한다.

### 표준 입력

동기 `std.io.read_line()`은 네이티브에서는 프로세스의 표준 입력을, `wasm32-wasip2`에서는 호스트가 제공하는 표준 입력을 읽는다. 빈 줄은 `Ok(Some(""))`, 읽은 바이트가 없는 상태의 EOF는 `Ok(none)`이다. LF와 CRLF를 제거하며, 줄바꿈 없이 끝난 마지막 줄은 한 번 반환한다. 읽기 실패와 유효하지 않은 UTF-8은 `std.io.IoError.message`에 오류 종류와 상세 내용을 담아 반환한다. 유효하지 않은 UTF-8의 종류는 `InvalidData`다. MCP·LSP 서버가 실행하는 테스트에서 표준 입력을 읽으면 `Unsupported` 오류를 반환한다.

### 서브프로세스

`await std.process.run(program, args, input, timeout_ms, max_output_bytes)`은 실행 파일과 인자 목록을 따로 받는다. 인자 타입은 순서대로 `str`, `[str]`, `[u8]?`, `i64`, `i64`이며, 반환 타입은 `Result<std.process.ProcessOutput, str>`이다. Windows에서는 확장자가 없거나 `.exe`인 실행 파일 이름을 받는다. 비동기 문맥에서 호출한다.

두 제한값은 양수여야 한다. 타임아웃은 밀리초 단위이며 자식과 표준 스트림 처리에 적용된다. 출력 상한은 스트림마다 별도로 적용한다. 입력이 `none`이면 자식은 즉시 EOF를 받는다. 입력 바이트를 보내는 동안 stdout과 stderr를 동시에 읽으며, 입력 전송이 끝나면 stdin을 닫는다. 출력 필드 둘은 모두 원본 바이트 리스트 `[u8]`이다.

프로세스가 종료 코드를 반환하면 `ProcessOutput.exit_code`에 그 값을 담고 `signal`은 0이다. 유닉스 시그널로 종료하면 `signal`에 시그널 번호를 담고 `exit_code`는 0이다. 시작·I/O 실패는 종류 이름으로 시작하는 오류를 반환한다. 출력 상한 초과는 `FileTooLarge`, 타임아웃은 `TimedOut`, 취소는 `Interrupted`를 사용한다. I/O 실패·출력 초과·타임아웃·취소 시 직접 자식을 종료하고 회수한 뒤 반환한다. `wasm32-wasip2`에서는 서브프로세스 실행을 미지원으로 진단한다.

### JSON (`std.json`)

`encode<T: Serialize>(value: T) -> str`과 `decode<T: Deserialize>(text: str) -> Result<T, JsonError>`는 컴파일 시 결정한 타입 레이아웃을 사용한다. `encode`는 `T`를 추론하고 `decode<T>`는 타입을 명시한다. 컴파일러는 타입 구조를 기준으로 두 마커 트레이트를 판정한다. `use std.json` 이후 `fn to_json<T: json.Serialize>(value: T) -> str`처럼 제네릭 제약으로 사용할 수 있다. 변환할 타입을 정하는 호출은 중첩 구조체를 포함한 모든 필드에 접근할 수 있는 모듈에 있어야 한다(`E4011`). `std.http.get_json<T>`도 같다.

네이티브 코덱은 `null`에 대응하는 유닛, 불리언, 문자열, `i64`와 `u32` 이하의 정수, 부동소수점, 스칼라 또는 문자열 리스트, 그리고 이 스칼라·문자열·리스트의 튜플을 지원한다. 문자열 키 맵의 값으로 스칼라, 문자열, 리스트, 중첩 맵을 사용할 수 있으며 정수는 `i64`를 지원한다. 구조체 필드는 `()`, `bool`, `i64`, `f32`, `f64`, `str`, 이 타입들의 리스트(`()` 제외), 중첩 구조체를 지원한다. 구조체는 구체적이고 재귀가 없어야 하며 8단계까지 중첩할 수 있다. 스칼라 또는 스칼라 리스트 옵셔널은 `null` 또는 내부 값으로 인코딩한다. 옵셔널 디코딩, 옵셔널 구조체 필드, 열거형, 제네릭 구조체, 함수 값, WebAssembly는 현재 지원하지 않는다.

구조체 필드는 선언 순서대로 인코딩하고 맵 키는 바이트 순서대로 정렬한다. 역직렬화할 때는 기본값이 선언된 필드도 입력에 포함되어야 한다. 알 수 없는 필드, 중복 필드나 맵 키, 잘못된 JSON, 범위를 벗어난 숫자는 `Err(JsonError)`를 반환한다. `JsonError`의 `msg: str`, `line: i64`, `column: i64`는 파서의 메시지와 위치를 담는다. 유한하지 않은 부동소수점은 `null`로 인코딩한다. 디코딩으로 생성한 구조체에는 생성 불변식을 적용하며, 위반 시 기존 계약 오류 `E3014`를 발생시킨다.

코어 WebAssembly의 `print`와 `println`은 WASI Preview 1 `fd_write`로 출력한다. WASI Preview 2 컴포넌트는 그 출력을 Preview 2 표준 출력 스트림에 연결하며, 공개 함수를 canonical ABI로 내보낸다. 두 함수는 WebAssembly에서 문자열, `u64`를 제외한 정수, 불리언을 지원한다. 게스트는 리스트·문자열·열거형 페이로드·풀·맵을 확장 가능한 선형 메모리에 저장하고, 마지막 참조가 사라지면 해제해 재사용한다. WASM의 `std.par` 연산은 일반 반복문으로 실행된다. 부동소수점과 `u64` 출력, 명시적 보간 포맷은 후속 작업이다.

```avocet fragment=collections
let names = scores.filter(|s| s.points > 5).sort_by(|a, b| a.points > b.points).map(|s| s.name)
let line = names.join(", ")
println("{line} | {total:>6} | {ratio:.2} | {code:04x}")

let mut graph = Pool.new<Vertex>()
let a = graph.insert(Vertex { edges: [] })
graph.remove(a)                       // 이제 `a`는 무효 핸들: graph.get(a) == none
```

---

## 3. 메모리 모델 및 배타적 접근 규칙 (MVS + Perceus)

Avocet은 **가변 값 의미론(Mutable Value Semantics)** 과 컴파일러 자동 참조 카운팅(Perceus) 및 제자리 재사용(FBIP)을 사용한다.

1. **참조는 2급 시민:** 포인터나 참조(`&T`, `&mut T`)를 구조체 필드에 저장하거나 함수에서 반환할 수 없다.
2. **값 전달 + `mut` 매개변수:**
   - 일반 매개변수(`x: User`)는 읽기 전용 빌림으로 전달되며 복사 비용이 없다.
   - 호출자의 변수를 직접 수정할 때만 `mut`를 붙인다(`fn inc(x: mut i64)`).
   - `mut` 인자는 가변 변수이거나 그 안의 필드·튜플 원소·리스트 원소·맵 항목이다(`swap(ps[i].x, ps[j].y)`). 호출은 그 자리만 갱신한다. 수신자·인덱스·키는 인자 순서에서 한 번 평가해 고정하고, 나머지 인자를 모두 평가한 뒤 경계와 키를 검사한다. 검사에서 트랩하면 호출하지 않는다. C·Python 함수와 `ffi.addr_of`에는 변수만 넘길 수 있다.
3. **배타적 가변 접근 (Aliasing 금지 — `E2041`):**
   - 동일 변수를 한 함수 호출의 두 개 이상 `mut` 인자로 동시에 넘길 수 없다.
   - `transfer(acc, acc, 100)` → 컴파일 에러. 독립 사본이 필요하면 `acc.clone()`을 명시한다.
   - 겹치는 자리도 같다. 레코드와 그 필드(`f(p, p.x)`), 같을 수 있는 두 인덱스의 원소(`swap(xs[i], xs[j])`)는 거부한다. 서로 다른 필드는 인덱스가 같을 수 있어도 허용한다(`swap(ps[i].x, ps[j].y)`).
   - 같은 변수를 `mut` 인자와 일반 인자로 함께 넘길 수 있다(`f(xs, xs)`). 일반 인자는 평가한 시점의 값을 유지하며, 호출 중의 갱신은 보이지 않는다.
4. **독립된 값 (copy-on-write):** 값을 대입·전달·저장하면(`let b = a`, 인자, 필드, 원소, `Some(a)`) 하나의 객체를 공유하며 복사하지 않는다. 제자리 갱신은 그 갱신이 지칭하는 바인딩에만 반영된다. 제자리 갱신은 다음과 같다.
   - 필드·원소 대입(복합 대입과 중첩 대입 포함, `o.inner.items[i] += 1`)
   - `push`
   - `Pool`의 `insert`/`set`/`remove`/`clear`
   - `mut` 매개변수를 통한 갱신

   갱신 경로에 있는 레코드·튜플·리스트·풀 가운데 다른 바인딩도 가진 것은 먼저 복사된다. 복사는 한 단계만 이루어지며, 자식에는 참조가 하나 더해진다. 갱신은 그 사본에 적용된다. 다른 바인딩이 갖지 않은 값은 복사 없이 제자리에서 갱신된다(Perceus/FBIP). 문자열은 불변이다. JIT, 네이티브 실행 파일, WebAssembly 모든 대상에서 동작이 같다.
5. **포인터 순환 없음:** 값은 값만 담으며 바인딩에 대한 참조를 담지 않는다. `a.next = Some(a)`는 대입 직전의 `a` 값을 저장한다. `Some(a)`가 그 값을 갖고 있으므로 갱신 전에 `a`가 먼저 복사되기 때문이다. 결과는 순환이 아니라 두 노드의 사슬이다. 모든 객체 그래프에는 순환이 없고, 참조 카운팅이 이를 빠짐없이 회수한다. 순환 그래프는 표준 라이브러리 아레나 `std.arena.Pool<T>`와 값 핸들 `Id<T>`로 표현한다.
6. **클로저:** 컬렉션 어댑터의 인라인 클로저는 호출 중 실행되며 감싼 함수의 지역 변수를 읽고 바꿀 수 있다. `std.par`의 인라인 클로저는 순수해야 한다. 클로저 값은 저장·전달·반환할 수 있다. 그 안의 `return`과 `?`는 감싼 함수가 아니라 클로저를 끝내며, 결과 타입은 `return` 값과 마지막 값에서 정한다. `async` 블록도 같다. 생성 시 불변 바인딩의 스냅숏을 캡처한다. 힙 값은 Perceus 참조를 공유하며, 레코드·enum·튜플·옵션·`Result`와 그 리스트도 클로저와 함께 해제된다. `mut` 바인딩과 태스크 스코프 핸들은 캡처할 수 없고 `await`도 쓸 수 없다(`E4017`). copy-on-write로 이전 스냅숏을 보존하고 갱신으로 소유권 순환이 생기는 것을 방지한다.
7. **외부 경계:** 네이티브 `py.Object` 래퍼는 Python 참조 하나를 소유한다. 마지막 Perceus 참조를 해제할 때 GIL을 잡고 `Py_DecRef`를 호출한다. C 핸들은 `defer ffi { ... }`로 해제한다. 외부 경계를 넘는 값은 사본 또는 호출·뷰가 끝날 때까지 고정된 빌림이다. 고정된 값은 갱신 전에 복사한다.
8. **스코프 한정 값 (`E6010`, `E2044`):** `ffi.View<T>`, `ffi.PinGuard<T>`, `TaskHandle<T>`, `TaskScope`는 일반 지역 변수와 매개변수로만 쓸 수 있다. 값이 실제로 스코프를 벗어나는지와 관계없이 옵션, `Result`, 튜플, 레코드, enum, 리스트, 맵, 풀, 제네릭 값 안에 어느 깊이로도 저장할 수 없다. `check`는 이런 타입을 매개변수, 바인딩, 필드, enum payload, 반환 타입과 값을 담는 생성식(`Some(h)`, `[h]`, `(v, 1)`, `wrap(v)`)에서 거부하며, 그런 타입으로 구체화된 제네릭 코드(`Holder<TaskHandle<i64>>`)도 거부한다. FFI 타입은 `E6010`, 태스크 타입은 `E2044`다. 백엔드의 제약이 아니라 언어 규칙이므로 모든 타깃에서 같게 보고한다. 함수 타입의 매개변수와 반환 타입에도 같은 규칙을 적용한다. `fn() -> [TaskHandle<i64>]`는 거부하고 `fn(TaskScope) -> i64`는 허용한다. 핸들 자신의 타입 인자는 저장이 아니다. `TaskHandle<i64?>`는 결과가 옵션인 태스크다. `ffi.Ptr<T>?`와 `Id<T>?`는 일반 값이다. 그 자체로 반환한 `ffi.PinGuard<T>`는 호출자에게 이동한다.

맵의 키는 `i64`, `bool`, `str`이다. 리터럴에서 키가 중복되면 마지막 값을 보관한다. `m[key]`는 키가 없을 때 트랩을 발생시킨다. `m.contains(key)`는 값을 복제하지 않고 키가 존재하는지 반환하며 빈 맵에서는 모든 키에 `false`다. `m.get(key)`는 키가 있으면 소유 `Some(value)`를, 없으면 트랩 없이 `none`을 반환한다. `Id<T>?`를 포함한 옵션 값 타입에서 없는 키는 `none`, `none`이 저장된 키는 `Some(none)`으로 구분된다. `m.remove(key)`는 가변 맵을 요구하고 copy-on-write로 항목을 삭제한 뒤 추가 복제 없이 값을 `Some(value)`로 이동해 반환한다. 키가 없으면 맵을 바꾸지 않고 `none`을 반환한다. `m.keys()`는 순서를 보장하지 않는 소유 키 목록을 반환하므로 결정적인 결과가 필요하면 리스트를 정렬한다. `for (key, value) in map`은 source를 한 번 평가하고 보존한 snapshot의 각 항목을 정확히 한 번 방문하며 방문 순서는 정하지 않는다. 루프 본문에서 source 바인딩을 변경해도 copy-on-write로 분기하므로 방문 중인 snapshot은 바뀌지 않는다. 가변 맵의 원소에 대입하면 copy-on-write로 삽입하거나 교체한다. `m.len`은 항목 수다.

---

## 4. 에러 처리 및 Null 안전성

- **예외 없음:** `throw`, `try`, `catch`, `finally`가 없다.
- **`?` 전파 연산자:** `Result<T, E>`나 `T?` 뒤에 붙여 실패 시 즉시 상위 함수로 반환한다.
- **`??` 기본값 연산자:** `let port = opt_port ?? 8080`
- **완전성 검사:** `match`는 모든 `enum` 분기(또는 `_`)를 빠짐없이 처리해야 한다. `E4012`는 빠진 경우를 중첩 패턴까지 적는다(예: `Some(Ev.Key(_))`).

```avocet fragment=read_port
pub fn read_port(path: str) -> Result<i64, AppError> {
    let raw = std.fs.read_text(path).map_err(|_| AppError.Io)?
    let cfg = std.json.decode<Config>(raw).map_err(|e| AppError.Parse(e.msg))?
    return Ok(cfg.port)
}
```

---

### 산술, 비트 연산 및 수치 메서드

이 절은 검사형 정수 산술, 비트 연산자, 시프트와 수치 메서드에 대한 언어 계약이다. 수치 scalar 부동소수점 비교는 [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)를 따르고, 구조적 동등 비교는 [RFC-0019](../rfcs/0019-structural-value-comparison.md)에 따라 해당 규칙을 재귀 적용한다.

## 5. 계약(Contract) 및 인라인 테스트

- `requires <expr>`: 함수 진입 전 호출자가 보장해야 하는 사전 조건 (MLIR 루프 경계 검사 제거에도 활용).
- `ensures <expr>`: 함수 종료 시 보장되는 사후 조건. `old(expr)`로 진입 시점 값, `result`로 반환값 참조. 다른 곳에 쓴 `old`는 오류다(`E1027`).
- `old` 안을 포함한 계약식은 순수한 내장 연산과 계약에 쓸 수 있는 함수만 호출한다. `await`와 매개변수 또는 `result` 변경은 금지하며 내장 연산에 넘긴 인라인 클로저에도 같은 규칙을 적용한다. 다른 식의 형태는 제한하지 않는다. 위반은 호출 또는 `await` 위치에 `E4030`을 보고하고 원인 위치를 알면 함께 표시한다.
- 계약에 쓸 수 있는 함수는 컴파일 시 본문이 하나로 정해지고 동기이며 `mut` 매개변수와 `mut self`가 없고, 본문·계약·적용되는 기본 인자에 부작용이나 사용자 정의 함수 호출이 없다. 재귀 호출도 금지한다. 함수 값, 저장된 클로저, 제네릭 트레이트 메서드, C·Python 함수는 해당하지 않으며 구체 타입의 트레이트 구현 메서드는 해당할 수 있다. 제네릭 함수는 선언에서 판정한다. 지역 변경, 할당, 트랩, 종료하지 않는 반복은 부작용이 아니다. 입출력, 환경과 파일 시스템 조회, 시각, sleep, 프로세스, FFI, 태스크 생성, `std.par` 실행, Pool 생성은 부작용이다. 컴파일러가 생성한 구조적 비교는 사용자 정의 호출이 아니다.
- 순수한 내장 연산은 연산자, 변환, 수신자를 바꾸지 않는 `str`·숫자·`[T]`·`{K: V}`·`Pool<T>`·`Duration`의 메서드, `Instant.plus`와 `since`, `std.time`의 `ns`·`us`·`ms`·`sec`·`secs_f64`, 그리고 `std.math`·`std.path`·`std.json`·`std.url`·`std.mime`의 함수다. 수신자를 바꾸는 메서드는 호출되는 함수의 지역 변수에만 쓸 수 있다. `Pool.new`, `Pool.with_capacity`, `time.now`, `Instant.elapsed`를 포함한 나머지 라이브러리 함수는 거부한다.
- 트레이트 메서드를 구현하는 메서드는 트레이트 메서드의 `requires`와 `ensures`를 물려받는다. 직접 호출과 트레이트를 통한 호출에 모두 적용한다. 물려받은 계약식의 이름은 트레이트의 모듈에서 가지는 뜻 그대로이며, 매개변수는 위치로 대응한다. 구현 메서드는 `ensures`를 추가할 수 있고, 물려받은 `ensures`를 먼저 검사한다. 트레이트 구현에 쓴 `requires`는 트레이트에 `requires`가 있는지와 관계없이 `E4032`이다.
- 계약식은 Debug와 Release에서 함수 본문과 같은 평가 순서·단축 평가·트랩을 따른다. 거짓인 `requires`와 `ensures`는 각각 `E3012`와 `E3013`이며 평가 중 발생한 트랩은 원래 코드를 유지한다. 임시 값은 검사 직후 해제한다. 맵 키의 순서는 계약에서도 보장되지 않는다.
- 피연산자는 연산에 쓰기 전에 왼쪽부터 한 번씩 평가한다. 이항 연산자의 양쪽, 수신자와 인자, 리터럴과 보간 문자열의 구성 요소, 범위의 경계, `match`의 대상 값이 모두 그렇다. 각 피연산자는 평가한 시점의 값을 유지하며, 뒤의 피연산자가 원래 변수를 바꿔도 달라지지 않는다. `n = 1`일 때 `n < bump(n)`은 `1`과 `bump`의 결과를 비교한다. `mut` 인자와 수신자는 값이 아니라 변수 자체를 가리킨다. `and`, `or`, `??`는 필요할 때만 오른쪽을 평가한다. 피연산자가 트랩하면 뒤의 피연산자와 연산을 실행하지 않는다.
- `target += value` 같은 복합 대입은 대상의 위치(수신자와 인덱스를 왼쪽부터) 확정, 기존 값 읽기, 우변 평가, 연산, 결과 저장을 차례로 한 번씩 한다. 우변이 대상을 바꿔도 읽어 둔 기존 값을 쓴다. `n = 1`일 때 `n += bump(n)`과 `n = n + bump(n)`은 모두 `1`과 `bump`의 결과를 더한다. 위치 확정이나 읽기에서 트랩하면 우변을 실행하지 않고, 연산에서 트랩하면 저장하지 않는다.
- 필드나 원소에 대한 대입과 수신자를 갱신하는 호출은 그 부분만 바꾼다. `m["a"].n = f(m)`, `m["a"].n += f(m)`, `m["a"].xs.push(f(m))`는 리스트 원소에서와 같이 `f`가 그 항목에서 바꾼 나머지를 유지한다. 경계와 키는 우변이나 인자를 실행한 뒤 저장할 때 검사하며, 복합 대입은 기존 값을 읽을 때도 검사한다. 우변이 키를 없앴으면 항목 안의 부분(`m["a"].n`)은 저장할 때 `E3099`로 트랩하고, 항목 자체(`m["a"] += f(m)`)는 일반 대입처럼 다시 삽입한다.
- 리스트 인덱스 읽기와 쓰기는 모두 수신자와 인덱스를 순서대로 한 번씩 평가하고 `0 <= i < xs.len()`을 요구한다. 쓰기는 그 뒤 RHS를 한 번 평가한다. 프런트엔드에서 위반을 확정하면 컴파일 오류로 보고하며, 동적 위반은 원소 접근 전에 `E3023`(`index_out_of_bounds`)으로 트랩한다. 읽기와 쓰기는 같은 진단 코드, 인덱스, 길이, 원본 대괄호 위치를 제공한다. 안전성이 증명된 검사만 제거할 수 있다. `xs.get(i)`는 유효하면 `Some(value)`, 음수를 포함한 범위 밖에서는 `none`을 반환한다. 슬라이스와 맵 조회에는 이 규칙을 적용하지 않는다.
- `invariant <expr>`: 구조체의 필드에 대한 조건이며 `self` 없이 필드 이름으로 쓴다. 위의 계약식 규칙(`E4030`)을 따르고 계약식과 같은 방식으로 평가한다. `old`와 `result`는 쓸 수 없다. 구조체를 생성할 때와 조건이 읽는 필드가 바뀐 뒤마다 검사한다. 필드나 그 일부에 대한 대입, 필드를 수신 객체로 갱신하는 호출(`b.items.push(x)`), 필드나 그 일부를 `mut` 인자로 받는 호출이 변경에 해당한다. 중첩 레코드, 리스트 원소, 맵 엔트리의 내부가 바뀌면 그것을 포함하는 모든 레코드의 불변식도 검사한다. 아무것도 바꾸지 않는 호출과 반환에서는 다시 검사하지 않는다. 다만 컴포넌트는 호스트가 넘긴 레코드를 검사한다. 위반 시 `E3014`가 발생한다.
- 모든 부호 있는·없는 정수 타입에서 `+`, `-`, `*`, `/`, `%`, 대응 복합 대입과 부호 있는 정수의 단항 부호 반전은 수학적 결과가 타입 범위를 벗어나면 `E3021`(`integer_overflow`)이다. 모든 정수 간 변환(부호 있는 정수에서 `u64(x)`로, `u64`에서 `i64(x)` 또는 좁은 정수로 변환 포함)은 원본 값이 목적 타입 범위에 들지 않으면 `E3021`이다. `f32(u64)`와 `f64(u64)`는 부호 없는 64비트 IEEE 754 최근접 짝수 반올림 변환을 수행한다(예: `f64(18446744073709551615)`는 `18446744073709551616.0`). `f32`와 `f64`를 정수로 바꾸면 0 방향으로 자르며, NaN, 무한대, 자른 결과가 목적 타입의 범위를 벗어나는 값은 `E3021`이다. `i64`로는 `[-2^63, 2^63)`, `u64`로는 `[0.0, 2^64)`의 값을 바꿀 수 있다. `u64(-0.0)`은 `0`이고 `0.0`보다 작은 값은 `E3021`이다. 부호 있는 최솟값을 `-1`로 나누면 `E3021`이고 나머지는 `0`이다. `/`와 `%`에 0을 사용하면 `E3020`이다. `Duration`과 `Instant`는 부호 있는 64비트 나노초이며, `+`, `-`, `+=`, `-=`, `mul`, `abs`, `plus`, `since`, `elapsed`, `time.sec`, `time.ms`, `time.us`의 결과가 이 범위를 벗어나면 `E3021`이다. `time.secs_f64`는 범위의 끝값으로 포화하고, NaN은 `0`이 된다. `Duration.div(k)`는 같은 규칙으로 나노초를 임의의 `i64` 값으로 나눈다. 몫은 0 방향으로 자르고, `k = 0`이면 `E3020`, 최소 `Duration`을 `-1`로 나누면 `E3021`이다.
- 정수 비트 연산 `~`, `&`, `^`, `|`, `<<`, `>>`는 왼쪽 피연산자의 선언된 폭으로 동작한다. `>>`는 부호 있는 값에서 산술 시프트, 부호 없는 값에서 논리 시프트다. 시프트 횟수는 모든 정수 타입을 허용하며 한 번 평가한다. 음수이거나 왼쪽 피연산자 폭 이상이면 시프트 전에 `E3024`(`invalid_shift_count`)로 트랩한다. 진단에는 피연산자 타입, 폭, 횟수 타입과 값이 포함되며 시프트 연산자를 가리킨다. 복합 대입도 같은 검사를 적용한다. 이항 연산자는 왼쪽 결합이다. 시프트는 덧셈과 뺄셈보다 우선순위가 낮고(`1 + 2 << 3`은 `24`), 비트 `&`, `^`, `|`는 시프트보다 차례로 낮은 우선순위이며 세 연산 모두 비교보다 우선한다. 단항 `~`는 단항 `-`, `not`과 같은 우선순위다.
- 수치 메서드는 `to_str`, `abs`, `min`, `max`, `clamp`이며 `to_fixed`와 `sqrt`는 `f32`, `f64`에만 제공한다. `std.math.sqrt(x)`와 `x.sqrt()`는 피연산자를 한 번 평가하고 같은 타입의 제곱근을 IEEE 754 최근접 짝수 반올림으로 반환한다. 음의 유한값과 음의 무한대는 NaN이고 양의 무한대와 부호 있는 0은 그대로이며 NaN은 NaN이다. NaN의 payload와 부호는 정하지 않는다. 부동소수점 `abs`는 어느 부호의 0이든 양의 0을 반환한다. 부동소수점 `min`, `max`는 NaN을 전파하며 두 피연산자가 0이면 순서와 무관하게 `min`은 음의 0, `max`는 양의 0을 반환한다. `clamp(lo, hi)`는 수신자, `lo`, `hi`를 이 순서로 한 번씩 평가한다. 경계는 NaN이 아니고 `lo <= hi`여야 하며, 아니면 `E3025`(`invalid_clamp_bounds`)로 트랩한다. 경계 검사를 통과하면 NaN 수신자는 그대로 반환한다.
- 모듈과 지역의 `const` 초기화식을 평가할 때 잘못된 시프트 횟수를 포함해 같은 정수 검사를 적용한다. 상수 초기화식의 잘못된 `clamp` 경계는 컴파일 타임 `E3025`로 보고하며, 유효한 경계에서는 런타임과 같은 clamp 및 NaN 수신자 규칙을 적용한다. 실패한 연산자 또는 호출 위치를 진단한다.
  이 검사 규칙은 모든 부호 있는·없는 정수 폭과 모듈·지역 `const` 초기화식에 적용한다. 네이티브와 WASM은 오버플로를 조용히 허용하지 않고, 백엔드가 검사를 보존할 수 없으면 해당 코드를 진단한다.
- 수치 scalar 비교는 [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)의 IEEE 754 계약을 따른다. `NaN != NaN`, `+0.0 == -0.0`이며 NaN이 포함된 대소 비교는 거짓이다. 구조적 동등 비교(`==`, `!=`)는 [RFC-0019](../rfcs/0019-structural-value-comparison.md)에 따라 레코드, 튜플, enum(모든 variant payload가 비교 가능할 때), 옵션, `Result`, 리스트, 맵과 직접 자기 재귀 레코드(`T?` 필드, 네이티브 호출 스택 증가 없이 비교)에 재귀 적용한다. 리스트는 길이 뒤 인덱스 순서로, 레코드·튜플은 선언 순서로, enum·옵션·`Result`는 태그 뒤 활성 payload만 관찰(비활성 payload·padding 비관찰)해 비교한다. 맵은 크기, 키 존재 여부(키 부재와 저장된 `none` 구분), 값을 삽입·순회 순서와 무관하게 비교한다. 비교는 피연산자를 빌려 읽으며 변경·복제·COW 분리를 만들지 않는다. NaN을 포함한 복합 값은 두 피연산자가 같은 객체, 주소 또는 COW 저장소를 공유해도 자기 자신과 같지 않으며 `!=`는 `==`의 반대 결과다. 컴파일러는 해당 타입과 값의 의미론적 동등성을 증명한 경우에만 비교를 생략할 수 있다. 제네릭 동등 비교는 구체 타입 인자로 단형화할 때 검사하며(함수·클로저 값이나 상호 재귀 타입 등은 `E4001`), 복합 타입의 순서 비교(`<`, `<=`, `>`, `>=`)는 제공하지 않는다. 옵션과 `none`의 비교(`x == none`, `none == x` 및 `!=`)는 존재 여부만 확인하며 payload 타입의 동등 비교 가능성을 요구하지 않는다. `Result` 식의 비교는 양쪽 피연산자에서 `Result<T, E>`를 함께 추론하며(`Ok(1) == Err("e")`와 `Err("e") == Ok(1)`은 `Result<i64, str>`로 비교한다), 기대 타입 없이 한쪽 variant만 양변에 나타나는 경우(`Ok(a) == Ok(b)`, `Err(a) == Err(b)`) 도달하지 않는 반대쪽 payload는 `()`로 본다. 양쪽이 모두 정하지 않은 `none`이나 `[]`의 내용도 같다(`Ok(none) == Ok(none)`).
- C가 `release()`한 보관 콜백을 호출하면 `E3022`(`callback_released`)가 발생한다(§7.1).
- `test "<설명>" { ... }`: 소스 파일 내부에 작성하며 `assert <expr>`로 검증. 컴파일되지 않는 테스트(블록 안의 오류, 코드 생성이 지원하지 않는 구문)는 진단과 함께 그 테스트만 실패하고 나머지 테스트는 실행된다. 테스트 밖의 오류는 실행을 멈춘다.

```avocet
pub fn withdraw(balance: mut i64, amount: i64) -> i64
    requires amount > 0
    requires balance >= amount
    ensures  balance == old(balance) - amount
    ensures  result == balance
{
    balance -= amount
    return balance
}

test "withdraw updates balance" {
    let mut b = 1000
    assert withdraw(b, 400) == 600
    assert b == 600
}
```

---

## 6. 동시성, 리소스 정리 및 이기종 병렬 처리

### 6.1. 구조적 동시성 & `defer`

네이티브 백엔드는 `u64`, 부동소수점, 맵, 함수 값, `Id<T>`를 포함해 동기 네이티브 함수가 지원하는 모든 타입으로 코루틴 프레임을 생성한다. 비동기 함수도 `mut` 매개변수를 받을 수 있다. 호출한 쪽은 호출이 끝날 때까지 기다리므로 배타성 규칙(`E2041`, `E2042`)은 동기 호출과 같고, 피호출 함수가 오류를 반환하거나 중단된 채 취소되어도 호출이 끝나면 인자는 마지막 값을 가진다. `await f()`는 호출한 스레드에서 피호출 함수를 폴링하고, 호출한 태스크가 취소되었으면 그 자리에서 태스크를 끝낸다. 양수 `n`의 `task.sleep_ms(n)`는 프레임을 일시 중단하고, `task.is_cancelled()`는 현재 작업의 취소 토큰을 읽는다. 네이티브 태스크 호출은 불변 캡처를 사용하는 인라인 클로저와 실행을 중단하지 않는 `defer` 본문을 지원한다. 태스크는 숫자, `bool`, `str`과 이들로 이루어진 레코드, 튜플, 옵션, `Result`, enum, 리스트를 캡처할 수 있다. 맵, 풀, 함수 값, Python 객체와 이를 포함하는 값, 그리고 `Id<T>` 자체는 태스크 경계를 넘을 수 없다(`E4017`). 태스크 본문은 `Id<T>`를 그대로 `await`나 `task.timeout`에 돌려줄 수 없다. 지원 범위 밖의 네이티브 타입과 연산은 `check`에서 `E4017`로 진단한다.

- **비동기 호출에는 항상 `await`를 쓴다(`E4029`).** `async fn`, 표준 라이브러리의 비동기 함수, `task.scope`, `task.timeout`을 `await` 없이 호출하면 오류이며, 비동기 함수를 값으로 쓸 수 없다. 취소된 태스크는 호출한 본문을 실행하지 않으므로 `await`가 없으면 읽을 결과가 없다. 동기 함수는 비동기 함수를 호출할 수 없다. `main`을 포함해 호출하는 함수를 `async`로 선언한다. 트레이트 메서드와 그 구현은 둘 다 `async`이거나 둘 다 아니어야 한다(`E4001`).
- `await`를 생략하는 호출은 태스크 클로저의 본문 전체인 호출뿐이다. `s.spawn(|| f(x))`, `task.scope(|s| f(s))`, `task.timeout(ms, || f(x))`에서는 태스크가 `f(x)`를 기다린다.
- `await`는 `async fn`, `async { }` 블록, `test` 블록에서 쓴다(그 밖에서는 `E4018`). `test` 블록과 WebAssembly 컴포넌트는 태스크 밖에서 실행되므로 `await`가 취소되지 않는다.
- **구조적 동시성:** 비동기 병렬 실행은 반드시 `task.scope` 블록 내에서 `s.spawn(...)`으로 생성한다. 그 안에서 부른 함수는 스코프를 매개변수로 받아 태스크를 만들 수 있고(`fn start(s: TaskScope)`), 안쪽 스코프에서 바깥 스코프를 쓸 수도 있다. 태스크는 자신을 만든 스코프에 속한다. `TaskHandle<T>`와 `TaskScope`는 함수나 클로저에서 반환할 수 없고, `mut` 매개변수나 스코프 밖의 변수에 대입할 수 없다(`E2044`). 스코프를 탈출하는 고아 태스크는 컴파일 타임에 차단(`E2044`)된다. `TaskHandle<T>`와 `TaskScope`는 일반 지역 변수와 매개변수로만 쓰며, 옵션·컬렉션 등 다른 값 안에 저장하면 `E2044`다([3장 규칙 8](#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)).
- **자동 원자적 RC 승격:** `s.spawn(...)` 경계를 통과하는 객체 트리는 비원자적(`kind=00`)에서 원자적(`kind=01`) 참조 카운팅으로 자동 승격된다.
- `s.cancel()`은 모든 자식 태스크에 취소를 요청한다. 자식이 `Err`를 반환하면 형제 태스크에도 취소를 요청한다. 스코프가 끝나면 진행 중인 태스크를 취소하고 정리가 끝날 때까지 기다린다. 태스크는 실행 중단 지점에서 취소에 응답한다.
- **`defer` 정리:** 스코프 종료(정상 반환·`?` 에러 전파·태스크 취소 포함) 시 역순(LIFO) 실행된다.
- `task.timeout(ms, || ...)`은 기한이 지나면 콜백을 취소하고 종료를 기다린다. 네이티브 콜백이 `Result`를 반환하는 경우 오류 타입은 `str` 또는 `Timeout(str)` 변형이 있는 열거형이다.
- `std.fs.read_text_async(path)`와 `std.fs.write_text_async(path, text)`는 네이티브 워커 풀에서 블로킹 파일 I/O를 실행하고 대응하는 동기 함수와 같은 `Result` 타입을 반환한다. WASI 빌드는 두 비동기 진입점에 대해 미지원 진단을 제공한다.
- 네이티브 `std.net`은 TCP/TLS `connect`, `connect_tls`, `accept`, `read`, `write`와 `listen`, `listen_tls`, `address`를 제공하며 실패 가능한 호출은 `Result<_, str>`이다. 네이티브 `std.http`는 HTTP/1.1·HTTP/2 클라이언트와 서버 API를 제공한다: `get_text`, `request(method, url, body)`, `request_with_options`, 바이너리 `request_bytes` 및 옵션 변형, 서버의 `listen`, `listen_tls`, `accept`, `address`, 요청 접근용 `method`, `target`, `protocol`, `headers`, `body`, `body_bytes`, `respond` 변형이 있다. 텍스트 요청은 (상태 코드, 본문)을, 바이너리 요청은 `Result<(i64, [(str, str)], [u8]), str>`를 반환한다. 옵션 형식은 CA 파일과 HTTP/2 prior-knowledge 선택을 받는다. `body`의 잘못된 UTF-8은 오류이고 `body_bytes`는 원본 바이트를 유지한다. 소켓 대기는 태스크 취소에 반응한다. 이 네트워킹 API는 WASM 타겟에서 제공되지 않는다.

```avocet
pub async fn fetch_pair(u1: str, u2: str) -> Result<(str, str), str> {
    return await task.scope(|s| async {
        let t1 = s.spawn(|| std.http.get_text(u1))
        let t2 = s.spawn(|| std.http.get_text(u2))
        return Ok((await t1?, await t2?))
    })
}
```

### 6.2. MLIR 데이터 병렬화 (`std.par`) — CPU SIMD & GPU 오프로드

계산 커널에는 `std.par` (`map`, `zip_map`, `reduce`)를 사용한다. MLIR 백엔드가 이를 CPU SIMD(AVX/NEON) 또는 GPU 커널로 하강한다.

- **GPU 커널 안전 규칙 (`E5010: dynamic_rc_in_kernel`):** `std.par.*` 클로저 내부에서는 동적 힙 할당·RC 연산·문자열 생성을 금지하고 순수 스칼라 연산만 허용한다.
  - **허용:** 수치 리스트 원소, 캡처된 스칼라, 스칼라 연산, 같은 규칙을 지키는 함수 호출. 제네릭 함수는 호출의 타입 인자를 적용해 판단한다. 반복문, `mut` 변수, `match`, 계약도 쓸 수 있다. 커널의 본문이나 커널이 부르는 함수가 이를 쓰면 SIMD나 GPU 코드 없이 CPU에서 일반 반복문으로 실행한다.
  - **거부:** 문자열, 리스트·맵·구조체·튜플·클로저·`Some`·`Ok` 생성, 힙 값 캡처, `print`·`println`, C·Python 호출, 클로저 호출, 중첩 `std.par`.
  - **힙 값 캡처 해결:** 스칼라를 호스트에서 먼저 읽는다(`let g_scale = g.scale`). `E5010` 패치가 이를 자동으로 적용한다.
- **GPU 아웃라이닝:** `avocet emit-mlir --gpu`는 원소별 커널을 `gpu.module`로 분리하고 다음 코드를 생성한다.
  - NVIDIA PTX (`--emit-ptx`, `--emit-nvvm`)
  - Vulkan·WebGPU용 SPIR-V (`--emit-spirv`)
  - Metal (`--emit-msl`, `f64` 제외)

  CPU SIMD와 GPU의 scale-add 및 affine map은 곱셈과 덧셈을 각각 반올림한다. 리덕션의 누적 순서는 스칼라 루프와 다를 수 있다. GPU 하강을 지원하지 않는 커널은 CPU에서 실행한다.
- **`requires`와 조합:** 배열 길이 일치 사전 조건을 선언하면 MLIR이 내부 루프 경계 검사를 제거한다.

```avocet
pub fn scale_add(a: [f32], b: [f32], alpha: f32) -> [f32]
    requires a.len == b.len
{
    return std.par.zip_map(a, b, |x, y| alpha * x + y)
}
```

---

- **네이티브 Fat Binary.** `avocet build --fat <파일 또는 프로젝트>`는 CPU 프로그램과 함께 PTX, SPIR-V, 생성 가능한 MSL을 내장한다. `avocet run --fat`은 빌드 후 실행한다. 지원되는 원소별 커널의 입출력 합계가 이산 GPU에서 64 KiB, 통합 메모리에서 16 KiB 이상이면 GPU에서 실행한다. 드라이버 오류나 GPU 메모리 부족 시 CPU로 전환한다. `AVOCET_BACKEND=cpu`는 CPU 경로를 지정한다. `--strict-gpu`는 비어 있지 않은 지원 커널을 크기와 관계없이 GPU에서 시도하며, 디스패치 실패 시 종료 코드 `102`를 반환한다.

### 현재 백엔드 제한 사항

호스트 네이티브 타깃의 `check`, `run`, `build`는 미지원 맵·클로저 레이아웃, 가변 캡처, 미지원 비동기 실행 구문에 `E4017`을 표시한다. 맵 값은 네이티브 백엔드가 저장과 해제를 기술할 수 있는 구체 타입을 지원한다. 모든 폭의 스칼라, 문자열, 네이티브 레코드와 튜플, enum, 옵션, `Result`, 스칼라·문자열·호출 가능한 값·레코드·태그 값과 스칼라·문자열 리스트의 리스트, 맵, 호출 가능한 값, 런타임 핸들, 128비트 `Id<T>` 값이 여기에 속한다. 옵션, `Result`, enum의 상자는 두 워드 이하 payload(`Id<T>??`, `Result<Id<T>, E>`, `Id<T>`를 담은 enum 포함)를 지원하며, 미지원 값은 구조적 사유와 함께 보고한다. 클로저는 맵 값으로 쓸 수 있는 모든 타입을 캡처할 수 있다. `E4017` 메시지는 지원하지 않는 값이나 연산, 그 위치, 타깃을 표시한다. `wasm32-wasip2`는 게스트 내부의 함수 값을 지원한다. 이 타깃의 `check`와 `build`는 미지원 호출 배치와 공개 WIT 시그니처의 함수 값을 `E4017`로 보고한다. [타깃 지원표](../reference/target-support.md#언어-기능)를 참고한다. 지원되는 맵 레이아웃의 맵 순회는 네이티브 코드로 생성된다. 컬렉션 어댑터는 모든 함수 값을 받으며, 수신자를 평가한 뒤 한 번만 평가한다. 인라인 `std.par` 커널은 명세에 정의된 람다 형태를 지원한다. 비동기 함수나 블록 외부의 `await`는 `E4018`이다. 코어 WebAssembly는 스칼라 함수를 내보내며 미지원 연산이 있으면 빌드에 실패하고, `avocet check --target wasm32-wasip2`는 빌드 전에 이를 `E4017`로 진단한다.

네이티브 호스트에서 `check`, `run`, `build`는 모든 구체화된 함수·메서드·테스트 본문에 소유권 CFG 선택 분석을 수행한다. 거부된 본문은 `AVOCET_STRICT_ALLOC_AUDIT` 설정과 관계없이 `E4017` 오류로 보고한다. 소유권 분석 경로에서는 `u64` 지역 변수, 매개변수, 반환값을 힙 값과 함께 다룰 수 있다.

## 7. 제로 코스트 C / Python FFI

### 7.1. C FFI (`use c`)

별도의 `extern "C"` 래퍼 없이 C 헤더를 직접 임포트한다.

- C 호출은 `ffi { ... }` 블록으로 감싸며, 전달된 버퍼는 호출 기간 중 자동 Pinning(`flags.pinned = 1`)된다.
- **Null 체크 필수 (`E6022`):** C 포인터는 `ffi.Ptr<T>?`로 매핑되므로 `?` 또는 `??`로 검증해야 한다.
- **외부 뷰 탈출 금지 (`E6010`):** `ffi.View<T>`는 구조체 저장·함수 반환이 불가하며, 장기 보관 시 `.to_owned()`로 복사한다. `ffi.View<T>`와 `ffi.PinGuard<T>`는 옵션·`Result`·튜플·컬렉션 등 다른 값 안에 저장할 수 없다(`E6010`, [3장 규칙 8](#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)). `ffi.Ptr<T>?`는 저장할 수 있다.
- **콜백 (Week 92, FFI-7):** 함수 포인터 매개변수는 API가 `void *` 사용자 데이터를 함께 넘기면 Avocet 함수 값(함수, 람다, 그 밖의 함수 값)을 받는다. API의 사용자 데이터는 콜백 바로 뒤의 `void *` 매개변수이고, 없으면 바로 앞의 것이다. Avocet이 이 값을 채우므로 인자로 쓰지 않는다. 사용자 데이터가 없는 콜백은 `E4001`이다.
  - 콜백은 첫 매개변수가 `void *`이면 그 자리로, 아니면 마지막 매개변수로 사용자 데이터를 받는다. 둘 다 `void *`이면 `check`가 `E4001`을 보고하고 위치 지정을 요구한다. 위치는 `ffi.callback(f, user_data: N)`으로 쓰며, `N`은 콜백의 C 매개변수를 0부터 센 번호다.
  - 콜백의 Avocet 타입은 나머지 매개변수와 반환값으로 정한다. `uint64_t`·`size_t`를 뺀 C 정수, `bool`, `float`, `double`, 포인터(`ffi.Ptr<T>?`)를 쓸 수 있고 `void` 반환은 `()`이다. 예를 들어 `int32_t (*)(void *ud, int32_t x)`는 `fn(i32) -> i32`를 받는다. 다른 매개변수 타입은 `E4001`이며 진단이 그 타입을 밝힌다. `avocet_query_symbol`은 이 타입을 보여 준다.
  - 함수 값을 직접 넘기면 동기 콜백이다. C는 호출한 스레드에서 반환 전에만 호출하며 콜백을 보관할 수 없다. 캡처한 문자열과 리스트는 호출 동안 고정된다.
  - 생략 가능한 콜백에는 `none`을 넘긴다. C는 콜백과 사용자 데이터로 `NULL`을 받는다.
  - 콜백 대상 함수는 네이티브 경로로 컴파일할 수 있어야 한다(아니면 `E4017`).
- **보관 콜백 (Week 92, FFI-8, D3):** 콜백을 보관하는 API(이벤트 핸들러 등)에는 `let cb = ffi.callback(f)`를 넘긴다. 결과인 `ffi.Callback<F>`가 `f`를 소유한다. `defer cb.release()`로 해제하며(누락 시 `W6030`), C에 넘겨도 해제 책임은 넘어가지 않는다. C 호출 인자 자리에 바로 쓴 `ffi.callback(f, user_data: N)`은 동기 콜백이므로 해제가 필요 없다.
  - C는 함수 자체가 아니라 런타임 표의 슬롯과 세대로 이루어진 핸들을 사용자 데이터로 받는다. `release()` 뒤에 C가 호출하면 `ffi.callback` 위치를 가리키는 `E3022`(`callback_released`)로 trap한다. 두 번 해제해도 아무 일도 일어나지 않는다.
  - 보관 콜백은 만든 스레드에서만 실행한다. 그 스레드에서 호출하면 바로 실행한다. 다른 C 스레드에서 호출하면 인자를 복사해 만든 스레드의 큐에 넣는다. `ffi.poll_callbacks()`는 큐의 호출을 도착 순서대로 실행하고 실행한 개수(`i64`)를 반환한다. `release()`는 그 콜백의 대기 중인 호출을 먼저 실행한다.
  - 다른 스레드에서 호출한 `void` 콜백은 C에 바로 반환한다. 값을 반환하는 콜백은 만든 스레드가 큐를 비워 결과가 나올 때까지 호출한 C 스레드를 막는다. 만든 스레드가 큐를 비우지 않고 그 C 스레드를 기다리거나(join, 그 스레드가 쥔 잠금 대기) 이미 종료했으면 두 스레드가 교착 상태에 빠진다.
  - 콜백 안의 trap은 C 프레임을 거쳐 되감지 않는다. 빌드한 프로그램은 trap을 보고하고 바로 종료 코드 101로 끝난다. `test`에서는 콜백이 C에 0을 반환하고, C 함수가 Avocet으로 반환한 뒤 trap을 보고한다.
  - 제한: 콜백은 구조체 값이나 `uint64_t`·`size_t`를 받거나 반환할 수 없다. Week 95부터 Release 빌드는 콜백을 만들고 넘기고 처리하고 해제하는 함수를 LLVM으로 컴파일한다.
- **Python 콜백:** Python에는 일반 변환 인자를 전달하며 Avocet 클로저의 소유권을 넘기는 경로는 제공하지 않는다.
- **리소스 해제 경고 (`W6030`):** C 리소스 생성 함수(`*_open`, `*_create`, `malloc`)는 반드시 `defer ffi { ... }`와 짝지어야 한다.
- **비동기·장기 포인터:** 호출 경계를 넘어 포인터가 유지될 때는 `let guard = ffi.pin(buf)` (`ffi.PinGuard<T>`)를 사용한다. 해제는 `defer guard.release()`로 한다 (누락 시 `W6030`).
- **Pinning 4대 규칙 (RFC-0004):** (1) 외부 호출 인자는 호출 동안 Pinning되며 `drop`은 호출 이후로 지연된다; (2) Pinning된 객체는 FBIP 재사용·제자리 해제가 금지되고 마지막 unpin 때 해제된다. 외부 코드에 주소가 노출되는 바이트(문자열, 리스트 버퍼)는 재진입 변경으로 제자리에서 바뀌지 않는다. 먼저 복사(CoW)하고 기존 버퍼는 마지막 unpin 시 해제한다. 레코드·튜플도 같은 방식으로 복사하고, 주소가 노출되지 않는 불투명 객체인 맵·풀은 제자리에서 고친다; (3) `ffi.View<T>`는 2급 시민이다 (구조체 필드·반환·`Ok`/`Some` 페이로드 불가); (4) `ffi.pin` 가드는 `release()` 전까지 호출 경계를 넘어 유지된다.
- **얕은 고정:** 고정은 고정한 객체 자신의 주소와 바이트만 보존한다. 고정 중에 Avocet이 레코드·튜플·리스트를 고치면 사본이 자식(필드 값, 리스트 원소)의 소유권을 넘겨받는다. 그래서 고정된 원본에 남은 자식 참조는 고정이 풀리기 전에도 무효가 될 수 있다. 이 때문에 외부 코드가 읽거나 쓰는 주소는 Avocet이 소유한 참조를 담지 않는 바이트만 가리킨다. 지금은 `str`의 바이트와 C 스칼라 리스트의 원소 버퍼다. 레코드·튜플·enum·옵션 상자·맵·풀을 `ffi.pin`하면 고정이 풀릴 때까지 해제되지 않을 뿐, 그 주소는 외부에 노출되지 않는다.
- **발산 `return` 식:** 값이 필요한 위치에 `return [expr]`을 쓸 수 있다. 예: `let p = ffi { c.getenv(k.as_c_str()) } ?? return none` — `E6022` 자동 패치가 정확히 이 가드를 삽입한다.
- **헤더 투영 (Week 42):** `use c`는 함수 원형, `typedef` 체인, 정수 `#define`·열거자, `c_layout` 구조체를 읽는다. `sqlite.SQLITE_ROW` 같은 상수는 `i32` 리터럴로 치환된다. `p.field`는 `ffi.Ptr<S>`를 통해 스칼라·포인터 필드를 읽으며, 포인터 필드의 타입은 `ffi.Ptr<T>?`이다. `long`·`size_t`와 플랫폼·아키텍처·C 표준 미리 정의 매크로는 호스트가 아닌 빌드 타깃을 따른다(`check --target`, `build --target` 포함). `__cplusplus`는 미리 정의하지 않는다. 포함 파일은 순서대로 매크로 상태를 공유하며 `#undef`, 포함 가드, `#pragma once`를 반영한다. 스캐너는 `#if`, `#ifdef`, `#ifndef`, `#elif`, `#elifdef`, `#elifndef`, `#else`, `#endif`를 처리한다. 정수 조건식은 C의 우선순위, 단축 평가, 전처리 과정의 `intmax_t` / `uintmax_t` 부호 변환과 0 나눗셈 규칙을 따른다. 정의되지 않은 식별자는 보통 0이다. 찾지 못한 헤더가 정의했을 수 있는 식별자는 미지로 취급한다. 다만 `_WIN32`, `__linux__`처럼 컴파일러나 대상을 나타내는 매크로는 확정한다. `#ifndef`는 포함 가드와 기본값에 쓸 수 있다. 찾지 못한 표준 정수 헤더의 값은 대상 데이터 모델로 제공하고, 찾지 못한 `stdbool.h`, `stdalign.h`, `stdnoreturn.h`, `iso646.h`는 C17이 정한 매크로를 정의한다. `__has_include`는 찾은 헤더와 표준 C 헤더에 참이고 그 밖의 찾지 못한 헤더에 대해서는 미지다. 지원하는 `__has_attribute` 질의도 조건 연산자로 처리한다. 컴파일러 버전 값은 추측하지 않고 하한을 가진 범위로 다루며 범위 전체에서 결과가 같을 때만 비교를 판정한다. 조건을 판정할 수 없으면 가능한 각 갈래를 복제한 상태에서 스캔한다. `#else`가 없으면 아무 갈래도 선택하지 않는 경우도 비교한다. 선언 토큰, 매크로 상태, 포함 방문 상태가 다르면 파일·줄·조건을 담은 `E4002`로 헤더를 거부하고, 모두 같으면 결과를 병합한다. 단순 함수형 매크로 호출은 조건식에서 인자 치환과 재검사로 확장하며, `#`·`##`·가변 인자 등 불확실한 형태와 완전한 시스템 전처리는 지원하지 않는다. 생략 가능한 C 포인터 인자에는 `none`(`NULL`)을 전달한다.
- **C 전처리 세부 규칙:** C17 삼중자 치환(MSVC 대상 제외), 줄 이음, 주석의 공백 치환 순서를 거친 뒤 지시문을 인식한다. `%:`도 지시문 표식이다. 본문이 빈 객체형 매크로는 빈 토큰 열로 확장하며 확장 결과가 문법 오류이면 미지로 둔다. `__DATE__`, `__TIME__`, `__FILE__`, `__LINE__`, `__TIMESTAMP__`, `__COUNTER__`, `__INCLUDE_LEVEL__`, `__BASE_FILE__`, `__FILE_NAME__` 같은 동적 내장 매크로는 정의되었지만 값은 미지로 다루며 `#undef`·재정의를 반영한다. 정수 조건의 문자 상수는 대상의 표현을 따른다. 최적화·PIC·예외·ISA·macOS 배포 타깃처럼 빌드마다 달라지는 옵션이나 지원하는 clang·MSVC의 버전에 따라 변하는 매크로는 미지지만, 대상의 기본 확장 모드를 뒤집는 옵션은 미지의 근거로 쓰지 않는다. 매크로 확장 결과의 `defined`도 clang처럼 평가한다. 지원하지 않는 문자 상수와 식은 미지로 둔다.
- **코드 생성·링크:** 플랫폼 C ABI로 직접 호출하며 래퍼를 생성하지 않는다. `ffi.Ptr<T>?`는 원시 포인터이고 `0`이 `none`이다. 문자열은 NUL 종료되므로 `s.as_c_str()`는 복사하지 않으며 리터럴은 정적 데이터를 가리킨다. 헤더에서 유도한 라이브러리가 기본이며, `[native]`의 라이브러리·검색 경로·런타임 파일 설정과 전이적 합성 규칙은 위 매니페스트 설명에 포함했다. 가변 인자 C 함수와 C++ 함수는 `check`에서 `E4001`이며 `extern "C"` 래퍼를 거친다.
- **리스트 (Week 91, D4):** C 스칼라(`bool`, `char` 크기 이상의 정수, `float`, `double`)를 가리키는 매개변수는 원소 타입이 정확히 일치하는 Avocet 리스트를 받는다. `const int32_t *`는 `[i32]`로, `int32_t *`는 Avocet `mut` 매개변수와 같은 표기인 `mut [i32]`로 투영한다. `mut [T]` 인자는 `mut` 매개변수 규칙을 따른다.
  - `let mut` 지역 변수만 넘길 수 있다(`E2042`).
  - 같은 변수를 두 `mut` 인자에 넘길 수 없다(`E2041`).
  - 호출 전에 리스트를 단독 소유로 만들므로(CoW) 다른 참조는 이전 값을 유지한다. 같은 변수를 한 호출의 읽기 인자와 `mut` 인자에 함께 넘길 때도 읽기 인자가 이전 값을 유지하도록 리스트를 한 번 복사한다.

  리스트는 호출 동안 고정되고, C는 복사 없이 원소를 가리키는 포인터를 받는다. C는 길이 안에서 원소를 읽을 수 있고 `mut [T]`이면 쓸 수도 있지만, 크기는 바꿀 수 없다. 길이는 호출자가 API의 길이 매개변수로 넘긴다. 그 밖의 규칙은 다음과 같다.
  - 원소 타입이 다르면(`const int32_t *`에 `[i64]`) `E4001`이다.
  - 빈 리스트는 null이 아닌 포인터를 넘기며, C는 이 포인터를 역참조하면 안 된다.
  - 일반 `char *`는 C 문자열(`s.as_c_str()`)로 유지하며 `[i8]`·`[u8]`도 받는다.
  - `void *`는 모든 C 스칼라 리스트를 받는다.
  - 리스트는 `i8`·`u8`·`bool`, `i16`·`u16`, `i32`·`u32`·`f32` 원소를 자연 크기(1, 2, 4바이트)로 저장한다.
  - 호출 뒤에도 C가 버퍼를 쓰려면 `ffi.pin`으로 고정한다. 그러면 이후 Avocet에서 리스트를 바꿀 때 리스트를 복사하므로, C는 고정한 버퍼를 계속 사용한다.
- **값으로 전달하는 구조체 (Week 91):** 필드가 C 스칼라, 포인터, 같은 조건의 중첩 구조체인 `c_layout` 구조체는 C 함수의 인자와 반환값으로 값 전달할 수 있다. 투영한 이름의 구조체 리터럴(`fd.Vec2i { x: 1, y: 2 }`)로 만들고 레코드처럼 필드를 읽는다. 포인터 필드의 타입은 `ffi.Ptr<T>?`이다. 호출은 각 플랫폼의 집합체 전달 규칙을 따른다.

  | 플랫폼 | 규칙 |
  | :--- | :--- |
  | Windows x64 | 1·2·4·8바이트 구조체는 레지스터로, 나머지는 복사본의 주소로 넘긴다. 큰 반환값은 숨은 포인터로 받는다. |
  | System V x86-64 | 8바이트 단위로 INTEGER·SSE를 분류한다. 16바이트를 넘거나 레지스터가 부족하면 메모리로 넘긴다. |
  | AArch64 AAPCS64 | 동질 부동소수점 집합체는 `v` 레지스터로, 그 밖의 16바이트 이하 구조체는 `x` 레지스터로, 더 큰 구조체는 주소로 넘긴다. 큰 반환값은 `x8`로 받는다. |

  비트필드, 공용체 멤버, 고정 길이 배열, 함수 포인터 필드가 있는 구조체나 불투명한 구조체는 만들 수 없고(`E4002`) 값으로 전달할 수도 없다(`E4001`). 진단은 해당 필드를 밝힌다. Week 95부터 Release 빌드는 C 스칼라와 리스트를 C에 넘기는 함수를 LLVM으로 컴파일한다. Week 96부터는 구조체를 값으로 넘기거나 돌려받는 함수와 `ffi.Ptr` 값을 가진 함수도 LLVM으로 컴파일한다. 두 백엔드는 위 표의 규칙을 하나의 공통 구현(`avocet-abi`)에서 가져오므로 Debug와 Release 빌드가 구조체를 같은 방식으로 넘긴다. Week 97부터는 `ffi.View`·`ffi.PinGuard` 값을 가진 함수도 LLVM으로 컴파일한다.
- **MCP:** `avocet_query_symbol("c:sqlite3.h:sqlite3_open")`은 C 원형, 투영된 Avocet 시그니처(리스트·구조체·콜백 포함, 숨은 사용자 데이터 매개변수 제외), null 가능 여부, 짝을 이루는 `defer` 해제 함수를 반환한다. 가변 인자 함수에는 `unsupported` 사유가 붙고, C++ 선언은 사유와 함께 `cpp_function`으로 답한다. `c::sqlite3.h::sqlite3_open`(`py::numpy::mean`도)도 같은 조회로 받는다.

```avocet fragment=sqlite
use c "sqlite3.h" as sqlite

pub fn sqlite_ver(path: str) -> Result<str, DbError> {
    let mut db: ffi.Ptr<sqlite.sqlite3>? = none
    let rc = ffi { sqlite.sqlite3_open(path.as_c_str(), ffi.addr_of(db)) }
    let handle = db ?? return Err(DbError.OpenFailed(rc))
    defer ffi { sqlite.sqlite3_close(handle) }

    let raw = ffi { sqlite.sqlite3_libversion() } ?? return Err(DbError.Unknown)
    return Ok(ffi.c_str_view(raw).to_owned())
}
```

### 7.2. Python FFI (`use py`)

CPython을 프로세스 내 C-API로 직접 호출하며, 모든 Python 예외는 `Result<T, PyError>`로 매핑된다.

- **CPU 버퍼.** `py.as_buffer(data)?`는 숫자 또는 불리언 리스트의 읽기 전용 PEP 3118 뷰를 복사 없이 제공한다. `py.as_writable_buffer(data)?`는 각 원소를 원래 타입의 크기로 연속 배치한 쓰기 가능 스냅샷을 반환한다. Python은 스냅샷을 보관하고 원본 Avocet 리스트와 독립적으로 수정할 수 있다. 두 함수의 반환 타입은 `Result<py.Object, PyError>`다. [쓰기 버퍼 예제](../../examples/ffi/writable_buffer.avo)
- **DLPack 및 텐서:** `py.to_dlpack(data)?`는 숫자 리스트를 복사해 소유 CPU 저장소를 갖는 DLPack 객체를 만든다. `py.from_dlpack(value)?`는 원래 CPU/CUDA 저장소를 공유하는 일회용 provider를 반환하고, `py.dlpack_to_list(value)?`는 지원되는 밀집 1차원 텐서를 호스트 리스트로 복사한다. `std.tensor.from_list<T>(values, shape) -> Result<Tensor<T>, str>`는 형상 텐서를 만들고 `std.tensor.from_dlpack<T>(value) -> Result<Tensor<T>, PyError>`는 DLPack을 `Tensor<T>`로 가져온다. `Tensor<T>`는 `shape`, `device_type`, `device_id`, `to_list`, `to_cpu`, `to_cuda(ordinal)`, `add(rhs)`, `matmul(rhs)`, `to_dlpack`을 제공한다. 타입·형상·연산 조건이 맞지 않거나 장치 작업이 실패하면 `Result`로 반환한다. CUDA 이동은 `to_cuda`로 명시하며 DLPack 교환은 가능한 경우 장치 저장소를 보존한다.
- **스레드 격리:** `py.Object`는 `task.scope`의 `spawn` 경계를 직접 넘길 수 없으며, 순수 Avocet 값 타입으로 변환하거나 `py.Shared<T>`를 사용한다.
- **스텁 타입 검사 (Week 43):** `use py "m"`은 모듈의 `.pyi` 스텁을 읽는다. 검색 순서는 소스 파일 옆, `-I` 디렉터리, `AVOCET_PY_STUB_PATH`, 호스트 인터프리터의 `sys.path`이며, 스텁을 함께 배포하는 패키지(NumPy)는 설치만 하면 된다. 오버로드, PEP 695 제네릭, 재노출(`from numpy._core.fromnumeric import mean`)을 따라간다. 모든 호출과 속성 읽기(`math.pi?`)는 `Result<T, PyError>`를 반환한다. `T`는 스텁에서 정해지고(`float` → `f64`, `int` → `i64`, `bool`, `str`, `None` → `()`, `list[float]` → `[f64]`), 스텁이 하나의 타입을 주지 않으면 문맥이 정하며(`let m: f32 = np.mean(a)?`), 그 밖에는 `py.Object`이다. 진단: `E4002`(스텁에 없는 이름), `E4003`(위치 인자 개수), `E4001`(인자 타입 불일치 또는 변환 불가). 스텁이 없는 모듈은 동적으로 호출한다.
- **값 변환:** 인자는 정적 Avocet 타입에 따라 변환된다. 숫자, `bool`, `str`, 이들의 리스트(Python 리스트로 복사), `py.Object`를 전달할 수 있다. `py.Object` 메서드: `attr(name)`, `to_f64()`, `to_f32()`, `to_i64()`, `to_bool()`, `to_str()`, `to_f64_list()`, `to_i64_list()`, `len()`이며 모두 `Result<_, PyError>`를 반환한다. `PyError`는 `type_name()`, `message()`를 제공한다. 내장 함수: `py.as_buffer(xs)`, `py.eval(src)`, `py.available()`, `py.free_threaded()`, `py.version()`.
- **런타임.** CPython은 실행 시 `AVOCET_PYTHON_LIB` 또는 `AVOCET_PYTHON` / `python3` / `python`으로 찾아 로드한다. 호출과 네이티브 객체 해제는 CPython에 스레드를 연결하고, GIL이 켜진 빌드에서는 GIL을 획득한다. `memoryview`는 열려 있는 동안 버퍼의 리스트를 고정한다. 네이티브 CFG로 하강할 수 있는 본문에는 `py.Object`와 `PyError`의 Perceus 해제를 삽입한다. 키워드 인수와 `py.Object`의 메서드 호출은 아직 지원하지 않는다.
- **MCP:** `avocet_query_symbol("py:numpy:mean")`은 스텁 오버로드와 투영된 Avocet 호출 시그니처를 반환한다.

```avocet
use py "numpy" as np
use py "torch" as torch

pub fn z_score(data: [f32]) -> Result<[f32], PyError>
    requires data.len > 0
{
    let arr = py.as_buffer(data)?
    let mean: f32 = np.mean(arr)?
    let sd: f32 = np.std(arr)?
    if sd == 0.0 { return Ok(data) }
    return Ok(std.par.map(data, |x| (x - mean) / sd))
}

pub fn torch_gelu(data: [f32]) -> Result<py.Object, PyError> {
    let input = py.to_dlpack(data)?
    let tensor: py.Object = torch.from_dlpack(input)?
    let output: py.Object = torch.nn.functional.gelu(tensor)?
    return py.from_dlpack(output)
}
```

---

## 8. 금지 패턴 (LLM 할루시네이션 방지 체크리스트)

| 금지 패턴 (타 언어 습관) | 올바른 Avocet 문법 | 에러 / 비고 |
| :--- | :--- | :--- |
| `fn f<'a>(x: &'a str)` | `fn f(x: str)` | 라이프타임·`&` 문법 없음 |
| `std::fs::read(...)` / `Unit::Kelvin` | `std.fs.read(...)` / `Unit.Kelvin` | `::` 사용 금지 |
| `if a && !b \|\| c` | `if a and not b or c` | 단어 논리 연산자만 허용 |
| `let x = null` / `None` | `let x: str? = none` | 소문자 `none`만 허용 |
| `try { ... } catch (e) { ... }` | `match res { Ok(v) => ... Err(e) => ... }` | 예외 구문 없음 |
| `let x = 10;` | `let x = 10` | 세미콜론 금지 |
| `class Child extends Base` | `struct` + `trait` + `impl` | 상속 없음, 조합만 허용 |
| `let f: f64 = int_val` | `let f: f64 = f64(int_val)` | 암묵적 형변환 금지 |
| `return ffi.c_str_view(p)` | `return ffi.c_str_view(p).to_owned()` | `E6010` 뷰 탈출 금지 |
| `async fn f`를 `let x = f()`로 호출 | `let x = await f()` | `E4029`. `main`을 포함해 호출하는 함수도 `async`다 |
| `let hs = [s.spawn(\|\| f()), s.spawn(\|\| g())]` / `h: TaskHandle<T>?` | 핸들마다 지역 변수(`let a = s.spawn(\|\| f())`)를 두고 스코프 안에서 `await a` | `E2044`(`ffi.View`/`ffi.PinGuard`는 `E6010`): 스코프 한정 값은 다른 값에 저장하지 않는다 |
| 정수 두 값의 나눗셈으로 실수 비율 계산 | `f64(a) / f64(b)` | 나눈 뒤 형변환하면 이미 소수부가 잘린다 |
| 불변 매개변수에 대입 | `let mut local = input`으로 지역 값을 만든 뒤 변경 | `E2042`. `mut` 매개변수로 바꾸면 호출자의 값이 변경된다 |
| `T?` 또는 `Result<T, E>`를 `T`로 사용 | 요구사항에 맞는 기본값을 `??`로 지정하거나 반환 타입이 허용할 때 `?`로 전파 | `E4001`. 패치에 제시된 기본값은 검토가 필요한 예시 |
| `std.par.map(xs, \|x\| "{x}")` | 순수 스칼라 연산만 유지 | `E5010` 커널 내 동적 RC 금지 |
| `", ".join(xs)` / `xs.sort()` / `s.length()` | `xs.join(", ")` / `xs.sorted()` / `s.len` | `E4008` (안전한 경우 이름 변경 패치) |
| `map`/`filter` 호출에 직접 쓴 클로저 안의 `?` | `match`나 `for` 루프 사용 | `E4015` 클로저 제어 흐름 |
| 에러 회피용 `requires`/`invariant` 삭제 | 호출부에 가드 추가 또는 로직 수정 | `W9001` 계약 약화 금지 |
| `#[inline]` / `#[cfg(...)]` / `@cfg(...)` | `@inline`. 플랫폼 차이는 `std`, HAL, 패키지에 둔다 | `#`는 `E1001`, 알 수 없는 Attribute는 `E4020`. 조건부 컴파일 없음 |

---

## 9. AI 에이전트 MCP 실행 프로토콜

`avocet spec`은 네트워크 연결이나 MCP 세션 없이 내장 `avocet://spec/compact` 리소스와 동일한 본문을 표준 출력에 쓴다.

1. **추측 전 조회:** 외부 모듈·C 헤더(`"c:header.h:fn"`)·Python 모듈(`"py:mod:fn"`) 호출 전 `avocet_query_symbol`로 정확한 시그니처와 `requires` 계약을 확인한다.
2. **가상 검증 우선:** 디스크 저장 전 `avocet_check(files, include_patches=true)`로 컴파일·Aliasing(`E2xxx`)·계약(`E3xxx`)을 검증한다.
3. **결정적 패치 적용:** 최신 진단의 `safe_auto_apply: true` 패치부터 검토한다. 요구 동작을 보존하는 경우 `avocet_apply_patch`에 `<diagnostic.id>:<patch.patch_id>`를 전달한다. `review_unsupported_operation` 패치는 수동 검토용 안내를 담는다. 공개 시그니처, 기본값, 산술 동작을 바꾸는 편집은 요구사항과 대조한다.
4. **에스컬레이션 규칙:** 동일 `(file, code, line)` 에러가 2회 연속 발생하거나 `escalation_recommended: true`가 반환되면 임의 수정을 멈추고 사용자에게 구조화된 선택지를 묻는다.
5. **테스트 통과 후 저장:** `avocet_run_tests`로 관련 인라인 테스트 및 `ensures` 사후 조건 통과를 확인한 뒤 최종 반영한다.

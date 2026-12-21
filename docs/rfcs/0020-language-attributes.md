# RFC-0020 — 언어 Attribute와 조건부 컴파일

- **상태:** Draft
- **작성일:** 2026-12-21
- **관련 구성 요소:** Lexer/Parser, HIR 이름 해석·타입 검사, 진단, MIR 최적화, 패키지 manifest, Cranelift, MLIR/LLVM, WASM
- **관련 작업:** LANG-6, [RFC-0019](0019-structural-value-comparison.md), [0.1.4 일정](../roadmap/schedule-0.1.4.md)

## Summary

선언에 적용하는 built-in Attribute 네 가지를 도입하는 방안을 제안한다.

| Attribute | 목적 | 제안 효과 |
| --- | --- | --- |
| `@inline` | 함수 인라인 최적화 힌트 | backend에 인라인을 요청하되 결과를 보장하지 않음 |
| `@deprecated` | 사용 중단 예정 API 표시 | 사용 위치에 warning과 대체 안내 표시 |
| `@cfg` | 조건부 컴파일 | target/feature 조건이 거짓인 선언을 현재 compilation unit에서 제외 |
| `@experimental` | 안정화되지 않은 API 표시 | 사용 위치에 experimental warning 표시 |

이 RFC는 Attribute 문법과 컴파일 단계에서의 기본 계약을 제안한다. 기능별 인자, 안정화 정책, manifest feature 선언과 warning 제어 방식은 검토가 필요하다. 현재 언어에는 사용자 Attribute 문법이나 아래 built-in이 없으므로 이 문서는 구현 약속이 아니다.

## Motivation

프로젝트는 함수 인라인 의도, API deprecation, target별 선언 선택, 실험적 API 상태를 표시할 공통 언어 수단이 없다. 코드 주석만으로는 compiler가 검증하거나 호출자에게 일관된 진단을 낼 수 없다. 특히 `@cfg`는 미지원 target용 선언을 이름 해석 전에 제외하는 계약이 필요하고, 나머지 세 Attribute는 최적화 또는 호출 경계의 diagnostic 시점이 명확해야 한다.

## Proposed Design

### 선언 형식과 처리 순서

Attribute는 item 선언 앞에 쓴다. 예시 문법은 다음과 같다.

```avo
@inline
fn parse_fast(input: str) -> Result<Value, Error> { ... }

@deprecated(since: "0.2.0", note: "Use parse_fast instead")
fn parse(input: str) -> Result<Value, Error> { ... }

@cfg(target = "wasm32-wasip2")
fn platform_clock() -> i64 { ... }

@experimental(since: "0.1.5", note: "The API may change")
pub fn query_stream() -> Stream { ... }
```

Compiler는 attribute token을 parse하고 attribute-specific constant arguments를 검증한다. `@cfg` 선택은 비활성 item의 이름 해석, type checking, code generation보다 먼저 적용한다. 활성 item에 대해서는 나머지 Attribute를 validate하고 HIR에 보존한다. 잘못된/중복 Attribute와 알 수 없는 built-in 이름은 compile-time error다. 여러 `@cfg`가 한 선언에 붙으면 모두 참이어야 활성화한다.

첫 버전은 함수, 타입, 모듈 및 상수/정적 선언 같은 top-level item에만 적용한다. statement, expression, field와 parameter Attribute는 범위가 별도로 합의될 때까지 허용하지 않는다. Attribute는 lexical position에 붙은 선언에만 효력이 있고, re-export가 원래 선언의 deprecation/experimental metadata를 보존할지는 아래 미결정 항목이다.

### `@inline`

`@inline`은 함수 body를 가능한 호출 위치에 inline하려는 최적화 힌트다. 첫 버전은 인자 없는 형식만 제안한다. `@inline`은 반드시 inline, 반드시 out-of-line, 코드 크기 또는 성능을 보장하지 않는다. backend가 무시할 수 있으며 컴파일 결과의 언어 의미와 ABI는 힌트 유무로 달라지면 안 된다. recursive function, address-taken function, generic specialization, cross-module visibility를 backend가 각자 임의로 처리하지 않도록 common HIR/MIR metadata로 전달한다.

`@inline`은 `@noinline` 또는 always-inline 보장과 동등하지 않다. 그런 제어가 필요하면 별도 Attribute 제안으로 다룬다. 성능 이득을 주장하려면 backend별 실제 inline evidence와 benchmark를 기록한다.

### `@deprecated`

`@deprecated`는 public 또는 package API item에 표시하며 선언 자체는 유지한다. 해당 API를 외부 consumer가 직접 참조/호출하면 warning을 발생시키고, 선택적 `since`와 `note` 문자열을 메시지에 포함한다. 경고는 선언 때가 아니라 use site에 위치한다. 같은 모듈 내부의 compatibility wrapper 및 구현 호출을 경고할지, re-export가 metadata를 유지할지, version 문자열 형식을 어떻게 검증할지는 미결정이다.

이 Attribute는 API 제거 시점이나 지원 버전을 강제하지 않는다. source compatibility 유지 기간과 제거는 별도 release/deprecation policy를 따른다. compiler warning을 error로 바꾸는 일반 warning-control 정책이 확정되지 않았다면 이 RFC에서 별도 suppression 문법을 추가하지 않는다.

### `@experimental`

`@experimental`은 public/package API가 안정화되기 전에 사용될 수 있음을 표시한다. 활성 consumer에서 직접 참조하거나 호출할 때 warning을 제안하며, 선택적 `since`와 `note`를 제공한다. Attribute 자체가 기능을 enable하거나 ABI를 변경하지 않고, 안정성/호환성을 보증하지 않는다. 사용자는 versioned package release note와 API 문서에서 상태를 함께 볼 수 있어야 한다.

`@experimental`을 사용하려면 opt-in feature flag를 요구할지, 기본 warning으로 충분한지 미확정이다. 실험 기능이 parser/type system에 영향을 주는 경우에도 Attribute가 비활성 기능을 자동으로 안전하게 격리하는지는 별도 feature gating 계약으로 결정한다.

### `@cfg`

조건식은 compile-time에 결정되는 제한된 boolean expression이다. 제안 predicate는 `target = "..."`와 `feature = "..."`이며 `all(...)`, `any(...)`, `not(...)`로 조합한다.

```avo
@cfg(all(target = "wasm32-wasip2", feature = "web"))
pub fn browser_entry() { ... }

@cfg(not(target = "wasm32-wasip2"))
fn native_entry() { ... }
```

평가 결과가 false인 item은 현재 target/feature compilation에서 존재하지 않는 것으로 취급한다. 그 body는 parse error recovery를 제외하고 name resolution, type checking 및 code generation에 참여하지 않는다. 이로써 다른 target에서 정의되지 않은 type이나 symbol을 조건부 선언의 inactive body가 요구하지 않게 한다. `@cfg`는 runtime branch, dead-code hint 또는 보안 경계가 아니다.

`target` 값은 [target support 표](../reference/target-support.md)의 canonical target name만 허용하는 방안을 제안한다. unknown target/predicate와 미선언 feature는 오타를 숨기지 않도록 compile-time error로 처리한다. `feature` predicate를 채택하면 package manifest에 명시적인 feature 선언과 dependency propagation 규칙이 필요하다. 현재 manifest feature contract가 확인되지 않았으므로 Cargo feature를 Avocet feature로 암묵 사용하지 않는다.

동일 이름의 대체 선언을 target별로 둘 수 있지만 한 compilation에서 두 선언이 함께 활성화되면 기존 duplicate declaration 진단을 낸다. 모든 지원 target 조합에서 선언이 하나씩 존재하는지 검사할 별도 matrix 검증은 build/test 도구가 제공해야 하며, 단일 target의 일반 compile은 다른 target을 자동으로 빌드하지 않는다.

### Diagnostics and backend contract

잘못된 Attribute, 잘못된 인자 타입/값, 지원하지 않는 적용 대상은 HIR/codegen 이전 진단으로 처리한다. Deprecated/experimental warning은 source span과 선언 위치를 연결한다. warning code와 warning-as-error 설정은 diagnostics 정책을 검토해 배정하고, 이 Draft에서는 번호를 예약하지 않는다.

`@cfg`는 모든 backend에서 동일한 item set을 만들며, `@inline`은 결과 의미가 동일해야 한다. JIT, Debug/AOT, LLVM Release, WASM에서 선택된 선언과 관련 diagnostic가 일치해야 한다. `@inline` 최적화 적용 비율은 backend 특성일 수 있지만 source-level 결과를 바꾸면 안 된다.

## Compatibility

현재 프로그램은 Attribute를 사용하지 않으므로 새로운 문법은 기존 source와 충돌하지 않아야 한다. Attribute를 지원하지 않는 버전의 compiler는 unknown Attribute를 명확히 거부한다. `@cfg` 도입 뒤 target마다 public item set이 달라질 수 있으므로 package consumer에 노출되는 API와 generated docs는 target selection을 표시해야 한다. `@inline`을 제거하거나 무시해도 프로그램 결과는 같아야 한다. deprecation/experimental warning은 기본 build 성공 여부를 바꾸지 않는 것을 제안한다.

## Alternatives

- **주석/문서 규약만 사용:** parser와 compiler 변경은 없지만 최적화 의도, 조건부 선언 및 use-site warning을 기계적으로 적용할 수 없다.
- **각 도구의 별도 설정:** build script나 manifest에서 target별 source를 선택할 수 있으나 IDE, `check`, 패키지 consumer 간 source set 일치가 어렵다.
- **`@inline`을 강제 코드 생성 지시로 정의:** 사용자의 의도를 강하게 반영하지만 backend 간 동등한 구현 보장이 어렵고 코드 크기/ABI와 결합된다.
- **`@experimental`은 opt-in 성공 시에만 허용:** 사용 통제를 강화하지만 feature propagation, dependency semantics, 개발 중 usability를 함께 설계해야 한다.

## Unresolved Questions

- Attribute의 정확한 token grammar, key/value 문법, string escaping과 중복 처리 규칙은 무엇인가?
- 허용 item은 함수만인가, 타입·모듈·상수·필드까지 포함하는가? `pub`, package-private 및 외부 import에 각각 어떤 규칙을 적용하는가?
- `@inline`은 단순 최적화 힌트로 충분한가? argument forms (`always`, `never`) 또는 별도 `@noinline`이 필요한가?
- `@deprecated`의 `since`는 Avocet version string인가? replacement 항목을 구조화할 것인가? 같은 package 내부 호출과 re-export에서 warning을 어떻게 처리하는가?
- `@experimental`은 경고, opt-in error, package feature 요구 중 무엇인가? 누가 상태를 안정화/해제하며 버전 호환 약속은 어떤가?
- `@cfg`에 feature predicate를 포함할 경우 manifest feature 선언, dependency forwarding, default feature와 lock/build reproducibility를 어떻게 정의하는가?
- 설정되지 않은 target/feature atom을 error로 처리할지 false로 처리할지, feature 이름 오타를 어떻게 진단하는가?
- `@cfg`가 `use`/import, module declaration, `main`, 테스트 및 generated bindings에 어떻게 작용하는가? inactive declaration의 syntax validation 범위는 어디까지인가?
- target별 public API 차이를 package metadata, API docs, IDE completion과 semantic versioning에 어떻게 노출하는가?
- warning code, suppression, warning-as-error와 IDE rendering은 기존 진단 체계에서 어떻게 제공하는가?
- Attribute metadata는 function pointer, JIT cache, LLVM module, WASM artifact 및 cross-module call boundary에 어떻게 보존되는가?

## Verification

승인 이후 검증은 다음을 포함한다.

- 각 Attribute의 유효/무효 문법, 인자, 중복, 적용 대상 및 source span 진단
- `@inline` on/off에서 JIT/Debug/LLVM/WASM 결과 동일성, recursive/address-taken/cross-module 함수 및 실제 inline evidence
- `@deprecated`와 `@experimental`의 직접 호출, import/re-export, 내부 wrapper, warning 위치 및 기본 build 성공 여부
- `@cfg`의 target/feature true·false, `all`/`any`/`not`, unknown atom, 중복 선언, 비활성 body의 unresolved symbol 및 syntax error 경계
- 대표 target matrix에서 `check`, `test`, `build`, IDE/HIR 결과와 선택 API set 일치
- 결정된 feature manifest 정책의 clean build, dependency propagation 및 재현성
- 실제 backend와 package consumer 경계를 포함한 diagnostics, generated docs 및 cache invalidation 회귀

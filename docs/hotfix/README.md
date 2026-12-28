# Hotfix 계획

hotfix 계획은 이슈별 작업의 범위, 근거, 구현 순서와 완료 조건을 기록한다. 백로그에서 옮긴 기능·성능·검증 과제는 초안이며 일정 배정을 뜻하지 않는다. 구현 설계 자체를 새로 정의하지 말고, 필요한 명세·설계 문서를 확인해 링크한다.

## 계획 파일 작성

1. [`template.md`](template.md)를 복사한다.
2. 파일 이름은 `YYYY-MM-DD-<주제>.md`로 정하고, 주제는 소문자와 하이픈으로 쓴다.
3. 재현 절차와 현재 결과를 기록하고, 예상 결과 및 원인 판단의 근거를 구분한다.
4. 변경 대상과 필요한 명세·설계·테스트를 식별하고, 작고 검증 가능한 구현 단계로 나눈다.
5. 관련 백엔드와 회귀 범위를 포함한 완료 조건을 적는다. 아직 확인하지 않은 결과를 완료로 표시하지 않는다.
6. hotfix가 끝나면 실제 변경과 검증 결과를 계획에 반영하고 문서를 `completed/`로 옮긴다. 장기 작업은 해당 마일스톤이나 백로그로 옮긴다.

완료된 계획은 [완료 hotfix 목록](completed/README.md)에서 찾는다.

## 계획 목록

위에서부터 하나씩 진행한다. 순서는 피해의 크기(메모리 안전성, 올바른 프로그램의 거부, 검증 신뢰성, 백엔드 차이, 성능, 새 기능)로 정하고, 같은 등급에서는 선행 관계를 따른다. 등급은 작업 순서만 나타내며 일정 배정이나 설계 승인을 뜻하지 않는다.

| 순서 | 등급 | 계획 | 범위 | 상태 |
| --- | --- | --- | --- | --- |
| 10c | P0 | [불변 리스트를 변경 메서드로 바꿀 수 있음](2026-12-28-immutable-list-mutation.md) | `let` 변수와 읽기 전용 매개변수의 `push`·`pop` 등이 호출자의 값을 바꾸고, 캡처한 리스트에서는 이중 해제 | 초안 |
| 10d | P0 | [`Result<T?, E>`에 `Ok(value)`를 넣으면 접근 위반이 발생함](2026-12-28-result-optional-payload.md) | `check`를 통과한 `Result<T?, E>` 값을 읽으면 접근 위반 | 초안 |
| 10e | P0 | [`T?` 값을 `(T?)?` 자리에 넣으면 감싸지 않음](2026-12-28-nested-optional-wrapping.md) | `check`를 통과한 `(T?)?` 값을 읽으면 접근 위반. `none`은 다른 값이 됨 | 초안 |
| 10f | P0 | [트레이트 구현이 매개변수에 `mut`를 붙여도 통과하고 접근 위반이 발생함](2026-12-28-trait-impl-mut-mismatch.md) | `score(self)`를 `score(mut self)`로 구현해도 `check`를 통과하고, 제네릭 호출에서 접근 위반 | 초안 |
| 10g | P0 | [좁은 정수가 든 튜플의 JSON 변환이 할당 밖의 메모리를 읽음](2026-12-28-json-tuple-integer-width.md) | 8·16·32비트 정수가 든 튜플을 변환하면 할당 밖의 메모리를 읽어 틀린 값을 냄 | 초안 |
| 11s | P1 | [`any`·`all`·`find`가 순회 중에 바뀐 원본을 읽음](2026-12-28-predicate-source-mutation.md) | 클로저가 원본을 바꾸면 틀린 답을 내거나 끝나지 않음 | 초안 |
| 11t | P1 | [실수를 `i64`로 바꿀 때 범위를 검사하지 않음](2026-12-28-float-to-i64-range.md) | 범위 밖의 값과 NaN이 `E3021` 없이 다른 값이 됨 | 초안 |
| 11u | P1 | [`Duration`의 덧셈과 뺄셈이 넘치면 부호가 바뀜](2026-12-28-duration-arithmetic-overflow.md) | JIT·Debug는 순환하고 Release의 `+`·`-`는 트랩해 백엔드마다 다름. 명세에 규칙 추가 필요 | 초안 |
| 11v | P1 | [`time.sec`와 `time.ms`가 큰 값을 잘못된 기간으로 바꿈](2026-12-28-duration-unit-overflow.md) | 긴 제한 시간이 음수가 됨. 11u와 같은 규칙으로 처리 | 초안 |
| 11w | P1 | [트레이트 메서드의 계약을 검사하지 않음](2026-12-28-trait-method-contract.md) | 위반을 진단 없이 무시. 구현이 계약을 물려받고, 구현체의 `requires` 추가는 오류(ADR-0030) | 초안 |
| 11y | P1 | [다형 재귀 함수에서 컴파일이 끝나지 않고 메모리를 소진함](2026-12-28-polymorphic-recursion.md) | `check`와 빌드가 끝나지 않고 초당 600MiB 이상 사용. 한도와 오류 코드 필요 | 초안 |
| 11z | P1 | [깊게 중첩한 블록에서 컴파일러가 비정상 종료함](2026-12-28-deep-block-nesting.md) | 수천 겹의 블록이나 긴 메서드 사슬에서 진단 없이 스택이 넘침 | 초안 |
| 12a | P1 | [뒤에 선언한 상수를 참조하면 빌드가 실패함](2026-12-28-const-forward-reference.md) | 선언 순서에 따라 올바른 프로그램이 `E4017`이나 위치 없는 오류로 실패 | 초안 |
| 12b | P1 | [상수의 순환 참조를 진단하지 않음](2026-12-28-const-cycle.md) | 쓰지 않는 순환 상수가 `check`를 통과한 뒤 빌드에서 실패. 12a와 함께 처리 | 초안 |
| 12c | P1 | [계약식의 `??`와 값 생성식이 빌드에서 실패함](2026-12-28-contract-coalesce.md) | 11e에서 대부분 해결됨. 값을 담는 enum 생성은 아직 `E4030`으로 잘못 거부 | 초안 |
| 12d | P1 | [계약식의 비트 연산과 시프트가 빌드에서 실패함](2026-12-28-contract-bitwise.md) | 11e에서 해결됨(네 백엔드에서 확인). 종료 처리만 남음 | 초안 |
| 12e | P1 | [계약식의 리스트 인덱스가 빌드에서 실패함](2026-12-28-contract-list-index.md) | 11e에서 해결됨(네 백엔드에서 확인). 종료 처리만 남음 | 초안 |
| 12f | P1 | [`T?` 자리의 값에 기대 타입 `T`가 전달되지 않음](2026-12-28-optional-slot-expected-type.md) | `let n: u8? = 5`, `[i64]? = []` 등을 거부하거나 코드 생성에서 실패 | 초안 |
| 12g | P1 | [네이티브가 여러 종류의 불변식을 거부함](2026-12-28-invariant-conditions.md) | 리스트 길이, 옵션, 중첩 필드 등을 쓰는 불변식이 있으면 구조체를 만들 수 없음 | 초안 |
| 12h | P1 | [`async` 블록의 `return`을 바깥 함수의 타입으로 검사함](2026-12-28-async-block-return-type.md) | 결과 타입이 바깥 함수와 다른 `async` 블록을 `E4001`로 거부 | 초안 |
| 12i | P1 | [비교식 두 개를 제네릭 호출로 읽음](2026-12-28-comparison-parsed-as-generic-call.md) | `both(a < b, c > (d))`를 거부 | 초안 |
| 12j | P1 | [조건식 안의 호출 인자에 구조체 리터럴을 쓸 수 없음](2026-12-28-struct-literal-in-condition-call.md) | `if fits(Size { w: 1 })`를 `E1025`로 거부 | 초안 |
| 12k | P1 | [맵 리터럴의 첫 키가 식이면 블록으로 읽음](2026-12-28-map-literal-first-key.md) | `{-1: "below"}`를 `E1023`으로 거부 | 초안 |
| 12l | P1 | [비트 연산식의 리터럴이 기대 타입을 받지 못함](2026-12-28-bitwise-literal-expected-type.md) | `let mask: u8 = 1 << 3`을 `E4001`로 거부 | 초안 |
| 12m | P1 | [`contains`와 `index_of`가 구조적 동등성을 지원하지 않음](2026-12-28-contains-structural-equality.md) | 원소가 레코드, 튜플, 옵션, 리스트면 `E4014` | 초안 |
| 12n | P1 | [`sorted`가 `bool`, 좁은 정수, `f32`를 지원하지 않음](2026-12-28-sorted-element-types.md) | 네이티브에서 `E4017` | 초안 |
| 12o | P1 | [네이티브가 `u64.to_str()`을 지원하지 않음](2026-12-28-u64-to-str.md) | `E4017`. 보간은 동작 | 초안 |
| 12p | P1 | [`println(duration)`을 거부함](2026-12-28-duration-direct-output.md) | `E4001`. 보간은 동작 | 초안 |
| 12q | P1 | [타입 자리의 `T??`를 해석하지 못함](2026-12-28-double-optional-type.md) | `i64??`를 `E1020`으로 거부 | 초안 |
| 12r | P1 | [`-> ()` 함수에서 `return ()`을 거부함](2026-12-28-unit-return-value.md) | `E4001` | 초안 |
| 12s | P1 | [패턴의 정수 리터럴 범위를 검사하지 않음](2026-12-28-pattern-literal-range.md) | `u8`의 `match`에서 `300`이나 `-1`을 받아들임 | 초안 |
| 12t | P1 | [사용자 타입의 연관 함수를 호출할 수 없음](2026-12-28-associated-function-call.md) | 선언은 통과하고 호출은 `E4002`. `Type.name()` 호출을 지원하고, 인스턴스를 통한 호출은 오류(ADR-0029) | 초안 |
| 12u | P1 | [클로저의 `mut` 매개변수가 호출한 쪽의 변수를 바꾸지 않음](2026-12-28-closure-mut-parameter.md) | `\|x: mut i64\| { x += 1 }`이 컴파일되지만 호출한 쪽의 값이 그대로임 | 초안 |
| 12v | P1 | [`ensures` 밖의 `old(...)`를 받아들여 잘못된 값을 냄](2026-12-28-old-outside-ensures.md) | 본문이나 `requires`의 `old(...)`가 `check`를 통과하고 틀린 값을 냄 | 초안 |
| 12w | P1 | [구조체와 enum의 타입 매개변수 제한을 검사하지 않음](2026-12-28-type-parameter-bounds.md) | `struct Ranked<T: Score>`에 `Score`를 구현하지 않은 타입을 받아들임 | 초안 |
| 12x | P1 | [`main`의 매개변수와 반환 타입을 검사하지 않음](2026-12-28-main-signature.md) | `main() -> str`과 매개변수가 있는 `main`이 `check`를 통과 | 초안 |
| 12y | P1 | [타입 매개변수가 있는 트레이트를 구현할 수 없음](2026-12-28-generic-trait-impl.md) | `impl Convert<str> for Celsius`를 `E4001`로 거부 | 초안 |
| 12z | P1 | [내장 타입에 구현한 트레이트의 메서드를 호출할 수 없음](2026-12-28-builtin-type-trait-impl.md) | `impl Doubled for i64`의 선언은 통과하고 호출은 `E4008` | 초안 |
| 13a | P1 | [두 트레이트의 메서드 이름이 같으면 제한을 통한 호출도 컴파일하지 못함](2026-12-28-trait-method-name-overlap.md) | `T: Named`로 한 트레이트만 지정한 호출도 `E4017` | 초안 |
| 13b | P1 | [`impl<T: Trait>`의 제한을 메서드 본문에서 쓸 수 없음](2026-12-28-impl-type-parameter-bound.md) | `impl<T: Score>`의 메서드에서 `self.item.score()`를 `E4008`로 거부 | 초안 |
| 13c | P1 | [`T: Display` 값을 보간하거나 출력할 수 없음](2026-12-28-display-generic-bound.md) | `T: Display`인 값의 `"{value}"`를 `E4001`로 거부 | 초안 |
| 13d | P1 | [식 안의 타입 인자에 함수 타입을 쓸 수 없음](2026-12-28-function-type-argument.md) | `Pool.new<fn(i64) -> i64>()`를 `E1023`으로 거부 | 초안 |
| 13e | P1 | [값이 없는 variant에 타입 인자를 적을 수 없음](2026-12-28-unit-variant-type-argument.md) | `Slot.Empty<i64>`를 `E4001`로 거부 | 초안 |
| 13f | P1 | [`mut` 매개변수가 있는 함수를 값으로 쓸 수 없음](2026-12-28-function-value-mut-parameter.md) | `let step = increment`가 `E4017`. 함수 타입에도 `mut`를 적을 수 없음 | 초안 |
| 13g | P1 | [표준 라이브러리 함수를 값으로 쓸 수 없음](2026-12-28-std-function-value.md) | `let root = std.math.sqrt`를 `E4002`로 거부 | 초안 |
| 13h | P1 | [컬렉션 메서드에 variant 생성자와 클로저 변수를 넘길 수 없음](2026-12-28-variant-constructor-adapter.md) | `[1, 2].map(Command.Set)`을 `E4001`로 거부 | 초안 |
| 13i | P1 | [변환 함수에 `i64` 범위를 넘는 리터럴을 쓸 수 없음](2026-12-28-u64-literal-conversion.md) | 명세의 예 `f64(18446744073709551615)`를 `E4001`로 거부 | 초안 |
| 13j | P1 | [문자열과 `Duration`에 `+=`를 쓸 수 없음](2026-12-28-string-compound-assignment.md) | `text += "b"`를 `E4001`로 거부 | 초안 |
| 13k | P1 | [중첩 튜플의 원소를 `t.0.1`로 읽을 수 없음](2026-12-28-nested-tuple-index.md) | `t.0.1`을 `E1021`로 거부 | 초안 |
| 13l | P1 | [옵션 타입 상수를 만들 수 없음](2026-12-28-const-optional.md) | `const LIMIT: i64? = none`이 `E4017` | 초안 |
| 13m | P1 | [`Ok(none) == Ok(none)`을 컴파일하지 못함](2026-12-28-ok-none-equality.md) | `Ok(none) == Ok(none)`과 `Ok([]) == Ok([])`이 `E4017` | 초안 |
| 13n | P1 | [`clone()`을 쓸 수 없음](2026-12-28-clone-method.md) | 명세가 안내하는 `clone()`을 `E4008`이나 `E4017`로 거부 | 초안 |
| 13o | P1 | [`[T?]`와 `Pool<T?>`에 `T` 값을 넣을 수 없음](2026-12-28-optional-element-insertion.md) | `[i64?]`의 `push(3)`이 `E4017`. `push(Some(3))`은 통과 | 초안 |
| 13p | P1 | [`std.io.print`와 `std.io.println`이 없음](2026-12-28-std-io-print.md) | `std.io.println("x")`를 `E4002`로 거부 | 초안 |
| 13q | P1 | [`TaskScope`를 받은 함수에서 태스크를 만들 수 없음](2026-12-28-scope-parameter-spawn.md) | `TaskScope` 매개변수의 `spawn`을 `E2044`로 거부 | 초안 |
| 13r | P1 | [커널이 호출하는 함수에 반복문과 가변 변수를 쓸 수 없음](2026-12-28-kernel-function-body.md) | 커널이 호출하는 함수의 반복문과 가변 변수를 거부 | 초안 |
| 13s | P1 | [커널에서 제네릭 함수를 호출하면 힙 타입으로 잘못 판단함](2026-12-28-kernel-generic-function.md) | `i64`로 호출한 제네릭 함수를 힙 타입 `T`로 보고 `E5010`으로 거부 | 초안 |
| 13t | P1 | [서로 다른 `impl` 블록의 중복 메서드를 `E4017`로 보고함](2026-12-28-duplicate-impl-method.md) | 오류가 중복을 언급하지 않고 네이티브 미지원으로 나옴 | 초안 |
| 13u | P1 | [타입 표기의 타입 인자 개수를 검사하지 않음](2026-12-28-type-argument-count.md) | `Holder<i64, str>`의 오류가 인자 개수 대신 네이티브 미지원으로 나옴 | 초안 |
| 13v | P1 | [함수 타입 안의 `[TaskHandle<T>]`를 `E4017`로 보고함](2026-12-28-scope-handle-function-type.md) | `E2044` 대신 호출 규약 미지원으로 보고 | 초안 |
| 13w | P1 | [오류가 있는 테스트 하나 때문에 다른 테스트까지 실행되지 않음](2026-12-28-test-error-isolation.md) | `avocet test`가 위치 없는 내부 오류로 끝나고 정상 테스트도 실행하지 않음 | 초안 |
| 14 | P2 | [Windows 신규 실행 파일 실패](2026-12-26-windows-new-exe-failures.md) | 갓 만든 실행 파일의 실행이나 덮어쓰기가 간헐적으로 실패. Windows CI에서도 발생 | 초안 |
| 16 | P2 | [비동기 취소 테스트의 간헐 실패](2026-12-26-async-cancellation-test-flakiness.md) | 검증 | 초안 |
| 19 | P2 | [릴리스 공개 심볼 비교](2026-12-26-release-symbol-comparison.md) | 검증 | 초안 |
| 30 | P3 | [태스크 스코프를 넘는 옵션 캡처](2026-12-26-task-scope-optional-captures.md) | 컴파일러와 백엔드 | 초안 |
| 31 | P3 | [LLVM 교차 타깃과 오브젝트 방출](2026-12-26-llvm-cross-target-objects.md) | 컴파일러와 백엔드 | 초안 |
| 34b | P4 | [편집 뒤 MCP 증분 검사가 느려짐](2026-12-27-mcp-incremental-check-latency.md) | 1만 줄 프로젝트의 증분 검사가 5.7 → 7.1ms. 상한 10ms 안 | 초안 |
| 35 | P4 | [Cranelift Map 빌린 투영](2026-12-26-cranelift-map-borrowed-projection.md) | 성능 최적화 | 초안 |
| 36 | P4 | [Map 조회의 Some 상자 할당](2026-12-26-map-option-allocation.md) | 성능 최적화 | 초안 |
| 37 | P4 | [Map 조회 오버헤드](2026-12-26-map-lookup-overhead.md) | 성능 최적화 | 초안 |
| 38 | P4 | [정렬 핫 패스 성능](2026-12-26-sorting-hot-path.md) | 성능 최적화 | 초안 |
| 38a | P4 | [`scale_add`의 SIMD 처리량](2026-12-27-simd-scale-add-throughput.md) | C SIMD의 75% 수준이고 측정이 흔들림 | 초안 |
| 38b | P4 | [레코드 재사용 갱신 성능](2026-12-27-fbip-tree-update-performance.md) | `tree_update`가 C의 76% 수준 | 초안 |
| 38c | P4 | [문자열 캡처 클로저와 enum 풀의 작은 성능 저하](2026-12-27-closure-and-pool-small-slowdowns.md) | Linux `closure_make_str` +5%, Windows `pool_msg` +5% | 초안 |
| 39 | P4 | [Id 그래프 최대 메모리](2026-12-26-id-graph-peak-memory.md) | 검증 | 초안 |
| 40 | P5 | [std.net 바이트 I/O와 UTF-8](2026-12-26-std-net-byte-io.md) | 표준 라이브러리 | 초안 |
| 41 | P5 | [고유 임시 파일](2026-12-26-unique-temp-files.md) | 표준 라이브러리 | 초안 |
| 42 | P5 | [크기 제한 및 청크 I/O](2026-12-26-bounded-io.md) | 표준 라이브러리 | 초안 |
| 43 | P5 | [표준 파일 핸들](2026-12-26-file-handles.md) | 표준 라이브러리 | 초안 |
| 44 | P5 | [HTTP 요청과 응답 값 타입](2026-12-26-http-value-types.md) | 표준 라이브러리 | 초안 |
| 45 | P5 | [HTTP 연결 재사용](2026-12-26-http-connection-reuse.md) | 표준 라이브러리 | 초안 |
| 46 | P5 | [HTTP 서버 단계별 종료](2026-12-26-http-graceful-shutdown.md) | 표준 라이브러리 | 초안 |
| 47 | P5 | [프로세스 스트리밍](2026-12-26-process-streaming.md) | 표준 라이브러리 | 초안 |
| 48 | P5 | [장기 실행 프로세스](2026-12-26-long-running-processes.md) | 표준 라이브러리 | 초안 |
| 49 | P5 | [자식 프로세스 트리 제어](2026-12-26-process-tree-control.md) | 표준 라이브러리 | 초안 |
| 50 | P5 | [JSON 유연한 디코딩](2026-12-26-json-flexible-decoding.md) | 표준 라이브러리 | 초안 |
| 51 | P5 | [DB 타입 있는 바인딩](2026-12-26-db-typed-bindings.md) | 표준 라이브러리 | 초안 |
| 52 | P5 | [타입 별칭](2026-12-26-type-aliases.md) | 언어 | 초안 |
| 53 | P5 | [트레이트 기본 메서드](2026-12-26-trait-default-methods.md) | 언어 | 초안 |
| 54 | P5 | [메서드 참조](2026-12-26-method-references.md) | 언어 | 초안 |
| 55 | P5 | [가변 캡처 클로저](2026-12-26-mutable-closure-captures.md) | 언어 | 초안 |
| 56 | P5 | [트레이트 객체](2026-12-26-trait-objects.md) | 언어 | 초안 |
| 57 | P5 | [운영체제 스크립트 런처](2026-12-26-os-script-launcher.md) | 도구 | 초안 |
| - | 보류 | [List Pool Closure 공통 값 저장](2026-12-26-shared-value-storage.md) | 성능 최적화. 선행 조건: RFC-0025 승인 | 초안 |
| - | 보류 | [WebSocket API 위치와 구현](2026-12-26-websocket-api.md) | 표준 라이브러리. 선행 조건: 표준 라이브러리와 별도 패키지 중 위치 결정 | 초안 |
| - | 보류 | [where 절](2026-12-26-where-clauses.md) | 언어. 선행 조건: 필요성 확인 | 초안 |
| - | 보류 | [원격 패키지 레지스트리](2026-12-26-remote-package-registry.md) | 도구. 선행 조건: 서비스 운영 결정 | 초안 |
| - | 보류 | [CUDA DLPack 왕복 검증](2026-12-26-cuda-dlpack-roundtrip.md) | 검증. 선행 조건: CUDA 러너 | 초안 |
| - | 보류 | [Linux 및 ARM64 CPU 성능 검증](2026-12-26-cpu-performance-linux-arm64.md) | 검증. 선행 조건: Linux·ARM64 장비 | 초안 |
| - | 보류 | [현재 명세 LLM 자가 치유율](2026-12-26-llm-self-healing-remeasurement.md) | 검증. 선행 조건: LLM 호출 비용과 모델 결정 | 초안 |
| - | 보류 | [Homebrew 배포](2026-12-26-homebrew-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [Cargo 배포](2026-12-26-cargo-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [WinGet 배포](2026-12-26-winget-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |

| 등급 | 기준 |
| --- | --- |
| P0 | 잘못된 메모리 접근 |
| P1 | 올바른 프로그램의 거부와 계약 불일치 |
| P2 | 검증의 신뢰성 |
| P3 | 백엔드 지원 차이 |
| P4 | 성능 |
| P5 | 새 라이브러리·언어·도구 기능 |
| 보류 | 선행 결정이나 외부 환경 필요 |

hotfix 계획은 [개발 로드맵](../roadmap/README.md)의 버전별 계획을 대체하지 않는다. 공개 의미론이나 내부 설계가 바뀌면 일반 문서 정책에 따라 명세·설계 문서도 함께 갱신한다.

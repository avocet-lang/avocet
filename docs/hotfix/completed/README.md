# 완료된 Hotfix

[진행 중인 계획 목록](../README.md) · 완료 상태로 기록된 hotfix와 검증 결과다.

| 계획 | 범위 | 상태 |
| --- | --- | --- |
| [`avocet-lsp`가 `stdlib/std/*.avo`를 표준 라이브러리 선언 모드로 인식하지 못함](2027-01-02-lsp-stdlib-declaration-mode.md) | 도구. `Avocet.toml` 밖의 `stdlib/std/*.avo`를 선언 모드로 검사하고 심볼·호버·자동완성·정의 이동 지원 | 완료 |
| [수치 트랩 위치 테스트가 Windows에서 항상 실패함](2026-12-30-windows-diagnostic-path-test.md) | 검증. 테스트가 `/`로 쓰는 진단 경로를 `\`로 검색함 | 완료 |
| [복사하는 동안 다른 스레드가 놓은 공유 리스트가 누수됨](2026-12-30-shared-list-cow-leak.md) | LLVM Release의 `avocet_cow_list`가 마지막 참조를 놓고도 원본을 해제하지 않음 | 완료 |
| [다른 모듈의 수정이나 `--verbose` 때문에 LLVM 오브젝트 캐시가 빗나감](2026-12-30-llvm-object-cache-global-names.md) | 앞 모듈에 레코드 하나를 더하면 `avo`의 `llvm-cache`가 `55/55`에서 `2/55`로 떨어짐 | 완료 |
| [`use py`가 하나라도 있으면 작업 공간 빌드 캐시를 쓰지 못함](2026-12-30-python-workspace-build-cache.md) | 바뀐 것이 없는 Python 작업 공간을 매번 다시 빌드함 | 완료 |
| [작업 공간 빌드에서 `std.time.ns` 링크 실패](2026-12-30-workspace-time-ns-link.md) | Windows에서 Debug와 Release 작업 공간의 `std.time.ns` 호출이 미해결 모듈 심볼을 남김 | 완료 |
| [LLVM Release에서 관리 참조가 있는 큰 레코드·튜플의 쓰기 시 복사 실패](2026-12-30-llvm-wide-record-cow.md) | 64워드를 초과하면 `avocet.make_unique`를 하강하지 못해 정상 프로그램의 Release 빌드가 실패함 | 완료 |
| [소스의 `use py` 글자 때문에 작업 공간 빌드 캐시가 꺼짐](2026-12-30-build-cache-python-text.md) | 문자열이나 주석에 글자만 있어도 바뀐 것이 없는 작업 공간을 매번 다시 빌드함 | 완료 |
| [태스크 스코프를 넘는 옵션 캡처](2026-12-26-task-scope-optional-captures.md) | 컴파일러와 백엔드 | 완료 |
| [태스크 스코프 사이에 바꾼 리스트를 다시 넘기면 해제된 메모리를 읽음](2026-12-30-list-update-between-scopes.md) | 한 번 승격한 리스트에 넣은 문자열의 참조 카운트가 스레드 사이에서 경합 | 완료 |
| [네이티브가 여러 종류의 불변식을 거부함](2026-12-28-invariant-conditions.md) | 리스트 길이, 옵션, 중첩 필드 등을 쓰는 불변식이 있으면 구조체를 만들 수 없음 | 완료 |
| [트레이트 메서드의 계약을 검사하지 않음](2026-12-28-trait-method-contract.md) | 위반을 진단 없이 무시. 구현이 계약을 물려받고, 구현체의 `requires` 추가는 오류(ADR-0030) | 완료 |
| [깊게 중첩한 블록에서 컴파일러가 비정상 종료함](2026-12-28-deep-block-nesting.md) | 수천 겹의 블록이나 긴 메서드 사슬에서 진단 없이 스택이 넘침 | 완료 |
| [다형 재귀 함수에서 컴파일이 끝나지 않고 메모리를 소진함](2026-12-28-polymorphic-recursion.md) | `check`와 빌드가 끝나지 않고 초당 600MiB 이상 사용. 한도와 오류 코드 필요 | 완료 |
| [오류가 있는 테스트 하나 때문에 다른 테스트까지 실행되지 않음](2026-12-28-test-error-isolation.md) | `avocet test`가 위치 없는 내부 오류로 끝나고 정상 테스트도 실행하지 않음 | 완료 |
| [커널이 호출하는 함수에 반복문과 가변 변수를 쓸 수 없음](2026-12-28-kernel-function-body.md) | 커널이 호출하는 함수의 반복문과 가변 변수를 거부 | 완료 |
| [`TaskScope`를 받은 함수에서 태스크를 만들 수 없음](2026-12-28-scope-parameter-spawn.md) | `TaskScope` 매개변수의 `spawn`을 `E2044`로 거부 | 완료 |
| [커널에서 제네릭 함수를 호출하면 힙 타입으로 잘못 판단함](2026-12-28-kernel-generic-function.md) | `i64`로 호출한 제네릭 함수를 힙 타입 `T`로 보고 `E5010`으로 거부 | 완료 |
| [`mut` 매개변수가 있는 함수를 값으로 쓸 수 없음](2026-12-28-function-value-mut-parameter.md) | `let step = increment`가 `E4017`. 함수 타입에도 `mut`를 적을 수 없음 | 완료 |
| [클로저의 `mut` 매개변수가 호출한 쪽의 변수를 바꾸지 않음](2026-12-28-closure-mut-parameter.md) | `\|x: mut i64\| { x += 1 }`이 컴파일되지만 호출한 쪽의 값이 그대로임 | 완료 |
| [Debug 빌드에서 `mut`로 넘긴 `Id<T>`가 잘못된 값이 됨](2026-12-30-mut-handle-argument.md) | 16바이트 핸들을 8바이트 칸에 저장해 옆 값을 덮어씀 | 완료 |
| [사용자 타입의 연관 함수를 호출할 수 없음](2026-12-28-associated-function-call.md) | 선언은 통과하고 호출은 `E4002`. `Type.name()` 호출을 지원하고, 인스턴스를 통한 호출은 오류(ADR-0029) | 완료 |
| [내장 타입에 구현한 트레이트의 메서드를 호출할 수 없음](2026-12-28-builtin-type-trait-impl.md) | `impl Doubled for i64`의 선언은 통과하고 호출은 `E4008` | 완료 |
| [타입 인자가 다른 제네릭 레코드의 메모리를 재사용함](2026-12-30-generic-record-reuse.md) | `Box<i64>`를 해제한 자리에 `Box<bool>`을 만들어 메모리 검사가 실패함 | 완료 |
| [두 트레이트의 메서드 이름이 같으면 제한을 통한 호출도 컴파일하지 못함](2026-12-28-trait-method-name-overlap.md) | `T: Named`로 한 트레이트만 지정한 호출도 `E4017` | 완료 |
| [타입 매개변수가 있는 트레이트를 구현할 수 없음](2026-12-28-generic-trait-impl.md) | `impl Convert<str> for Celsius`를 `E4001`로 거부 | 완료 |
| [표준 라이브러리 함수를 값으로 쓸 수 없음](2026-12-28-std-function-value.md) | `let root = std.math.sqrt`를 `E4002`로 거부 | 완료 |
| [컬렉션 메서드에 variant 생성자와 클로저 변수를 넘길 수 없음](2026-12-28-variant-constructor-adapter.md) | `[1, 2].map(Command.Set)`을 `E4001`로 거부 | 완료 |
| [구조체와 enum의 타입 매개변수 제한을 검사하지 않음](2026-12-28-type-parameter-bounds.md) | `struct Ranked<T: Score>`에 `Score`를 구현하지 않은 타입을 받아들임 | 완료 |
| [`T: Display` 값을 보간하거나 출력할 수 없음](2026-12-28-display-generic-bound.md) | `T: Display`인 값의 `"{value}"`를 `E4001`로 거부 | 완료 |
| [`impl<T: Trait>`의 제한을 메서드 본문에서 쓸 수 없음](2026-12-28-impl-type-parameter-bound.md) | `impl<T: Score>`의 메서드에서 `self.item.score()`를 `E4008`로 거부 | 완료 |
| [`time.sec`와 `time.ms`가 큰 값을 잘못된 기간으로 바꿈](2026-12-28-duration-unit-overflow.md) | 긴 제한 시간이 음수가 됨. 11u와 같은 규칙으로 처리 | 완료 |
| [`Duration`의 덧셈과 뺄셈이 넘치면 부호가 바뀜](2026-12-28-duration-arithmetic-overflow.md) | JIT·Debug는 순환하고 Release의 `+`·`-`는 트랩해 백엔드마다 다름. 명세에 규칙 추가 필요 | 완료 |
| [실수를 `i64`로 바꿀 때 범위를 검사하지 않음](2026-12-28-float-to-i64-range.md) | 범위 밖의 값과 NaN이 `E3021` 없이 다른 값이 됨 | 완료 |
| [좁은 정수가 든 튜플의 JSON 변환이 할당 밖의 메모리를 읽음](2026-12-28-json-tuple-integer-width.md) | 8·16·32비트 정수가 든 튜플을 변환하면 할당 밖의 메모리를 읽어 틀린 값을 냄 | 완료 |
| [`clone()`을 쓸 수 없음](2026-12-28-clone-method.md) | 명세가 안내하는 `clone()`을 `E4008`이나 `E4017`로 거부 | 완료 |
| [`contains`와 `index_of`가 구조적 동등성을 지원하지 않음](2026-12-28-contains-structural-equality.md) | 원소가 레코드, 튜플, 옵션, 리스트면 `E4014` | 완료 |
| [`Ok(none) == Ok(none)`을 컴파일하지 못함](2026-12-28-ok-none-equality.md) | `Ok(none) == Ok(none)`과 `Ok([]) == Ok([])`이 `E4017` | 완료 |
| [`sorted`가 `bool`, 좁은 정수, `f32`를 지원하지 않음](2026-12-28-sorted-element-types.md) | 네이티브에서 `E4017` | 완료 |
| [네이티브가 `u64.to_str()`을 지원하지 않음](2026-12-28-u64-to-str.md) | `E4017`. 보간은 동작 | 완료 |
| [옵션 타입 상수를 만들 수 없음](2026-12-28-const-optional.md) | `const LIMIT: i64? = none`이 `E4017` | 완료 |
| [상수의 순환 참조를 진단하지 않음](2026-12-28-const-cycle.md) | 쓰지 않는 순환 상수가 `check`를 통과한 뒤 빌드에서 실패. 12a와 함께 처리 | 완료 |
| [뒤에 선언한 상수를 참조하면 빌드가 실패함](2026-12-28-const-forward-reference.md) | 선언 순서에 따라 올바른 프로그램이 `E4017`이나 위치 없는 오류로 실패 | 완료 |
| [불변 리스트를 변경 메서드로 바꿀 수 있음](2026-12-28-immutable-list-mutation.md) | `let` 변수와 읽기 전용 매개변수의 `push`·`pop` 등이 호출자의 값을 바꾸고, 캡처한 리스트에서는 이중 해제 | 완료 |
| [`[T?]`와 `Pool<T?>`에 `T` 값을 넣을 수 없음](2026-12-28-optional-element-insertion.md) | `[i64?]`의 `push(3)`이 `E4017`. `push(Some(3))`은 통과 | 완료 |
| [`T?` 자리의 값에 기대 타입 `T`가 전달되지 않음](2026-12-28-optional-slot-expected-type.md) | `let n: u8? = 5`, `[i64]? = []` 등을 거부하거나 코드 생성에서 실패 | 완료 |
| [`Result<T?, E>`에 `Ok(value)`를 넣으면 접근 위반이 발생함](2026-12-28-result-optional-payload.md) | `check`를 통과한 `Result<T?, E>` 값을 읽으면 접근 위반 | 완료 |
| [`T?` 값을 `(T?)?` 자리에 넣으면 감싸지 않음](2026-12-28-nested-optional-wrapping.md) | `check`를 통과한 `(T?)?` 값을 읽으면 접근 위반. `none`은 다른 값이 됨 | 완료 |
| [`async` 블록의 `return`을 바깥 함수의 타입으로 검사함](2026-12-28-async-block-return-type.md) | 결과 타입이 바깥 함수와 다른 `async` 블록을 `E4001`로 거부 | 완료 |
| [문자열과 `Duration`에 `+=`를 쓸 수 없음](2026-12-28-string-compound-assignment.md) | `text += "b"`를 `E4001`로 거부 | 완료 |
| [`std.io.print`와 `std.io.println`이 없음](2026-12-28-std-io-print.md) | `std.io.println("x")`를 `E4002`로 거부 | 완료 |
| [값이 없는 variant에 타입 인자를 적을 수 없음](2026-12-28-unit-variant-type-argument.md) | `Slot.Empty<i64>`를 `E4001`로 거부 | 완료 |
| [타입 표기의 타입 인자 개수를 검사하지 않음](2026-12-28-type-argument-count.md) | `Holder<i64, str>`의 오류가 인자 개수 대신 네이티브 미지원으로 나옴 | 완료 |
| [서로 다른 `impl` 블록의 중복 메서드를 `E4017`로 보고함](2026-12-28-duplicate-impl-method.md) | 오류가 중복을 언급하지 않고 네이티브 미지원으로 나옴 | 완료 |
| [`main`의 매개변수와 반환 타입을 검사하지 않음](2026-12-28-main-signature.md) | `main() -> str`과 매개변수가 있는 `main`이 `check`를 통과 | 완료 |
| [`any`·`all`·`find`가 순회 중에 바뀐 원본을 읽음](2026-12-28-predicate-source-mutation.md) | 클로저가 원본을 바꾸면 틀린 답을 내거나 끝나지 않음 | 완료 |
| [트레이트 구현이 매개변수에 `mut`를 붙여도 통과하고 접근 위반이 발생함](2026-12-28-trait-impl-mut-mismatch.md) | `score(self)`를 `score(mut self)`로 구현해도 `check`를 통과하고, 제네릭 호출에서 접근 위반 | 완료 |
| [함수 타입 안의 `[TaskHandle<T>]`를 `E4017`로 보고함](2026-12-28-scope-handle-function-type.md) | `E2044` 대신 호출 규약 미지원으로 보고 | 완료 |
| [`ensures` 밖의 `old(...)`를 받아들여 잘못된 값을 냄](2026-12-28-old-outside-ensures.md) | 본문이나 `requires`의 `old(...)`가 `check`를 통과하고 틀린 값을 냄 | 완료 |
| [패턴의 정수 리터럴 범위를 검사하지 않음](2026-12-28-pattern-literal-range.md) | `u8`의 `match`에서 `300`이나 `-1`을 받아들임 | 완료 |
| [`println(duration)`을 거부함](2026-12-28-duration-direct-output.md) | `E4001`. 보간은 동작 | 완료 |
| [변환 함수에 `i64` 범위를 넘는 리터럴을 쓸 수 없음](2026-12-28-u64-literal-conversion.md) | 명세의 예 `f64(18446744073709551615)`를 `E4001`로 거부 | 완료 |
| [비트 연산식의 리터럴이 기대 타입을 받지 못함](2026-12-28-bitwise-literal-expected-type.md) | `let mask: u8 = 1 << 3`을 `E4001`로 거부 | 완료 |
| [`-> ()` 함수에서 `return ()`을 거부함](2026-12-28-unit-return-value.md) | `E4001` | 완료 |
| [중첩 튜플의 원소를 `t.0.1`로 읽을 수 없음](2026-12-28-nested-tuple-index.md) | `t.0.1`을 `E1021`로 거부 | 완료 |
| [식 안의 타입 인자에 함수 타입을 쓸 수 없음](2026-12-28-function-type-argument.md) | `Pool.new<fn(i64) -> i64>()`를 `E1023`으로 거부 | 완료 |
| [타입 자리의 `T??`를 해석하지 못함](2026-12-28-double-optional-type.md) | `i64??`를 `E1020`으로 거부 | 완료 |
| [맵 리터럴의 첫 키가 식이면 블록으로 읽음](2026-12-28-map-literal-first-key.md) | `{-1: "below"}`를 `E1023`으로 거부 | 완료 |
| [조건식 안의 호출 인자에 구조체 리터럴을 쓸 수 없음](2026-12-28-struct-literal-in-condition-call.md) | `if fits(Size { w: 1 })`를 `E1025`로 거부 | 완료 |
| [비교식 두 개를 제네릭 호출로 읽음](2026-12-28-comparison-parsed-as-generic-call.md) | `both(a < b, c > (d))`를 거부 | 완료 |
| [계약식의 리스트 인덱스가 빌드에서 실패함](2026-12-28-contract-list-index.md) | 11e에서 해결됨 | 완료 |
| [계약식의 비트 연산과 시프트가 빌드에서 실패함](2026-12-28-contract-bitwise.md) | 11e에서 해결됨 | 완료 |
| [계약식의 `??`와 값 생성식이 빌드에서 실패함](2026-12-28-contract-coalesce.md) | 값을 담는 enum 생성을 `E4030`으로 잘못 거부. 나머지는 11e에서 해결됨 | 완료 |
| [긴 클로저 사슬을 해제할 때 스택이 넘침](2026-12-27-closure-chain-release-recursion.md) | 네이티브 런타임의 클로저 해제가 재귀해 올바른 프로그램이 비정상 종료 | 완료 |
| [시프트가 덧셈보다 늦게 묶임](2026-12-28-shift-precedence.md) | `1 + 2 << 3`은 24로 결정. 압축 명세와 EBNF를 RFC-0022에 맞춤 | 완료 |
| [계약식의 함수·메서드 호출이 빌드에서 실패함](2026-12-26-contract-clause-calls.md) | `check`를 통과한 `requires`·`ensures`의 빌드 실패 | 완료 |
| [강제 종료 뒤 남은 저널 준비 폴더가 `pkg add`를 계속 막음](2026-12-28-leftover-journal-staging.md) | 저널 준비 중 중단되면 이후의 `pkg add`·`remove`가 `os error 183`으로 실패 | 완료 |
| [`use c`가 헤더의 조건부 컴파일을 무시함](2026-12-28-c-header-conditionals.md) | 다른 플랫폼의 구조체 배치로 잘못된 주소를 읽고, `dlpack.h` 뒤의 함수를 찾지 못함. 0.1.9-w1에 배정 | 완료 |
| [`assert`가 조건으로 읽는 값을 먼저 해제함](2026-12-28-assert-operand-early-drop.md) | `assert v[0].g`가 마지막 사용이면 해제된 메모리를 읽음. 네이티브는 `E3023`으로 실패. 모든 백엔드의 공통 MIR | 완료 |
| [WASM `build`의 하강 오류에 소스 위치가 없음](2026-12-27-wasm-build-diagnostic-locations.md) | 지원하지 않는 본문에서 `check`와 `build`의 진단·종료 코드가 다름 | 완료 |
| [LLVM Release가 자신을 담는 enum을 거부함](2026-12-28-llvm-recursive-enum.md) | 직접 또는 구조체를 거쳐 재귀하는 enum의 생성. Debug는 정상. 0.1.9-w4에 배정 | 완료 |
| [LLVM Release가 C 구조체 포인터의 필드 읽기를 거부함](2026-12-28-llvm-c-struct-field-read.md) | `ffi.read_field`의 LLVM 하강 누락. Debug는 정상. 0.1.9-w4에 배정 | 완료 |
| [`std.par` 커널의 함수 호출과 부동소수점 `min`·`max`가 빌드에서 실패함](2026-12-28-par-kernel-calls.md) | `check`를 통과한 커널의 Debug·Release 빌드 실패. 0.1.9-w5에 배정 | 완료 |
| [Windows에서 복구 저널 활성화가 간헐적으로 실패함](2026-12-28-windows-journal-rename.md) | 다른 프로세스가 저널 파일을 잠깐 열면 `pkg add`·`remove`가 `os error 5`로 실패. 제한된 재시도로 해결 | 완료 |
| [서로를 가져오는 파일을 검사하면 MCP 서버가 종료됨](2026-12-27-mcp-cyclic-import-panic.md) | 순환 가져오기에서 MCP는 패닉, LSP는 다른 진단. CLI는 `E4002`로 거부 | 완료 |
| [오프라인 해석이 Git 의존성의 잠금 체크섬을 지움](2026-12-27-offline-git-lock-checksum.md) | `--frozen`이 유효한 lockfile을 거부하고 `--offline`이 체크섬을 빈 값으로 덮어씀. 0.1.8-w10에 배정 | 완료 |
| [C 호출의 읽기 인자가 `mut` 인자의 갱신을 봄](2026-12-28-ffi-list-argument-aliasing.md) | 같은 리스트를 입력과 출력으로 넘기면 C가 같은 주소를 두 번 받아 결과가 틀림. 0.1.9-w1에 배정 | 완료 |
| [계약식의 단축 평가와 부호 없는 비교 오류](2026-12-27-contract-condition-semantics.md) | LLVM Release와 WASM에서 위반을 놓치거나 올바른 계약에서 트랩 | 완료 |
| [LLVM Release가 고정된 리스트의 버퍼를 덮어씀](2026-12-27-llvm-pinned-list-writes.md) | `ffi.pin` 중에 원소를 바꾸면 C가 보관한 값이 바뀜 | 완료 |
| [로컬 Git 저장소를 복사하는 동안 파일이 바뀌면 의존성 해석이 실패함](2026-12-27-local-git-copy-race.md) | 커밋 직후 백그라운드 Git이 파일을 지우면 해석이 간헐적으로 실패. macOS CI에서 발생 | 완료 |
| [`avocet fmt`가 항목의 주석을 괄호 밖으로 옮김](2026-12-28-fmt-item-comments.md) | 필드, 인자, 매개변수, 계약 절의 주석이 설명하는 대상에서 떨어짐 | 완료 |
| [지원 범위가 넓어진 뒤 낡은 회귀 기대값](2026-12-27-outdated-regression-expectations.md) | 전체 회귀 실패 6건의 테스트 갱신 | 완료 |
| [테스트가 매니페스트 이름을 소문자로 써서 Linux에서 실패함](2026-12-27-test-manifest-name-case.md) | Linux CI에서 항상 실패하는 테스트 2건의 파일 이름 | 완료 |
| [LLVM의 동명 impl 메서드](2026-12-26-llvm-impl-method-names.md) | 동명 메서드 호출의 수신 타입별 소유권과 백엔드 일치 | 완료 |
| [LLVM의 계약 old 하강](2026-12-26-llvm-old-contracts.md) | 진입 스냅샷, 힙 값 소유권과 네이티브 트랩 일치 | 완료 |
| [LLVM의 std.par 하강](2026-12-26-llvm-std-par.md) | 인라인 CPU 커널, 융합, 트랩과 소유권 일치 | 완료 |
| [LLVM의 Python FFI 동적 브리지](2026-12-26-llvm-python-ffi-bridge.md) | `use py`·`py.*`·`py.Object`·`PyError` 하강과 소유권·예외·핀 일치 | 완료 |
| [WASM 공개 함수가 다른 모듈의 타입을 쓰지 못함](2026-12-26-wit-foreign-types.md) | 진입 모듈 공개 시그니처의 다른 모듈 레코드·enum WIT 방출, 충돌·미지원 진단 일치 | 완료 |
| [WASM 함수 값](2026-12-26-wasm-function-values.md) | 게스트 함수 값·클로저 호출, 소유권, 공개 WIT 진단 | 완료 |
| [네이티브 맵의 미지원 값](2026-12-26-native-map-unsupported-values.md) | 함수 값의 구체 시그니처 및 WASM 저장 진단 | 완료 |
| [읽기 전용 인라인 호출의 참조 계수](2026-12-26-inline-borrowed-rc.md) | 컴파일러와 백엔드 | 완료 |
| [Map COW trivial 값 복제](2026-12-26-map-cow-trivial-clone.md) | 성능 최적화 | 완료 |
| [LLVM Map 빌린 순회](2026-12-26-llvm-map-borrowed-iteration.md) | 성능 최적화 | 완료 |
| [편집 뒤 LSP hover가 다섯 배 느려짐](2026-12-27-lsp-hover-latency.md) | LSP의 의존성 입력을 반복해서 무효화함 | 완료 |
| [변수를 자기 자신에 대입하면 값이 누수됨](2026-12-27-self-assignment-leak.md) | `s = s`와 `xs = xs[0].children`에서 덮어쓴 참조를 모든 백엔드에서 한 번 해제 | 완료 |
| [오프라인 빌드가 소스를 고친 뒤에도 이전 바이너리를 재사용함](2026-12-27-offline-build-cache-stale-source.md) | `--offline`·`--frozen`의 작업 공간 빌드 캐시 지문에 패키지 소스 내용을 반영 | 완료 |
| [문자열 키 Map의 삽입이 느려짐](2026-12-27-map-string-key-insert.md) | `v0.1.6` 대비 8~9% 저하를 키 복사 제거, 해시 한 번, 묶음 해제로 해소 | 완료 |
| [LLVM의 i32 직접 보간](2026-12-26-llvm-i32-interpolation.md) | `place_avo_ty`의 `std.arena.Id.{index,generation}`·`Pool.len` 보완으로 좁은 정수·`Id` 직접 보간의 엄격 LLVM Release 100% 하강 및 WASM 부호 없는 확장 일치, 혼합 테스트 `AVOCET_TEST_CRANELIFT_FNS` 분리 | 완료 |
| [같은 이름의 제네릭 메서드가 충돌함](2026-12-26-generic-method-symbols.md) | 구체 수신 타입으로 본문 심볼을 한정해 LLVM Release와 WASM의 중복 심볼 해결 | 완료 |
| [직접 import하지 않은 모듈의 레코드 invariant 검사 누락](2026-12-26-transitive-record-invariant.md) | 전이 모듈 타입·메서드·트레이트 구현 전달로 2단계 이상 떨어진 레코드의 `invariant`(E3014)·필드/RC/COW/동등비교/JSON 하강과 MCP·LSP 증분 경로 수정 | 완료 |
| [u64 함수 값](2026-12-26-u64-function-values.md) | `native_callable_value`·`fn_value_words`의 잔여 `u64` 차단 가드 제거 및 단일화, 경계값·트랩·양방향 Cranelift↔LLVM 호출 검증 | 완료 |
| [WASM 구조체 invariant 검사](2026-12-26-wasm-invariant-unchecked.md) | 레코드 불변식 E3014 검사와 미지원 조건의 E4017 진단 | 완료 |
| [WASM 다른 모듈 함수 호출](2026-12-26-wasm-cross-module-calls.md) | 도달하는 다른 모듈의 함수·메서드·제네릭 인스턴스를 진입 모듈에 링크, 원래 소스 위치의 `E4017` | 완료 |
| [네이티브의 상수 리스트 인덱스](2026-12-26-const-list-index.md) | `xs[IDX]`의 읽기·쓰기·복합 대입을 네 백엔드에서 지원 | 완료 |
| [WASM 다른 모듈 const](2026-12-26-wasm-imported-const.md) | 다른 모듈의 상수 값을 모든 백엔드에 전달, 파생 상수·계약식·`invariant`의 상수, WASM의 `u64` 상수 비교 | 완료 |
| [WASM 리스트 변경 메서드](2026-12-26-wasm-list-mutations.md) | 리스트 변경의 COW·원소 소유권과 WASM 및 네이티브 좁은 부호 값 일치 | 완료 |
| [취소된 태스크가 await 없이 호출한 비동기 함수의 빈 결과](2026-12-26-cancelled-task-async-call.md) | 비동기 호출의 `await` 의무화(`E4029`), `\|\| f(x)` 태스크 본문의 접근 위반, `test` 블록과 WASM의 `await` | 완료 |
| [Duration.div가 변수로 나누는 호출을 거부함](2026-12-26-duration-div-variable.md) | 임의의 `i64` 식으로 나누기, 네 백엔드의 `E3020`·`E3021` 일치와 명세 보충 | 완료 |
| [표준 라이브러리 API 계약 검증 범위](2026-12-26-stdlib-api-coverage.md) | 공개 API 227개의 정상 결과·`Err`·`none`·트랩 테스트 유무 집계, 증거 목록과 보고서의 자동 검사 | 완료 |
| [std.par.zip_map의 길이 계약을 검사하지 않음](2026-12-26-par-zip-map-length-contract.md) | 길이가 다른 입력을 잘라 계산하던 결함. 공통 MIR의 `E3012` 검사, 길이를 증명한 호출의 생략, 네이티브 `requires` 트랩의 오류 코드 | 완료 |
| [합쳐진 내적이 해제된 리스트를 읽음](2026-12-26-fused-dot-freed-lists.md) | `[f64]` 내적이 0을 반환하던 해제 후 읽기. 입력의 해제를 `reduce` 뒤로 미루고, 사이에 호출이나 쓰기가 있으면 합치지 않음 | 완료 |
| [명세 코드 블록 컴파일 검사](2026-12-26-spec-code-block-check.md) | 두 압축 명세와 문법 문서의 모든 `avocet` 블록 검사, 컴파일러와 어긋난 예제 수정, 영문·한국어 블록 일치 | 완료 |
| [Map 저장소 테스트의 병렬 간섭](2026-12-26-map-storage-test-interference.md) | 할당 집계와 콜백 상태를 스레드별로 바꿔 다른 스레드의 할당과 `PoisonError` 전파 제거 | 완료 |
| [복원 테스트 임시 폴더 격리](2026-12-26-restore-test-temp-isolation.md) | 같은 프로세스의 두 테스트가 서로의 임시 폴더를 지우던 간섭 제거, 다른 테스트의 같은 패턴 조사 | 완료 |
| [맵 원소의 부분 대입이 우변의 변경을 덮어씀](2026-12-26-map-entry-writeback.md) | 맵 항목의 부분 대입·복합 대입과 변경 메서드가 우변·인자의 변경을 유지, 키 검사 시점과 네 백엔드 일치 | 완료 |
| [공개 함수 시그니처의 비공개 타입](2026-12-26-public-function-private-types.md) | 공통 프런트엔드의 `E4028`과 두 가지 공개 범위 수정 안내, 모든 명령·타깃·LSP·MCP의 일치 | 완료 |
| [네이티브 비동기 프레임의 가변 매개변수와 값 지원](2026-12-26-native-async-frame-support.md) | 비동기 함수의 `mut` 매개변수, 모든 네이티브 값 타입의 프레임, 부동소수점 태스크 결과·캡처와 취소 정리 | 완료 |
| [비동기 함수의 스택 값을 중단 뒤에 읽음](2026-12-26-async-stack-values.md) | 중단을 넘는 레코드·리스트를 공통 탈출 분석에서 힙에 유지 | 완료 |
| [필드와 원소를 가변 인자로 전달](2026-12-26-mutable-place-arguments.md) | 필드·원소·맵 항목의 `mut` 인자, 값 인자 보존과 네 백엔드 일치 | 완료 |
| [복합 대입의 왼쪽 값 평가 시점](2026-12-26-compound-assignment-evaluation.md) | RFC-0022의 평가 순서를 두 명세와 공통 MIR에 반영 | 완료 |
| [반복문 레코드의 분기 읽기](2026-12-26-loop-record-branch-reads.md) | 반복문 안 스택 값의 분기 읽기 `E4017`과 슬롯 수명 판정 일원화 | 완료 |
| [LLVM의 ffi.addr_of 하강](2026-12-26-llvm-ffi-addr-of.md) | C 출력 매개변수와 문자열 리터럴의 LLVM Release 하강 | 완료 |
| [시프트 복합 대입의 횟수 타입 추론](2026-12-26-compound-shift-count-type.md) | 시프트 횟수 추론과 백엔드 진단 일치 | 완료 |
| [WIT 공개 이름 충돌](2026-12-26-wit-name-collisions.md) | WASM 공개 인터페이스의 이름 충돌 진단 | 완료 |
| [원소와 필드 복합 대입의 네이티브 지원 누락](2026-12-26-element-compound-assignment.md) | 좁은 원소·필드·중첩 복합 대입, COW 및 네 백엔드 일치 | 완료 |
| [MIR 숫자 변환의 명시적 타입 표현](2026-12-26-typed-numeric-conversion.md) | 목적 타입을 가진 MIR 변환과 Cranelift·LLVM·WASM 범위 검사 | 완료 |
| [깊이가 다른 옵션 비교](2026-12-26-optional-depth-equality.md) | 옵션 깊이가 다른 동등 비교의 공통 타입 진단 | 완료 |
| [탈출 분석이 호출의 `Borrowed` 인자를 비탈출로 오판해 스택 승격하는 결함](2026-12-26-escape-analysis-borrowed-call-args.md) | `mut` 매개변수·외부 호출 등으로 보관되는 `Borrowed` 인자를 `escape.rs`가 `StackStructInit`/`StackListInit`으로 승격해 Use-After-Return(`0xC0000005`/`0xC0000374`)을 일으키는 결함 (`gui` `examples/m7` `VirtualTable` 포함, 전체 백엔드 공통) | 완료 |
| [교차 모듈 제네릭 특수화에서 자기 모듈 정규화 타입 누락(`E4017`)](2026-12-26-cross-module-self-qualified-types.md) | 외래 타입 필드가 제네릭 정의 모듈의 타입(`gui.event.Key`)을 정규화 이름으로 참조할 때 `ReleasePlanner` 조회 실패로 발생하는 `E4017` 및 트레이트 구현 메서드 `Owned` 승격 연쇄 `E4017` (`m4`·`m6`) | 완료 |
| [라이브러리 패키지 빌드 정식 지원 (`avocet build` / `--release`)](2026-12-26-library-package-build.md) | `src/lib.avo` 라이브러리 패키지의 Debug(Cranelift)·Release(LLVM) 전체 모듈 컴파일, 객체 캐시 갱신 및 정적 라이브러리 산출물 생성 지원 | 완료 |
| [구조체 필드를 인덱스로 쓰는 리스트 원소 대입](2026-12-25-field-index-list-write.md) | 리스트·맵 인덱스 정규화, 중첩 변경 대상 일반화 및 네이티브 코드 생성·소유권 검증 | 완료 |
| [네이티브 구조체 필드 갱신과 리스트 인덱싱 지원](2026-12-22-restore-revision-native-codegen.md) | restore_revision 예제의 E4017 원인 조사와 네이티브 코드 생성 수정 | 완료 |
| [네이티브 내장 타입의 Optional 지원 및 소유권 처리 결함 수정](2026-12-22-native-builtin-optional-support.md) | `Duration?`·`Instant?`의 E4017과 옵션·`Result` 상자의 누수 수정, 내장 타입 지원 조사 | 완료 |
| [제네릭 본문의 동등 비교](2026-12-23-generic-equality-instantiation.md) | 제네릭 `impl` 메서드의 `==`와 제네릭 함수의 `T? == none`이 E4001로 거부되는 회귀. `arena.avo` 검사 실패 포함 | 완료 |
| [중첩 제네릭 타입의 `>>`](2026-12-23-nested-generic-closing.md) | `Gen<Gen<i64>>`의 닫는 괄호를 시프트로 읽는 E1025 | 완료 |
| [왼쪽 `none`과 `Result` 비교](2026-12-23-equality-operand-typing.md) | `none == x`의 E4017, `Ok(1) == Err("e")`의 `<error>` 진단 | 완료 |
| [`Pool<Id<T>>` 코드 생성](2026-12-23-pool-of-id-native-codegen.md) | `check` 통과 뒤의 Cranelift 검증 오류를 E4017로 진단 | 완료 |
| [0.1.6 풀·`[str]` 실행 속도 회귀](2026-12-25-value-storage-performance-regressions.md) | `0.1.5` 대비 LLVM 11~33%, Cranelift 6~56% 회귀의 커밋별 원인(런타임 감사 분기, `RFC-0023` 중복 분기, Cranelift descriptor 호출 지점, 지연 해제 경유)과 수정. LLVM은 모두 `+3%` 안, Cranelift 2건 잔여 | 완료 |
| [고정 객체 해제](2026-12-25-pinned-object-release.md) | `ffi.pin`한 레코드·튜플·enum·옵션 상자를 지연 해제 경로가 고정 중에 해제(heap-use-after-free, `0.1.5`부터)하고, FBIP 재사용 경로와 상자 원소 리스트가 보류하지 않아 누수되고, LLVM 쓰기 시 복사가 제자리에서 고치는 결함. 두 백엔드 공통 | 완료 |
| [동등 비교 테스트 기대값](2026-12-23-equality-test-expectations.md) | 구현과 어긋난 테스트 3개와 옵션 `==`의 LLVM 전환 | 완료 |
| [가져온 구조체의 `invariant` 검사 누락](2026-12-25-imported-struct-invariant.md) | 다른 모듈의 구조체를 리터럴로 만들 때 `E3014`가 발생하지 않고 잘못된 값으로 계속 실행되는 결함. JIT·Debug·LLVM Release 공통 | 완료 |

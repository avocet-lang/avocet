# 진단 코드

코드의 원본은 [`code.rs`](../../crates/avocet-diag/src/code.rs)다. 각 진단의 JSON 구조는 [AI-JSON 스키마](../spec/ai-json-v1.0.schema.json)에 있다. `E`는 오류, `W`는 경고다.

## E10xx 어휘와 문법

| 코드 | 원인 |
| --- | --- |
| `E1001` | 알 수 없는 문자 |
| `E1002` | 닫히지 않은 문자열 |
| `E1003` | 닫히지 않은 블록 주석 |
| `E1004` | 잘못된 숫자 리터럴 |
| `E1005` | 잘못된 이스케이프 |
| `E1010` | 세미콜론 사용 |
| `E1011` | `::` 사용. `.`을 쓴다. |
| `E1012` | `&&`, `\|\|`, `!` 사용. `and`, `or`, `not`을 쓴다. |
| `E1013` | `null`, `None`, `nil` 사용. `none`을 쓴다. |
| `E1014` | `try`, `catch`, `throw` 사용. `Result`와 `?`를 쓴다. |
| `E1015` | `class` 사용. `struct`를 쓴다. |
| `E1016` | 참조 기호 `&`나 라이프타임 사용 |
| `E1020` | 최상위나 `pub` 뒤에 올 수 없는 항목. enum variant 필드의 `pub` |
| `E1021` | 필요한 토큰이 없음 |
| `E1022` | 선언의 타입이나 이름이 없음 |
| `E1023` | 식이나 패턴이 없음 |
| `E1024` | 블록이 없음 |
| `E1025` | 닫히지 않은 괄호 |
| `E1026` | 계약 조건이 없음 |
| `E1027` | 잘못된 `old(...)` |
| `E1028` | 테스트 이름이 문자열이 아님 |
| `E1029` | 대입할 수 없는 대상 |
| `E1030` | 잘못된 문자열 보간 |
| `E1031` | 8,192단계보다 깊은 중첩. 안쪽 코드를 함수로 옮기거나 긴 사슬을 `let`으로 나눈다. |

## E20xx 값 의미론

| 코드 | 원인 |
| --- | --- |
| `E2041` | 같은 값에 대한 겹치는 접근 중 하나가 변경임 |
| `E2042` | `let`이나 읽기 전용 값을 변경 |
| `E2043` | 빌린 참조가 호출 밖으로 나감 |
| `E2044` | 태스크가 `task.scope` 밖으로 나가거나, `TaskHandle<T>`·`TaskScope`를 옵션·`Result`·튜플·레코드·enum·컬렉션 안에 저장 |

## E30xx 실행 중 트랩과 계약

| 코드 | 원인 |
| --- | --- |
| `E3012` | `requires` 위반, 경계 초과 |
| `E3013` | `ensures` 위반 |
| `E3014` | `invariant` 위반 |
| `E3020` | 실행 또는 `const` 평가 중 정수를 0으로 나누거나 나머지를 구함 |
| `E3021` | 실행 또는 `const` 평가 중 정수 산술·변환의 범위 초과 ([산술 규칙](../adr/0007-checked-integer-arithmetic.md), [COR-6 검증 현황](../reports/release-validation/0.1.2-w4-checked-integer-arithmetic.md)) |
| `E3023` | [리스트 읽기 범위 위반](../adr/0009-list-index-out-of-bounds.md) (`index_out_of_bounds`, 정적 오류 또는 동적 트랩) |
| `E3024` | 잘못된 정수 시프트 횟수 (`invalid_shift_count`; 왼쪽 타입·폭, 횟수 타입·값 포함, 시프트 연산자 위치) |
| `E3025` | 유효하지 않은 `clamp` 경계 (`invalid_clamp_bounds`; NaN 또는 `lo > hi`) |
| `E3026` | Pool identity 고갈 (`pool_identity_exhausted`) 또는 재사용 가능한 slot·새 slot index 고갈 (`pool_slot_identity_exhausted`). 메모리 부족·target 주소 공간 고갈과는 다른 원인이다. `kind`, `operation` field를 포함하고 실패한 `Pool.new`, `Pool.with_capacity`, `Pool.insert` call expression을 가리킨다. |
| `E3022` | 해제된 콜백 호출 |
| `E3099` | `assert` 실패 또는 네이티브 맵에서 없는 키 읽기(`map key not found`) |

## E40xx 이름과 타입

| 코드 | 원인 |
| --- | --- |
| `E4001` | 타입 불일치 |
| `E4002` | 정의되지 않은 이름 |
| `E4003` | 인자 수 불일치 |
| `E4004` | 중복 정의 |
| `E4005` | 호출할 수 없는 값 |
| `E4006` | 반환이 없는 경로 |
| `E4007` | 상수가 아닌 식 |
| `E4008` | 없는 필드나 메서드 |
| `E4009` | 초기화하지 않은 필드 |
| `E4010` | 구현하지 않은 트레이트 메서드 |
| `E4011` | 다른 모듈의 비공개 심볼이나 구조체 필드 접근. 비공개 필드가 있는 구조체의 리터럴과 JSON 변환을 포함한다. [규칙](../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위) |
| `E4012` | 모든 경우를 다루지 않는 `match`나 `let` 패턴 |
| `W4013` | 도달할 수 없는 `match` 갈래 |
| `E4014` | 만족하지 않는 트레이트 제한 |
| `E4015` | 내장 메서드 호출에 직접 쓴 클로저 안의 `?`. `return`은 쓸 수 있으며 그 클로저의 현재 호출만 끝낸다 |
| `E4016` | 잘못된 형식 지정자 |
| `E4017` | 대상 백엔드가 값이나 연산을 컴파일할 수 없음. WASM 컴포넌트가 내보내는 구조체의 비공개 필드 |
| `E4018` | `async fn`, `async { }` 블록, `test` 블록 밖의 `await` |
| `W4019` | 사용하지 않음. 네이티브 본문 거부는 [ADR-0008](../adr/0008-native-check-rejected-bodies.md)에 따라 `E4017`로 보고 |
| `E4020` | 알 수 없는 [선언 Attribute](../spec/avocet-spec.ko.md#선언-attribute) |
| `E4021` | 잘못된 Attribute 인자: 알 수 없는 키, 문자열이 아니거나 보간된 값, 빈 `replacement`, 잘못된 `since` 버전, 인자 없는 Attribute의 `()` |
| `E4022` | Attribute를 붙일 수 없는 대상 |
| `E4023` | 한 선언에 같은 Attribute를 반복 |
| `E4024` | 한 Attribute에 같은 인자를 반복 |
| `W4025` | `@deprecated` 선언 사용 |
| `W4026` | `@experimental` 선언 사용 |
| `E4027` | WASM 컴포넌트에서 변환된 WIT 이름 충돌. 두 선언 중 하나의 이름을 바꾼다. [검사 범위](../design/codegen/wasm.md#interfaces-and-contracts) |
| `E4028` | 공개 함수나 메서드의 시그니처에 쓴 비공개 타입. 타입을 `pub`으로 공개하거나 함수에서 `pub`을 뺀다. [규칙](../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위) |
| `E4029` | `await` 없이 호출했거나 값으로 쓴 비동기 함수. `await`를 붙이고, 호출하는 함수가 동기이면 `async`로 바꾼다. [규칙](../spec/avocet-spec.ko.md#61-구조적-동시성--defer) |
| `E4030` | 계약식에서 허용하지 않는 호출, `await` 또는 변경. 호출이나 `await` 위치를 가리키며 원인 위치를 알면 함께 표시한다. [규칙](../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트) |
| `E4031` | 점점 커지는 타입으로 자신을 다시 부르는 제네릭 함수. 재귀 호출에 같은 타입을 넘기거나 값을 재귀 `enum`에 담는다. [규칙](../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위) |
| `E4032` | 트레이트 구현의 메서드에 쓴 `requires`. 조건을 트레이트 메서드로 옮기거나 본문에서 처리한다. 트레이트의 선언을 함께 가리킨다. [규칙](../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트) |
| `E4033` | 편집기에서 Git 의존성의 잠금 파일을 찾지 못했다. [복구 방법](../guides/avocet-pkg.md#잠금-파일이-바뀌는-시점) |
| `E4034` | 편집기에서 Git 의존성의 잠금 항목이 선언과 맞지 않는다. [복구 방법](../guides/avocet-pkg.md#잠금-파일이-바뀌는-시점) |
| `E4035` | 편집기에서 잠긴 Git 의존성의 스냅샷을 찾지 못했다. [복구 방법](../guides/avocet-pkg.md#잠금-파일이-바뀌는-시점) |
| `E4036` | 표준 라이브러리 밖에 쓴 `extern struct`. 값을 저장하는 타입은 `struct`로 선언한다. [규칙](../spec/avocet-spec.ko.md#외부-함수-선언) |
| `E4037` | `Pool`, `Id`, `Duration`, `net.Stream` 같은 내장 타입을 리터럴로 만들거나, 필드에 대입하거나, 구조체 패턴으로 분해했다. 그 타입의 함수와 메서드를 쓴다. [규칙](../spec/avocet-spec.ko.md#외부-함수-선언) |

## E50xx 이후

| 코드 | 원인 |
| --- | --- |
| `E5010` | GPU 커널 안의 힙 할당이나 참조 카운팅 |
| `W5011` | CPU와 GPU 사이의 반복 전송 |
| `E6010` | FFI 뷰가 원본보다 오래 남거나, `ffi.View<T>`·`ffi.PinGuard<T>`를 옵션·`Result`·튜플·레코드·enum·컬렉션 안에 저장 |
| `E6022` | C 포인터의 `none` 검사 누락 |
| `W6030` | C 자원의 `defer` 해제 누락 |
| `W7001` | MIR 명령이 10,000개를 넘는 함수. 동작은 같지만 `--release` 컴파일이 오래 걸리므로 함수를 나눈다. [정책](../design/codegen/llvm.md#매우-큰-함수) |
| `W9001` | 수정하면서 계약이나 테스트를 약화 |

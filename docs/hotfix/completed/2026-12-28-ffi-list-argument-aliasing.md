# Hotfix: C 호출의 읽기 인자가 `mut` 인자의 갱신을 봄

상태: `completed` | 담당: `미정` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

## 문제

### 현재 동작

같은 리스트 변수를 C 함수의 읽기 인자와 `mut` 인자에 함께 넘기면, C는 같은 버퍼의 주소를 두 번 받는다. C가 `mut` 인자에 쓴 값이 읽기 인자에도 보인다. 진단이나 트랩은 없다.

### 기대 동작

[명세 3장](../../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)의 규칙 3대로, 일반 인자는 평가한 시점의 값을 유지하고 호출 중의 갱신을 보지 않는다. [명세 7.1절](../../spec/avocet-spec.ko.md#71-c-ffi-use-c)은 C 함수의 `mut [T]` 인자가 `mut` 매개변수 규칙을 따른다고 정한다.

### 재현

```c
int32_t read_after_write(const int32_t *in, int32_t *out, int64_t n) {
    out[0] = 100;
    return in[0];
}
```

```avocet
let mut b: [i32] = [1, 2]
println(ffi { k.read_after_write(b, b, 2) })
```

기대값은 `1`이고 `100`이 출력된다. 2026-12-28에 Windows x86-64에서 GCC로 만든 DLL로 확인했다. JIT(`test`), `run`, `run --release`의 결과가 모두 같았다.

| 호출 | 읽기 인자의 첫 값(원래 1) |
| --- | ---: |
| 같은 본문의 Avocet 함수 `f(a, a)` | 1 |
| C 함수, 읽기 인자가 먼저 | 100 |
| C 함수, `mut` 인자가 먼저 | 100 |
| C 함수, `[i64]` | 100 |
| C 함수, `const void *` 읽기 인자 | 100 |
| C 함수, 다른 변수 `let g = f`를 읽기 인자로 전달 | 1 |
| C 함수, 같은 리스트를 담은 구조체 필드를 읽기 인자로 전달 | 1 |

## 영향과 원인

- 영향받는 사용자·기능·타깃: 네이티브 백엔드에서 같은 리스트를 입력과 출력으로 C에 넘기는 프로그램. 입력을 읽으면서 출력을 쓰는 커널은 잘못된 결과를 낸다. C 매개변수에 `restrict`가 있으면 C의 정의되지 않은 동작이 된다. WASM은 C FFI를 지원하지 않는다.
- 원인 판단: [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)의 호출 하강은 `f(xs, xs)`에서 읽기 인자를 임시 값에 담아 참조를 따로 확보한다. 이 분기에 `!foreign` 조건이 있어 C 호출은 제외된다. 읽기 인자의 참조가 없으므로 `mut` 인자가 단독 소유로 판정되어 복사하지 않는다.
- 근거: 위 재현, 소스. 다른 변수를 넘기면 참조가 둘이 되어 올바르게 복사되는 결과와도 맞는다.
- 명세상 제한인지 구현 결함인지: 구현 결함.

[기존 테스트](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs)의 `list_and_struct_arguments_are_diagnosed`는 이 호출이 `E2041`이 아니라는 것만 검사하고 값은 확인하지 않는다.

## 범위

### 포함

- `mut` 인자와 같은 변수를 읽기 인자로 넘기는 모든 C 호출. 읽기 인자가 여러 개인 경우를 포함한다.
- 모든 스칼라 원소 타입과 `const void *`.

### 제외

- 같은 변수를 두 `mut` 인자에 넘기는 호출. 지금처럼 `E2041`이다.
- `ffi.addr_of`로 얻은 주소와 C가 보관한 포인터.
- 텐서 인자. [RFC-0031](../../rfcs/0031-native-tensor-abi.md)이 같은 규칙으로 다룬다.

## 관련 계약과 설계

- 명세: [한국어](../../spec/avocet-spec.ko.md), [영문](../../spec/avocet-spec.md)의 3장 규칙 3과 7.1절. 의미는 바꾸지 않는다. 7.1절에 이 호출이 리스트를 복사한다는 설명을 추가한다.
- 설계: [FFI](../../design/runtime/ffi.md), [Copy-on-Write](../../design/memory/copy-on-write.md)
- 기존 회귀 테스트·사례: [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs), [`lists.avo`](../../../tests/ffi_data/lists.avo)

## 수정 계획

1. [x] `!foreign` 조건을 둔 이유를 변경 이력과 고정(pin) 처리에서 확인한다.
2. [x] `mut` 인자와 겹치는 읽기 인자는 C 호출에서도 참조를 확보하게 한다. 임시 값도 호출하는 동안 고정되고, 호출 뒤에 참조가 해제되는지 확인한다.
3. [x] 위 표의 모든 호출을 `tests/ffi_data`에 추가하고 JIT, Debug, Release에서 비교한다.
4. [x] `mut` 인자가 없거나 겹치지 않는 호출의 MIR과 복사 횟수가 바뀌지 않는지 확인한다.
5. [x] 영문·한국어 명세와 FFI 설계를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `cargo nextest run -p avocet-cli --test ffi_lists_and_structs_e2e` | 읽기 인자가 이전 값을 유지하고 `mut` 변수에는 C가 쓴 값이 남음 | 통과. Windows x86-64의 JIT, Debug, Release 출력이 같고 기대값과 일치. Linux는 미실행 |
| 소유권 | 엄격 할당 감사와 고정 관련 기존 테스트 | 누수, 이중 해제, 풀리지 않은 고정 0건 | 통과. `AVOCET_STRICT_ALLOC_AUDIT=1`로 실행한 FFI E2E와 MIR 고정·해제 테스트 |
| 복사 횟수 | 겹치지 않는 단독 소유 리스트의 버퍼 주소 비교 | 복사 없음 | 통과. 겹치지 않는 호출의 버퍼 주소가 그대로이고 MIR에 추가 임시 값 없음 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 문제 0건 |

## 위험과 복구

- 회귀 가능성이 있는 영역: C 호출 인자의 고정과 해제 순서, `as_c_str()` 인자의 소유권.
- 호환성: 같은 리스트를 넘겨 제자리 연산을 하던 C 코드는 리스트를 한 번 복사하게 된다. 결과를 `mut` 인자에 쓰면 값은 올바르지만, 두 주소가 같다고 가정한 코드는 `mut` 인자 하나만 받도록 바꿔야 한다. 변경 기록에 적는다.
- 실패 시 복구: 호출 하강의 조건을 되돌린다. 그동안 사용자는 `let input = xs`로 다른 변수를 만들어 넘기면 올바른 결과를 얻는다.

## 결과

[`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)의 호출 하강에서 `mut` 인자와 겹치는 읽기 인자를 임시 값에 담아 참조를 확보하는 분기의 `!foreign` 제외 조건을 제거했다.

- 고정·소유권 경로 확인: `foreign_call_pin_targets`는 `cstr_pin_sources`에 없는 RC 임시 값(`MirPlace::Temp`)도 `FfiPin`·`FfiUnpin` 대상에 포함한다. Perceus는 호출 앞에 `Dup`을, `FfiUnpin` 뒤에 단일 `Drop`을 삽입하며, FBIP RC 제거와 탈출 분석은 `FfiPin`이 붙은 대상을 보존한다. `uniqueness.rs`가 호출 앞에 넣는 `MakeUnique`는 공유된 `mut` 리스트를 한 번 복사해 새 버퍼를 만들고, Cranelift(`jit_ffi.rs`)와 LLVM(`llvm_lower.rs`)의 C 호출 하강은 읽기 임시 값과 `mut` 변수 모두를 `avocet_pin_enter`/`avocet_pin_exit`으로 감싼다. 직접 `s.as_c_str()` 인자는 앞선 분기에서 처리되므로 소유권이 바뀌지 않는다.
- 회귀 테스트 추가: [`ffi_data.h`](../../../tests/ffi_data/ffi_data.h), [`ffi_data.c`](../../../tests/ffi_data/ffi_data.c), [`aliased_lists.avo`](../../../tests/ffi_data/aliased_lists.avo), [`ffi_lists_and_structs_e2e.rs`](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs)에 11개 스칼라 원소 타입, 읽기/`mut` 인자 순서, 복수 읽기 인자, `const void *`/`void *`, `mut` 매개변수 경유, `ffi.pin` 병행, `as_c_str()` 병행, 호출 직후 dead 변수, 비겹침 호출 주소 비교를 추가했다. [`ffi_safety_tests.rs`](../../../crates/avocet-mir/tests/ffi_safety_tests.rs)에 MIR 스냅샷·고정·해제와 비겹침 무복사 검사를 추가했다.
- 문서 갱신: [FFI 설계](../../design/runtime/ffi.md), [한국어 명세](../../spec/avocet-spec.ko.md), [영문 명세](../../spec/avocet-spec.md), [`CHANGELOG.md`](../../../CHANGELOG.md)에 반영했다.
- 변경 이력: `!foreign`은 `e67eee6`에서 `mut` 인자 임시 값 처리와 함께 들어왔다. 커밋 메시지와 주석에 C 호출을 제외한 이유가 없고, 고정·소유권 경로에서도 제외해야 할 이유를 찾지 못했다.
- 검증(2026-12-28, Windows x86-64): avocet-mir, avocet-codegen-cranelift와 avocet-cli의 FFI·메모리·언어·Release FFI E2E 215건이 통과했고 2건은 건너뛰었다. clippy 경고와 `cargo fmt --check` 차이는 없다. 별도 재현 프로그램은 수정 전 Debug·Release에서 틀린 합계를, 수정 후 두 빌드에서 올바른 합계를 출력했다.
- 남은 항목: Linux·macOS 실행과 전체 작업 공간 테스트.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)

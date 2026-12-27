# Hotfix: 깊이가 다른 옵션 비교

상태: `complete` | 작성일: `2026-12-26`

## 현재 동작과 재현

수정 전 Windows x86_64에서 현재 소스를 `cargo build -p avocet-cli --bin avocet`으로 빌드하고 `let x: i64? = Some(1)` 뒤에 `println(x == 1)`을 넣었다. `avocet check`는 오류 0개로 통과했으나 `avocet run`은 `STATUS_ACCESS_VIOLATION (0xC0000005)`으로 종료했다. 수정 전 새 `optional_depth_equality_e2e` 테스트는 같은 `check` 성공 때문에 실패했다. 수정 후 테스트를 13개 오류 사례와 유효 비교로 확대했다. 확대된 개별 사례의 수정 전 결과는 별도로 실행하지 않았다.

## 계약과 원인

[영문 명세](../../spec/avocet-spec.md), [한국어 명세](../../spec/avocet-spec.ko.md), [RFC-0019](../../rfcs/0019-structural-value-comparison.md)는 `none` 존재 검사와 동일 구조의 값 비교를 정의하며 비교 피연산자의 자동 감싸기를 정의하지 않는다. 자동 감싸기는 바인딩, 인자, 필드, 반환과 분기 등 기대 타입이 있는 자리에 정의되어 있다. [ValueEqPlan](../../design/mir/value-equality-plan.md), [구조적 비교 lowering](../../design/frontend/structural-equality-lowering.md), [제네릭 추론](../../design/frontend/generics-and-type-inference.md), [백엔드 일치 기준](../../quality/backend-parity.md), [테스트 전략](../../quality/testing-strategy.md)을 검토했다.

HIR의 동등 비교가 옵션 자동 감싸기를 허용하는 단방향 대입 호환성을 비교 가능성으로 사용했다. 값의 표현은 감싸지 않은 채 옵션의 비교 계획을 사용할 수 있었다. 비교에서는 양방향 호환성을 요구해 깊이 차이를 `E4001`로 거부하고, 미확정 `none` 및 생성자 타입과 기존의 구체화는 유지한다. 비교에 새 자동 감싸기를 추가하지 않는다.

## 수행 단계

1. [x] 현재 소스로 원본 사례 재현 및 원인 확인.
2. [x] 명세·RFC·설계를 확인하고 비교의 암시적 감싸기 없이 진단하도록 결정.
3. [x] HIR 검사와 회귀 테스트를 변경하고 이에 의존한 예제의 `Some`을 명시.
4. [x] 명령·타깃별 진단, 기존 구조적 비교, 예제 및 문서를 검사.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 결과 |
| --- | --- | --- |
| 수정 전 회귀 | `cargo nextest run -p avocet-cli --test optional_depth_equality_e2e` | 최초 테스트 실패: `check`가 오류 대신 성공 보고 |
| 수정 후 진단 | 같은 nextest 명령 | 통과. 13건의 양쪽 순서, `T??`/`T?`, `remove`, 제네릭 특수화, 튜플·리스트·레코드 관련 오류가 `check`, `run`, `build`, `build --release`, WASM 빌드에서 동일 AI-JSON `E4001`; `none` 및 유효 비교 실행 통과 |
| 기존 비교 | `cargo nextest run -p avocet-cli --test optional_depth_equality_e2e -p avocet-hir --test value_eq_plan_tests` | 8개 통과 |
| 기존 구조적 비교와 공개 예제 | `cargo nextest run -p avocet-cli --test lang6_scalar_variant_eq_e2e --test lang6_value_eq_functions_e2e --test beta3_release_qa_e2e -E 'binary(lang6_scalar_variant_eq_e2e) | binary(lang6_value_eq_functions_e2e) | test(shipped_examples_report_native_and_wasm_support)'` | 선택된 33개 통과, 9개는 필터로 선택하지 않음. LLVM 강제 환경 변수는 설정하지 않음 |
| 기존 예제·stdlib | `examples`, `stdlib`의 `.avo` 80개를 개별 `avocet check` 및 9개 예제 매니페스트 검사 | 수정 전 `examples/others/struct-compare.avo`가 `none !=` 비옵션 레코드에 의존. 명시적 `Some`으로 고친 후 비교 타입 불일치 진단 0개, 예제 `avocet test` 2개 통과. 개별 검사 중 11개는 의도된 진단, 독립 모듈의 해석 실패 또는 대상 지원 제한으로 실패했고, 9개 매니페스트 검사는 모두 성공 |
| 형식 | `cargo fmt --check` | 통과 |
| 문서 | `.venv\Scripts\python.exe tools/check-docs.py` | Markdown 367개 검사, 문제 0건 |

## 결과와 제한

공통 프런트엔드에서 깊이가 다른 비교를 거부하므로 잘못된 표현이 비교 코드 생성으로 전달되지 않는다. 수정 전 회귀는 원본 한 사례만 실행했고 나머지 사례는 수정 후에 확대했다. 독립 파일 검사가 실패한 11개는 모두 정상 실행한 것으로 간주하지 않는다. 실제 LLVM 사용을 강제한 별도 검증은 하지 않았으며, 이 수정의 오류 진단은 코드 생성 전에 확인했다. 다른 플랫폼에서 재현하지 않았다.

# Hotfix: `main`의 매개변수와 반환 타입을 검사하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S3` | 진단 항목: `IMP-11` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`pub fn main() -> str`이 `check`와 빌드를 통과하고 종료 코드 0으로 끝난다. `-> i64`도 통과한다. 매개변수가 있는 `main`은 `check`를 통과한 뒤 실행 파일을 만들 때 위치와 코드 없는 오류로 끝난다.

### 기대 동작

`check`가 선언을 가리키는 `E4001`로 거부한다.

### 재현

케이스: [`testset/defects/main_signature.avo`](../../../testset/defects/main_signature.avo)

```avocet
pub fn main() -> str {
    return "done"
}
```

```text
avocet check --offline testset/defects/main_signature.avo
```

```text
(오류 없이 끝남)
```

거부해야 할 프로그램이 통과한다.

`run`은 파일을 그대로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet test` (JIT) | 통과 |
| `avocet run` (Debug) | 통과 |
| `avocet run --release` | 통과 |
| `avocet test`, 소스 `569390a` 빌드 | 통과 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
pub fn main() -> i32 {
    return 0
}

test "workaround" {
    assert main() == 0
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-cli/src/main.rs`는 이름이 `main`인 함수가 있는지만 확인한다. 매개변수는 실행 파일을 만드는 `crates/avocet-codegen-cranelift/src/aot.rs`에서만 검사하고, 반환 타입은 어디에서도 확인하지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Entry Point: “`pub fn main()` / `pub fn main() -> i32`”, “No parameters”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/main_signature.avo`](../../../testset/defects/main_signature.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 진입 모듈의 `main`을 타입 검사 단계에서 확인한다. 매개변수, 타입 매개변수, `()`와 `i32` 이외의 반환 타입을 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `main_signature` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `cli_aot_e2e`, `aot_build_tests`, `avocet-mcp` 전체 | 모두 통과 | 통과 |

## 결과

`avocet_hir::entry_point_diagnostic`이 프로그램이 시작하는 모듈의 `main`을 검사한다. CLI의 단일 파일 경로, 작업 공간의 루트 모듈, MCP의 파일 검사가 이 함수를 함께 쓴다. 다른 모듈의 `main`은 일반 함수다. 이미 예제에 쓰이는 `async fn main`도 허용한다고 명세에 적었다.

명세와 달리 `-> i64`를 쓰던 예제 두 개와 테스트를 `i32`로 고쳤다. `-> i64`를 쓰던 사용자 프로그램은 이제 거부되므로 변경 이력에 고치는 방법을 적었다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 허용·거부하는 시그니처를 확인한다.

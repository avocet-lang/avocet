# Hotfix: 지원 범위가 넓어진 뒤 낡은 회귀 기대값

상태: `draft` | 담당: `미정` | 작성일: `2026-12-27`

## 문제

### 현재 동작

2026-12-27 전체 회귀([보고서](../reports/local-tests/latest.md))의 실패 8건 중 6건은 예전의 미지원 동작을 기대하는 테스트다. 컴파일러의 현재 동작은 각 hotfix의 의도와 같다.

| 실패한 테스트 | 낡은 기대 | 현재 동작 | 바꾼 작업 |
| --- | --- | --- | --- |
| `simd_benchmarks_e2e`의 `dot_reduce`·`scale_add` 기능 검사와 속도 측정(4건) | 빌드 출력에 Cranelift 대체가 있어야 함 | 모든 함수를 LLVM이 컴파일함(`llvm-fns=2/2`, `3/3`) | [LLVM의 std.par 하강](2026-12-26-llvm-std-par.md) |
| `std_db_e2e`의 `wasip2_reports_database_access_as_unavailable` | `std.db.*`가 `not available on wasm32-wasip2`라는 진단 | 공개 함수의 `std.db.Pool` 매개변수를 WIT에 실을 수 없다는 `E4017`이 먼저 나옴 | [WASM 공개 함수의 다른 모듈 타입](2026-12-26-wit-foreign-types.md) |
| `wasm_cross_module_e2e`의 `an_unsupported_body_is_reported_in_its_module` | 클로저가 든 다른 모듈의 함수를 거부 | 클로저를 지원하므로 `check`가 통과함 | [WASM 함수 값](2026-12-26-wasm-function-values.md) |

### 기대 동작

각 테스트가 원래 지키려던 계약을 현재 지원 범위에서 검사하고 통과한다.

### 재현

```sh
cargo nextest run -p avocet-cli --test simd_benchmarks_e2e --test std_db_e2e --test wasm_cross_module_e2e
```

## 영향과 원인

- 영향받는 사용자·기능·타깃: 사용자 영향은 없다. 실패가 남아 있으면 보고서가 유효하지 않아 `main`의 CI를 통과하지 못한다.
- 원인 판단: 세 작업이 지원 범위나 진단 순서를 바꾸면서 관련된 기존 테스트를 고치지 않았다. 작업 중에는 회귀 스위트를 실행하지 않았으므로 마지막 전체 회귀에서 드러났다.
- 근거:
  - SIMD: 단정이 실패한 출력에 `llvm-fns` 전체 컴파일이 기록돼 있다. 앞의 런타임 커널 심볼 검사는 통과했다. 뒤의 체크섬 비교와 처리량 출력은 실행되지 않았다.
  - DB: 같은 예제에서 `register_user`의 `pub`만 빼면 `'std.db.acquire' (in 'register_user') is not available on wasm32-wasip2 yet`이 나온다.
  - 교차 모듈: `check`의 출력은 `ok: 0 errors, 0 warnings`다.
- 명세상 제한인지 구현 결함인지: 테스트의 결함.

## 범위

### 포함

- 위 세 테스트 파일의 기대값과 입력.

### 제외

- 컴파일러 동작의 변경.
- 단정을 지우기만 하는 수정. 원래 계약을 계속 검사해야 한다.

## 관련 계약과 설계

- 설계: [LLVM](../design/codegen/llvm.md), [WASM](../design/codegen/wasm.md)
- 기준: [테스트 전략](../quality/testing-strategy.md)

## 수정 계획

1. [ ] `simd_benchmarks_e2e`: `--allow-cranelift-fallback` 없이 빌드하고 모든 함수가 LLVM으로 컴파일됐는지 검사한다. 커널 심볼과 체크섬 검사는 유지하고, 출력 문구의 "Cranelift"를 고친다.
2. [ ] `std_db_e2e`: 공개 시그니처의 진단과, 공개하지 않은 함수에서 DB를 부를 때의 진단을 각각 검사한다.
3. [ ] `wasm_cross_module_e2e`: WASM이 아직 지원하지 않는 본문으로 바꾸고, 진단이 진입 파일이 아니라 `lib.avo`의 위치를 가리키는지 검사한다. `std.par` 커널을 쓰는 함수는 `lib.avo`의 함수 선언 위치에 `E4017` 한 건을 내는 것을 확인했다.
4. [ ] 최근 hotfix가 바꾼 진단이나 지원 범위에 기대는 다른 테스트가 없는지 전체 회귀로 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 기능 검사 | 위 재현 명령 | 통과 | 미실행 |
| 속도 측정 | `python tools/run-local-tests.py --speed` | `dot_reduce`와 `scale_add`의 처리량을 출력하고 체크섬이 일치 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 기대값을 느슨하게 고치면 실제 회귀를 놓친다. SIMD의 처리량은 LLVM으로 바뀐 뒤 이 검사로 측정된 적이 없다.
- 실패 시 복구: 테스트 변경을 되돌린다.

## 결과

등록만 했다. 구현과 검증은 수행하지 않았다.

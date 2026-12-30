# Hotfix: 수치 트랩 메시지에 소스 위치가 없음

상태: `in progress` | 담당: `Claude` | 작성일: `2026-12-30`

## 문제

### 현재 동작

`avocet run`과 실행 파일(Debug, LLVM Release, WASM)의 `E3020`, `E3021`, `E3024`, `E3025` 메시지는 코드와 피연산자만 알리고 어느 줄에서 트랩이 났는지 알리지 않는다. `avocet test`의 진단과 모든 백엔드의 `E3023` 메시지에는 위치가 있다.

### 기대 동작

네 트랩의 메시지가 모든 백엔드에서 같은 `줄:열`을 표시한다. 위치는 `avocet test`의 진단과 같다. `E3024`는 시프트 연산자를 가리킨다.

### 재현

```avocet
fn f(n: i64) -> u8 {
    return u8(1) << n
}

fn main() {
    println(f(9))
}
```

`avocet run`의 현재 출력이다. 같은 식을 `avocet test`로 실행하면 `2:18`을 가리킨다.

```text
avocet runtime error: E3024 invalid_shift_count: 9 (i64) for u8 (8-bit operand) (trap_id=1, call_site=0)
```

## 영향과 원인

- 영향: 실행 파일에서 수치 트랩이 난 줄을 찾으려면 같은 입력으로 테스트를 따로 만들어야 한다. 모든 타깃에 해당한다.
- 원인: 하강 단계가 연산의 소스 범위를 트랩 호출에 넘기지 않는다. Cranelift는 진단용 번호(`trap_id`)만, LLVM과 WASM은 트랩 종류만 넘긴다.
- 근거: [`aot.rs`](../../runtime/avocet-rt/src/aot.rs)의 `avocet_aot_trap`, [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs)의 트랩 상수, [`wasm_runtime.wat`](../../crates/avocet-codegen-mlir/src/wasm_runtime.wat)의 트랩 함수.
- 구분: 구현 결함이다. 명세는 `E3024` 진단이 시프트 연산자를 가리키도록 정하고, RFC-0022는 지원 백엔드가 수치 오류에 동등한 소스 위치를 제공하도록 정한다.

## 범위

### 포함

- `avocet run`, Debug, LLVM Release, WASM의 `E3020`, `E3021`, `E3024`, `E3025` 메시지.
- 일반 식, 복합 대입, 수치 변환, 단항 부호 반전, `Duration.div`, `std.par` 커널, 다른 모듈의 함수.
- `std.par` 커널의 시프트와 나눗셈에 대한 `avocet test` 진단 위치. 지금은 연산자나 제수가 아니라 식 전체를 가리킨다.

### 제외

- 계약, 불변식, `assert`, 맵 키, 풀 트랩의 위치. RFC-0022의 수치 오류가 아니며, 계약 조항은 다른 모듈에 있을 수 있어 파일 이름이 함께 필요하다.
- 메시지의 파일 이름. `E3023`에도 없다.

## 관련 계약과 설계

- 명세: [영문](../spec/avocet-spec.md)·[한국어](../spec/avocet-spec.ko.md)의 정수 연산 규칙. 의미론은 바뀌지 않는다.
- 결정 기록: [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md), [ADR-0033](../adr/0033-numeric-semantics.md).
- 설계: [Cranelift](../design/codegen/cranelift.md), [LLVM](../design/codegen/llvm.md), [WASM](../design/codegen/wasm.md), [객체 캐시](../design/codegen/object-cache.md). 객체 캐시 설계는 수치 트랩만 가진 함수를 줄이 밀려도 재사용하도록 정하므로, Cranelift의 기계어에는 위치 상수를 넣지 않는다.
- 기존 회귀: [`wasm_cli_e2e.rs`](../../crates/avocet-cli/tests/wasm_cli_e2e.rs)의 트랩 메시지 비교, [`packages_object_cache_e2e.rs`](../../crates/avocet-cli/tests/packages_object_cache_e2e.rs).

## 수정 계획

1. [x] MIR 본문이 자기 소스를 가리키게 해 백엔드가 소스 범위를 줄과 열로 바꿀 수 있게 한다.
2. [x] 런타임에 위치를 받는 트랩 진입점을 추가하고 메시지에 ` at 줄:열`을 넣는다.
3. [x] Cranelift는 함수마다 위치 표를 데이터로 만들고, LLVM과 WASM은 트랩 호출에 위치를 넘긴다.
4. [x] 네 백엔드의 메시지와 `avocet test`의 위치를 비교하는 회귀 테스트를 추가한다.
5. [ ] 실행 시간과 실행 파일 크기를 변경 전과 비교한다.
6. [ ] 설계, 지원 범위, CHANGELOG, RFC-0022 상태와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 네 트랩의 일반 식·복합 대입·변환 | `run`, Debug, LLVM Release, WASM이 `avocet test`와 같은 위치를 표시 | 부분 통과: 네이티브 여섯 사례, `Duration.div`와 WASM 수치 행렬 |
| 경계 | `std.par` 커널, 다른 모듈의 함수, 인라인·제네릭 함수, 연산자 앞의 여러 바이트 문자 | 같은 기준 | 부분 통과: `std.par` 시프트·나눗셈, 다른 모듈의 인라인 제네릭 함수, 여러 바이트 문자 |
| 객체 캐시 | `packages_object_cache_e2e` | 줄이 밀려도 수치 트랩만 가진 함수를 재사용하고, 메시지는 새 줄을 표시 | 통과: 새 회귀와 기존 12개 |
| 성능 | 정수 반복 벤치마크와 실행 파일 크기를 변경 전과 비교 | 실행 시간 중앙값 5% 이내 | 예비 측정만: 이전 바이너리의 소스 리비전 미확인 |
| 전체 회귀 | 워크스페이스 테스트 | 새 실패 0건 | 분할 통과: 샌드박스 밖 전체 실행에서 CLI·Cranelift 통과 후 MLIR 문자열 표 테스트 수정, 나머지 패키지 재실행 통과. 추가 회귀는 별도 통과 |
| 포맷·문서 검사 | `cargo fmt --check`, `clippy -D warnings`, `tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성: LLVM이 합치던 같은 트랩 블록이 위치 때문에 나뉘어 코드가 커질 수 있다. 메시지 전문을 비교하는 외부 도구는 ` at 줄:열`을 허용해야 한다.
- 복구: 위치를 0으로 넘기면 이전 메시지가 나온다.

## 결과

MIR 소스와 트랩 위치를 각 백엔드에 연결했다. Cranelift는 함수별 데이터 표를 사용하고 LLVM과 WASM은 각 검사 위치를 사용한다. JIT 진단과 Debug·LLVM Release·WASM의 수치 위치, `Duration.div`, `std.par` 시프트·나눗셈, 다른 모듈의 인라인 제네릭 함수, 여러 바이트 문자, 줄 이동 후 함수 캐시 재사용을 확인했다. WASM과 네이티브를 비교하는 수치 테스트 36개도 통과했다. 성능 비교의 기준 산출물은 아직 확인하지 못했다. 변경 전 기준점에는 중단된 수치 기능 변경이 섞여 있어 성능 비교 기준을 별도로 확보해야 한다.

### 예비 성능 측정

기존 `target/release/avocet`은 재현 사례에서 위치를 출력하지 않아 변경 전 산출물임을 확인했다. 이 바이너리의 정확한 소스 리비전은 확인할 수 없어 확정 비교 기준은 아니다. 동일한 현재 Release 런타임으로 `tests/benchmarks/cpu/numeric_loop.avo`를 빌드하고 전체 테스트가 진행되는 동안 각 실행 파일을 교차로 7회 실행했다. 출력은 모두 `2399999909`였다. 중앙값은 LLVM Release 38.318 → 38.098 ms, Debug 79.690 → 80.469 ms였다. 실행 파일은 각각 17,420,920 → 17,421,048 바이트, 17,421,264 → 17,421,408 바이트였다. 부하와 기준 바이너리의 출처 때문에 이 결과는 5% 완료 조건의 증거가 아니다.

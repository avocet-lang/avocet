# 백로그

버전을 정하지 않은 작업이다. 먼저 진행할 항목은 [0.1.1 이후 개선 계획](milestone-0.1.md)에 있다. 시작할 때 [마일스톤](milestone-0.1.md)으로 옮기고, 필요한 명세나 설계를 먼저 쓴다.

## 결함

위에 있을수록 먼저 고친다. 원인을 아는 구조 문제는 [기술 부채](technical-debt.md)에 있다.

- **깊이가 다른 옵션의 비교:** `check`가 `T? == T`를 받아들이고, 실행하면 스택 넘침이나 잘못된 메모리 접근으로 끝난다. `let x: i64? = Some(1)` 뒤의 `x == 1`과 `[i64].remove(0) == 1`에서 재현했다. `0.1.6-w4`에도 있던 결함이다. 완료 기준은 프런트엔드가 타입 오류로 거부하거나, 명세에 자동 감싸기를 정의하고 모든 백엔드에서 같은 결과를 내는 것이다.
- **WIT에서 겹치는 공개 이름 (미해결):** 서로 다른 Avocet 이름이 [`to_wit_ident`](../../crates/avocet-codegen-mlir/src/wit.rs)의 kebab-case 변환 뒤에 같아지면 `wasm32-wasip2` 빌드가 실패한다. `check`와 네이티브 실행은 통과한다. `0.1.6-w5`에서 발견했다. [`narrow_boundary.avo`](../../tests/wasm/narrow_boundary.avo)의 `make_part`·`make_step`은 이 결함을 피하려고 고른 이름이며 결함을 고친 것이 아니다.
  - 재현 코드:

    ```avo
    pub struct Part { a: i64 }

    pub fn part(n: i64) -> Part { return Part { a: n } }

    pub fn main() { println(part(1).a) }
    ```

    `avocet run`은 `1`을 출력한다. `avocet build --target=wasm32-wasip2`는 다음 오류로 끝난다.

    ```text
    error: WebAssembly (wasm32-wasip2) lowering failed: WIT verify error: name `part` is defined more than once
         --> avocet.wit:9:5
    ```

  - 같은 원인으로 실패하는 조합(모두 재현함):

    | 충돌 | 예 | WIT 이름 | 실패 지점 |
    | --- | --- | --- | --- |
    | 타입과 함수 | `struct Part`, `fn part` | `part` | WIT 검증 |
    | 함수와 함수 | `fn get_part`, `fn getPart` | `get-part` | WIT 검증 |
    | 타입과 타입 | `struct PartA`, `struct Part_a` | `part-a` | WIT 검증 |
    | 타입과 생성된 payload 레코드 | `enum Step`의 `Turn { by: i64 }`, `struct StepTurnPayload` | `step-turn-payload` | WIT 검증 |
    | 레코드의 필드 | `ab_c`, `abC` | `ab-c` | 컴포넌트 타입 디코딩 |
    | enum의 분기 | `AbC`, `Ab_c` | `ab-c` | 컴포넌트 타입 디코딩 |

  - 문제: 오류가 Avocet 소스가 아니라 생성된 `avocet.wit`나 바이너리 오프셋을 가리키고, 오류 코드와 고치는 방법이 없다.
  - 향후 진단 정책(제안, 구현 전에 [WASM 설계](../design/codegen/wasm.md)에서 확정):
    1. 이름을 자동으로 바꾸지 않고 거부한다. 접미사를 붙이면 선언을 추가하거나 순서를 바꿀 때 공개 인터페이스의 이름이 소리 없이 달라진다.
    2. WIT를 만들기 전에 인터페이스(타입·함수·생성된 레코드), 레코드, enum마다 변환된 이름의 중복을 검사한다. 내보내지 않는 선언은 검사하지 않는다.
    3. 전용 오류 코드로 두 선언의 소스 위치, 원래 이름, 겹친 WIT 이름을 알리고 한쪽의 이름 변경을 제안한다. 생성된 payload 레코드와 겹치면 그 레코드를 만든 enum 분기를 가리킨다. 충돌이 여럿이면 한 번에 모두 보고한다.
    4. 네이티브 타깃에서는 오류가 아니다. `check`에서는 [타깃을 지정할 수 있게 된 뒤](#컴파일러와-백엔드) WASM 타깃일 때만 보고한다.
  - 완료 기준: 표의 여섯 조합이 모두 정책대로 진단되고, 충돌이 없는 프로그램의 WIT 이름은 그대로이며, 두 경우를 회귀 테스트가 검사한다.

## 언어

- `type` 별칭.
- `where` 절. 필요성이 확인될 때까지 보류한다.
- 메서드 참조, 트레이트 객체, 트레이트 기본 메서드, 가변 캡처 클로저.

## 컴파일러와 백엔드

- 남은 18개 함수의 [LLVM 하강](../design/codegen/llvm.md#known-limitations). 비동기, 문자열 순회, 시스템 모듈이 해당한다.
- `0.1.5-w9` Map 테스트 중 확인된 LLVM 하강 폴백(Cranelift 전환) 해소:
  - **Map 계약식(`assert values.len == 3`, `assert(values.len == 3)`, `requires`/`ensures`의 `values.len`) 및 직접 필드·튜플 투영(`m[k].field`, `m[k].0`):** [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)의 계약식 하강(`lower_contract_atom`)이 Map 수신자에도 `avocet.map_len` 대신 `avocet.len(!avocet.obj)`를 방출해 `requires values.len == 3` 등의 Release 빌드와 `assert values.len == 3` MLIR 하강에서 LLVM 폴백(`operation 'avocet.len(!avocet.obj)'`)이 발생한다. 또한 `m[k].field`·`m[k].0`(레코드·제네릭/재귀 레코드·튜플 원소)도 리스트 길이/경계 검사 경로(`avocet.len(!avocet.obj)`)로 내려가 함수 전체가 Cranelift로 폴백된다. [성능 최적화 #3](#성능-최적화)의 빌린 투영과 함께 해소한다.
  - **`std.json` (`std.json.encode`·`std.json.decode`) LLVM 하강 미지원:** `avocet-codegen-mlir`에 `std.json.*` 하강 경로가 없어 JSON 직렬화·역직렬화를 호출하는 함수는 Release 빌드에서 Cranelift로 폴백된다(예: [`map_narrow_json.avo`](../../tests/llvm_values/map_narrow_json.avo)의 `check_json` — `operation 'std.json.decode'`).
  - **`std.time` 생성·호출 함수의 LLVM 하강 미지원 (`Duration` 직접 생성 불가):** `std.time.ms`·`sec`·`us`·`ns`·`secs_f64` 등 `Duration` 생성자와 시간 연산을 호출하는 함수가 `operation 'std.time.ms'` 등으로 Cranelift에 남아, LLVM 함수 내부에서 `Duration`을 직접 생성하지 못하고 Cranelift 호출자에서 생성해 매개변수로 전달해야 한다([LLVM 제한](../design/codegen/llvm.md#known-limitations), [`verify-map-asan.py`](../../tools/verify-map-asan.py)).
  - **Map 레코드 필드 투영 뒤 `.len` 메서드 호출:** [`map_record_projection.avo`](../../tests/llvm_values/map_record_projection.avo)의 `record_field_projection`에서 `method '.len'`이 LLVM으로 하강되지 않고 Cranelift로 폴백된다.
- Release의 Cranelift 자동 전환 제거. LLVM이 없을 때의 설치 안내와 오류 동작을 먼저 정한다. [초기 제안](../archive/historical-plans/llvm-lowering-completion-plan.md#l8-release-자동-fallback-제거-및-정책-전환-p0-최종-단계)
- WASM의 `?`, `defer`, 전역 `const`, 맵, 트레이트 메서드, 문자열 메서드, 함수 값. [현재 범위](../reference/target-support.md#언어-기능)
- `u64` 함수 값. [함수 값의 제한](../design/codegen/function-values.md#known-limitations)
- 네이티브 값의 저장과 해제 분류 단일화([RFC-0025](../rfcs/0025-unified-value-storage-and-release.md), [ADR-0025](../adr/0025-unified-value-storage-and-release.md) 승인 완료). 1~2단계(`Duration`/`Instant` 튜플·enum, 좁은 정수·제네릭 레코드 옵션/Result, `[[(i64, str)]]`·`[[i64?]]`·`[{i64: str}]` 해제, `ReleasePlan` 단일화)는 `0.1.6-w3`에서, 3단계(`Pool<T>`의 `ValueDescriptorV1` 이관)는 `0.1.6-w4`에서, 4단계(튜플·enum payload·클로저 캡처의 `Id<T>`/`Id<T>?`)는 `0.1.6-w5`에서 완료했으며 아래 항목이 `0.1.6-w6`에 남아 있다.
  - 백엔드만 거부하는 `ffi.View<T>?`·`ffi.PinGuard<T>?`·`TaskHandle<T>?` 프런트엔드 진단 승격 및 명세 동기화(`0.1.6-w6`)
- **반복문 안의 레코드를 여러 분기에서 읽기:** `for` 안에서 만든 `let r = R { n: i, s: "x" }`를 `if` 두 개에서 읽으면 `E4017`이다. 스택에 둔 값이 자기 블록 안에서만 쓰여야 한다는 Cranelift의 조건 때문이며 `0.1.6-w4`에도 있다.
- **`mut` 인자로 넘기는 필드:** `fn bump(n: mut i64)`에 `bump(a.y)`처럼 지역 변수가 아닌 장소를 넘기면 `E4017`(`non-local mutable arguments`)이다. `check`에서 거부하므로 잘못 실행되지는 않는다. 완료 기준은 필드와 원소를 빌려 넘기는 의미를 명세에 정하고 모든 백엔드에서 지원하거나, 지원하지 않는 규칙을 명세에 적는 것이다.
- 네이티브 맵의 잔여 미지원 형태(`fn(u64) -> ()` 등). 일반 저장 가능 값(`Duration`, `i64?`, `Duration?`, 옵션 enum, `Result`, `Id<T>?` 등)은 `0.1.5` LANG-7에서, `[{i64: str}]`은 `0.1.6-w3`에서, `Id<T>`를 담은 enum은 `0.1.6-w5`에서 지원 완료했다.
- 태스크 스코프를 넘는 옵션 캡처. payload와 관계없이 `E4017`이다.
- WASM의 `Duration` 구조적 `==`.
- WASM의 리스트 `pop`, `insert`, `remove`, `clear`. 지금은 빌드에서 거부한다.
- `check`에 타깃을 지정하는 방법. 지금은 WASI 미지원을 빌드할 때만 알 수 있다.

## 성능 최적화

위에 있을수록 우선순위가 높다. 이미 목표에 미달한 기존 회귀·부채는 [기술 부채](technical-debt.md)에, 버전이 배정된 `Option`·`Result` 무할당 표현은 [0.2 마일스톤](milestone-0.2.md)에 둔다. 착수 시 설계나 RFC를 먼저 검토하고 [성능 목표](../quality/performance-targets.md)의 측정 규칙으로 검증한다.

1. **Map COW trivial 값 테이블 직접 복제(재해싱 제거):** `map_cow_clone`은 0.1.5에서 `1dee470` 대비 Windows −76.86% / Linux −53.20% 개선됐으나 Rust `HashMap::clone()` 대비 7.84×~8.11×다([Windows 보고서](../reports/benchmarks/0.1.5-w8-map-perf5-windows.md), [Linux 보고서](../reports/benchmarks/0.1.5-w9-map-perf5-linux.md)). `clone_into == null`인 `ZeroSized`·`Inline8`·`Inline16` 테이블에 한해 재해싱 없이 원시 버퍼를 복제하도록 최적화한다.
2. **LLVM Map 빌린 순회([RFC-0018](../rfcs/0018-common-iteration-design.md)) 전환:** 현재 LLVM Map 순회는 `keys` 목록을 만들고 항목마다 값을 복제·튜플 할당한다([범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md#performance-considerations)). `avocet_map_iter_*_v1` 빌린 반복자 경로로 전환해 항목별 할당을 0회로 줄인다.
3. **`map[key].field`·`map[key].len` 빌린 투영:** 필드·길이만 읽을 때 소유 조회(`avocet_map_get_owned_v1`)와 임시 값 해제를 생략하고 `avocet_map_lookup_borrowed_v1`을 사용한다. LLVM에서 `m[k].len` 체이닝이 Cranelift로 전환되는 경로도 함께 해소한다.
4. **`Map.get`·`remove`의 `Some` 상자 할당 제거:** `match m.get(k)`·`??` 소비 지점과 부재 분기를 결합해 임시 `Some` 힙 상자를 생략한다. 근본 표현 개선은 [0.2.0 마일스톤](milestone-0.2.md)의 상자 없는 `Option`·`Result`와 연계한다.
5. **Map 조회·정렬 핫 패스 오버헤드 축소:** 스칼라·문자열·Optional Map 조회(Rust 대비 1.47×~1.88×, [0.1.5-w8 측정 보고서](../reports/benchmarks/0.1.5-w8-map-perf5-windows.md))의 런타임 호출·인라인 경계 비용과 `PERF-6` 정렬 미달 항목([기술 부채](technical-debt.md))의 범위 분석·병합 루프를 개선한다.
6. **`List`·`Pool`·`Closure`의 공통 값 저장·해제 이관:** [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md) 승인 후 Map에서 검증한 descriptor·인라인 저장 정책을 다른 컨테이너로 확장한다.

## 표준 라이브러리

확장 전에 정할 계약은 [API 호환성](../design/stdlib/api-compatibility.md#interfaces-and-contracts), 검토 배경은 [0.1.0 동결 전 검토](../archive/historical-plans/stdlib-api-review-before-v0.1.0-freeze.md)에 있다.

- `std.net`의 `[u8]` 읽기와 쓰기, UTF-8 변환.
- 크기를 제한한 읽기와 청크 I/O, 파일 핸들, 고유 임시 파일.
- HTTP 요청·응답 값 타입, 연결 재사용, 서버의 단계별 종료.
- WebSocket. 표준 라이브러리와 별도 패키지 중 위치를 정한다.
- 장기 실행 프로세스, 스트리밍, 자식 프로세스 트리 제어.
- JSON의 유연한 디코딩, DB의 타입 있는 바인딩.

## 도구

- OS가 직접 실행하는 스크립트 런처. 인자 전달과 종료 상태가 `avocet run`과 같아야 한다.
- 패키지 채널(Homebrew, Cargo, WinGet) 배포.
- 원격 패키지 레지스트리.

## 검증

- **Map 저장소 테스트의 병렬 간섭 의심:** `0.1.6-w4`의 병렬 회귀 중 [`rt_map_storage_tests.rs`](../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)의 테스트 3건이 한 번 함께 실패했다. 단독 실행 3회와 그 뒤의 전체 회귀에서는 재현되지 않았다.
  - 직접 실패한 것은 `string_key_get_contains_remove_and_duplicate_replace_make_zero_allocations` 하나다(`get must not allocate for string keys`, 할당 817회, 기대 808회). `inline8_reduces_live_bytes_per_entry_below_50_percent_of_legacy_baseline`과 `map_operations_match_reference_model_across_all_storage_policies`는 그 패닉이 남긴 `GLOBAL_ALLOC_LOCK`의 `PoisonError`로 뒤따라 실패했다.
  - 의심하는 원인(미확인): 할당 횟수를 프로세스 전체에서 세므로, 잠금을 잡지 않는 테스트 실행기 스레드의 할당도 함께 센다.
  - 완료 기준: 원인을 재현해 확인한다. 측정하는 스레드의 할당만 세고, 한 테스트의 실패가 다른 테스트로 번지지 않게 한다. 부하를 준 반복 실행에서 실패가 없어야 한다.
- **비동기 취소 테스트의 실패율 증가:** [`remediation_r3_e2e.rs`](../../crates/avocet-cli/tests/remediation_r3_e2e.rs)의 `cancelled_task_pre_poll_and_post_defer_state_transitions`가 간헐적으로 실패한다. `post_log`가 `cleaned,after_post`가 아니라 `resumed,cleaned,after_post`가 된다.
  - 32개 병렬 실행의 실패율은 `0.1.6-w3`(`2f62b0d`)에서 약 8%, `0.1.6-w4` 작업 중의 빌드에서 약 13~15%였다. 부하가 없을 때는 120회 중 각각 5회와 7회로, 차이를 판단하기에는 표본이 적다.
  - 실패 경로: 자식이 `ready` 파일을 쓴 뒤 `task.is_cancelled()`를 검사하기 전에 부모가 취소하면, 자식은 대기에 들어가지 않고 `resumed,`를 기록한다. 실패율이 늘어난 원인은 확인하지 않았다.
  - 완료 기준: 이 경우의 `resumed,`가 명세에 맞는지 먼저 정하고, 아니면 런타임 결함으로 고친다. 실패율이 늘어난 원인을 밝히고, 테스트가 시간에 의존하지 않게 한다. 32개 병렬로 1,000회 이상 실행해 실패가 없어야 한다.
- CUDA 러너에서 PyTorch DLPack 왕복(GPU-5).
- Linux와 ARM64에서 C·Rust 대비 CPU 성능 측정.
- `Id<T>` 그래프의 최대 메모리 사용량.
- 현재 명세를 사용한 LLM 자가 치유율 재측정. 기존 기록은 이전 명세 기준이다.
- 표준 라이브러리 핵심 API의 테스트와 계약 범위 수치.
- 릴리스 사이의 공개 심볼 자동 비교.
- 명세의 코드 블록 컴파일 검사.
- **복원 테스트의 공유 임시 폴더:** [`restore_revision_indexed_assignment_e2e.rs`](../../crates/avocet-cli/tests/restore_revision_indexed_assignment_e2e.rs)의 `scratch()`는 폴더 이름에 프로세스 번호만 넣는다. 같은 프로세스에서 함께 도는 두 테스트가 서로의 폴더를 지워, `0.1.6-w5`의 병렬 회귀에서 번갈아 한 번씩 실패했다(파일 없음, `PermissionDenied`). 완료 기준은 테스트마다 다른 폴더를 쓰고 병렬 반복 실행에서 실패가 없는 것이다.
- **시간 상한이 있는 질의 테스트:** [`mcp_symbol_and_slice_tests.rs`](../../crates/avocet-mcp/tests/mcp_symbol_and_slice_tests.rs)의 `large_project_10k_lines_query_and_slice_under_10ms`가 전체 회귀를 병렬로 돌릴 때 한 번 실패했다. 실제 시간이 10 ms 안인지 검사하므로 다른 부하의 영향을 받는다. 완료 기준은 기능 검사와 성능 측정을 나누는 것이다.
- **갓 만든 실행 파일을 실행하지 못하는 Windows 테스트:** 빌드에 성공한 직후 그 실행 파일을 실행하면 Windows 오류 2(파일 없음), 32(다른 프로세스가 사용 중), 1392(파일 손상)로 실패할 때가 있다. [`week95_llvm_closures_ffi_e2e.rs`](../../crates/avocet-cli/tests/week95_llvm_closures_ffi_e2e.rs)의 `c_calls_and_callbacks_compile_with_llvm_and_pin_the_fallback_list`와 `remediation_r3_e2e.rs`의 취소 테스트에서 나왔다.
  - 한 개발 PC에서 번갈아 16회씩 실행한 결과, 같은 `0.1.6-w5` 소스가 저장소의 `target`에서는 13회, 다른 `CARGO_TARGET_DIR`에서는 0회 실패했다. `0.1.6-w4` 소스도 다른 폴더에서 0회였다. 따라서 소스의 차이가 아니라 빌드 폴더나 PC 환경에 달린 문제다.
  - 의심하는 원인(미확인): 새 실행 파일을 검사하는 백신이다. 그 PC에는 AhnLab V3가 실행 중이었다.
  - 완료 기준: 파일을 붙잡는 프로세스를 확인한다. 외부 프로그램이면 피하는 방법을 문서에 적고, 컴파일러의 링크 단계가 원인이면 고친다.

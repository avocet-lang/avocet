# Hotfix: 0.1.6 풀·`[str]` 워크로드의 실행 속도 회귀

상태: `complete` | 담당: 구현 완료 | 작성일: `2026-12-25`

## 문제

### 현재 동작

`0.1.6-w7` 성능 측정([보고서](../../reports/benchmarks/0.1.6-w7-value-storage-linux.md))에서, 같은 Linux 호스트에서 `0.1.5` 릴리스 게이트(`f31ad63`)와 `0.1.6-w7`(`7ce2f2f`)를 번갈아 15회 실행하자 풀과 `[str]` 워크로드가 느려졌다. 클로저 생성·호출은 같은 기간에 10~32% 빨라졌다. 회귀가 있는 모든 작업에서 15회 모두 `0.1.6`이 느렸고 두 빌드의 최소–최대 범위가 겹치지 않으므로 측정 잡음이 아니다.

`0.1.6-w4`의 Windows 측정([보고서](../../reports/benchmarks/0.1.6-w4-pool-descriptor-windows.md))은 `w3`→`w4` 한 구간만 재서 이 회귀를 보지 못했다. 이번 측정은 `0.1.6`의 모든 커밋을 포함한다.

#### LLVM Release (`avocet build --release`, `-O3`)

| 작업 | 내용 | `0.1.5` 중앙값 (ms) | `0.1.6` 중앙값 (ms) | 짝 비교 | 15회 중 느린 횟수 |
| --- | --- | ---: | ---: | ---: | ---: |
| `pool_get_set` | `i64` 1,024개 조회 4,000회 + 두 원소 교체 각 5,000만 회 | 372.5 `[368.2–401.1]` | 494.5 `[489.2–571.5]` | **+32.9%** | 15 |
| `pool_msg` | enum `Msg` 6개 풀 생성·해제 30만 회 | 258.4 `[249.0–273.7]` | 310.3 `[301.5–323.6]` | **+19.2%** | 15 |
| `pool_str_get` | `Pool<str>` 조회 2,000만 회 | 801.5 `[768.2–840.6]` | 930.3 `[895.6–1007.1]` | **+16.6%** | 15 |
| `pool_reuse` | 한 slot 삽입·제거 2,000만 회 + 이전 세대 조회(`RFC-0023`) | 816.0 `[777.4–848.8]` | 932.6 `[892.2–969.9]` | **+14.7%** | 15 |
| `list_str` | `[str]` 생성·읽기 10만 회 | 725.1 `[705.0–766.0]` | 821.4 `[769.4–861.2]` | **+11.4%** | 15 |
| `pool_insert` | 1,024개 삽입 + `clear` 5만 회 | 302.7 `[297.4–313.2]` | 257.5 `[244.8–260.5]` | -15.8% | 0 |
| `closure_call`·`closure_make`·`closure_make_str` | 클로저 호출·생성 | — | — | -32.3% / -24.4% / -17.3% | 0 |

`pool_msg`의 `0.1.5` 빌드는 `Pool<Msg>`를 LLVM으로 하강하지 못해 Cranelift로 폴백했다. 따라서 이 작업은 백엔드 전환을 포함한다.

#### Cranelift Debug (`avocet build`)

| 작업 | `0.1.5` 중앙값 (ms) | `0.1.6` 중앙값 (ms) | 짝 비교 | 15회 중 느린 횟수 |
| --- | ---: | ---: | ---: | ---: |
| `pool_get_set` | 408.3 `[404.8–423.7]` | 639.2 `[635.2–653.4]` | **+56.4%** | 15 |
| `pool_str_get` | 832.8 `[783.5–868.6]` | 1155.9 `[1102.2–1214.9]` | **+40.0%** | 15 |
| `pool_reuse` | 807.2 `[777.4–848.4]` | 1016.1 `[969.1–1076.6]` | **+24.7%** | 15 |
| `pool_msg` | 262.7 `[258.0–269.2]` | 318.6 `[311.7–333.7]` | **+20.9%** | 15 |
| `list_str` | 781.3 `[758.1–810.5]` | 895.0 `[842.6–974.8]` | **+11.9%** | 15 |
| `pool_insert` | 350.4 `[340.3–366.7]` | 371.2 `[358.4–387.1]` | **+5.6%** | 15 |
| `closure_call`·`closure_make`·`closure_make_str` | — | — | -19.3% / -22.2% / -10.1% | 0 |

### 기대 동작

- 회귀한 작업이 `0.1.5` 대비 [RFC-0025 결정 4](../../rfcs/0025-unified-value-storage-and-release.md#resolved-questions-2026-12-24-승인-결정)의 기준(`> 3%` 회귀 없음) 안으로 돌아온다. 기준을 넘는 잔여분은 원인과 함께 기록한다.
- `RFC-0023`의 의미(`Retired` slot, 세대 0 ID 무효, `E3026`)와 RFC-0025의 descriptor ABI·해제 계약을 바꾸지 않는다.
- 클로저와 `pool_insert`의 개선을 잃지 않는다.
- 같은 기계어가 주소만 바뀌어 10% 넘게 변하지 않도록 측정이 배치에 덜 민감해진다.

### 재현

Linux x86-64 (`6.6.87.2-microsoft-standard-WSL2`, glibc 2.39), `rustc 1.100.1`, Clang 18.1.3. 두 트리에서 `cargo build --locked --release -p avocet-cli --bin avocet -p avocet-rt`를 실행한 뒤:

~~~bash
python3 tests/benchmarks/value_storage/measure_release_pair.py \
  <f31ad63>/target/release <7ce2f2f>/target/release /usr/bin/clang out.json --runs 15
~~~

스크립트는 각 빌드에 `AVOCET_RT_DIR`로 그 트리의 런타임을 지정한다. 지정하지 않으면 개발 트리 링커가 수정 시각으로 다른 트리의 런타임을 고를 수 있다([기술 부채](../../roadmap/technical-debt.md)). 원시 표본: [15회 JSON](../../reports/benchmarks/0.1.6-w7-value-storage-linux.json), [커밋별 JSON](../../reports/benchmarks/0.1.6-w7-value-storage-linux-bisect.json).

## 영향과 원인

- **영향받는 사용자·기능·타깃:** `Pool<T>`의 `get`·`set`·`insert`·`remove`와 `[str]`을 반복하는 네이티브 프로그램. LLVM Release와 Cranelift(JIT·Debug AOT) 모두. WASM은 측정하지 않았다.
- **명세상 제한인지 구현 결함인지:** 의미 변화가 아닌 구현의 성능 결함이다. 한 항목(원인 R)은 `RFC-0023` 검사를 추가하면서 생겼지만 그 검사는 중복이다.

### 커밋별 분해

이웃한 커밋의 Release 컴파일러와 런타임을 각각 빌드해 짝 비교를 7회씩 했다(짝 비교 중앙값). 커밋 비율의 곱은 15회 전체 비율과 0~6%p 안에서 맞는다. `6d10d20` 열은 그 앞의 `2cb0dfa`(Cranelift 전용 패스)를 포함한다.

| 백엔드 | 작업 | `8c9ca3b` | `dd67143` RFC-0023 | `2f62b0d` 1·2단계 | `93b15f5` 풀 descriptor | `6d10d20` 4단계 | `ab8bfb1` | `w7` | 곱 | 15회 전체 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| LLVM | `pool_get_set` | -0.2% | **+18.8%** | +3.7% | +0.2% | **+7.5%** | +0.6% | +1.0% | +34.6% | +32.9% |
| LLVM | `pool_str_get` | -0.4% | +0.6% | -1.1% | +2.7% | **+15.4%** | +0.5% | +1.0% | +19.3% | +16.6% |
| LLVM | `pool_reuse` | -0.1% | +1.7% | -0.4% | +0.2% | **+11.7%** | -0.1% | -0.2% | +13.0% | +14.7% |
| LLVM | `pool_msg` | -3.4% | +0.4% | +2.8% | **+5.6%** (폴백→LLVM) | **+10.8%** | -0.1% | -3.2% | +12.9% | +19.2% |
| LLVM | `list_str` | -2.6% | +2.5% | +0.8% | +1.1% | **+10.1%** | -0.4% | -0.2% | +11.2% | +11.4% |
| LLVM | `pool_insert` | +0.2% | -19.0% | +5.2% | +0.6% | -0.7% | -0.6% | -0.0% | -15.2% | -15.8% |
| Cranelift | `pool_get_set` | +1.3% | +5.9% | +2.0% | **+32.3%** | **+10.8%** | -1.0% | -1.1% | +57.0% | +56.4% |
| Cranelift | `pool_str_get` | +3.3% | -1.8% | **+21.5%** | +3.9% | **+9.8%** | -1.4% | +0.9% | +39.9% | +40.0% |
| Cranelift | `pool_reuse` | +1.6% | -0.2% | +2.0% | **+8.4%** | **+11.4%** | +0.4% | +0.7% | +26.2% | +24.7% |
| Cranelift | `pool_msg` | -0.1% | +0.6% | +1.2% | +2.8% | **+13.8%** | -1.0% | +1.0% | +18.9% | +20.9% |
| Cranelift | `list_str` | -3.4% | -1.8% | -1.5% | +0.9% | **+17.3%** | +1.1% | +0.9% | +12.8% | +11.9% |
| Cranelift | `pool_insert` | -0.3% | -6.4% | -3.4% | **+9.4%** | **+5.7%** | -0.2% | +0.4% | +4.5% | +5.6% |

### 원인

| ID | 원인 | 해당 커밋·백엔드 | 근거 | 판정 |
| --- | --- | --- | --- | --- |
| **L** | 런타임 함수의 코드 배치(정렬·주소) 변화 | `6d10d20` 양 백엔드 전 작업(+5.7~17.3%), `2f62b0d` Cranelift `pool_str_get`(+21.5%) | `6d10d20`: `pool_reuse`의 생성 IR이 같다. `arena.rs`·`deferred.rs`는 바뀌지 않았고 반복문이 부르는 `avocet_arena_{get,insert,remove}_owned_v1`, `avocet_tagged_new1`, `avocet_drop_deferred`, `main`의 기계어가 같다. 주소와 64바이트 정렬만 다르다(`avocet_arena_remove_owned_v1` 48→16, `avocet_drop_deferred` 0→16). `2f62b0d`: Cranelift `main`의 구조가 같고(명령 345→343, 레지스터 배정만 다름) 부르는 런타임 함수 16개의 명령 수가 모두 같으며 정렬만 다르다. | 부정 (H1). 실제 원인은 A·D |
| **R** | `RFC-0023`이 `Pool::get`·`get_mut`에 추가한 `id.generation == 0` 분기 | `dd67143` LLVM `pool_get_set`(+18.8%), Cranelift(+5.9%) | 생성 IR의 차이는 `Pool.new`·`insert` 뒤 소진 검사뿐이고 반복문 밖이다. 런타임 `avocet_arena_get` 24→27, `avocet_arena_set` 21→24 명령. [`arena.rs`](../../../runtime/avocet-rt/src/arena.rs)의 `get`·`get_mut`·`contains`·`remove`에 추가된 검사와 일치한다. 이 분기는 중복이다. `Retired` slot은 세대 0이지만 `remove`와 `clear`가 값을 먼저 꺼내므로 `value`가 항상 `None`이고, 세대 0 ID는 `slot.value`에서 이미 `None`이 된다. | 확인 |
| **C** | Cranelift가 descriptor ABI(`avocet_arena_replace_owned_v1`·`insert_owned_v1`)를 부르는 호출 지점 | `93b15f5` Cranelift `pool_get_set`(+32.3%), `pool_insert`(+9.4%), `pool_reuse`(+8.4%) | `0.1.5`의 `avocet_arena_set(arena, pool_id, raw_id, val: i64) -> i64`는 명령 23개였다. 값을 레지스터로 받아 slot을 덮어쓰고 살아 있는지(0·1)만 돌려줬으며, 이전 값은 돌려주지 않았다. 지금은 값을 스택 슬롯에 저장해 포인터로 넘긴다. 런타임은 slot과 값을 맞바꿔 밀려난 값을 스택 슬롯에 다시 쓰고, 호출자는 상태 코드(0 성공, 5 이전 세대, 그 밖은 불변식 trap)를 검사한다. 해제가 필요 없는 원소라면 호출자는 밀려난 값을 읽지 않는다([`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/calls.rs)의 `ArenaOp::Set`, `if rc`). `Pool.set`의 결과도 `bool`이다. 따라서 trivial 값에서는 맞바꾸기의 되쓰기가 순수한 비용이다. 삽입도 같다. 이전 `avocet_arena_insert`는 값을 레지스터로 받아 slot 단어를 레지스터로 돌려줬고, 지금 `avocet_arena_insert_owned_v1`은 값 포인터와 ID 출력 포인터를 받아 상태 코드를 돌려준다. LLVM Release는 같은 런타임 함수를 부르지만 이 왕복과 분기를 최적화해 +0.2%에 그친다. 따라서 비용은 런타임이 아니라 Cranelift 호출 지점에 있다. | 확인 |
| **M** | `Pool<Msg>`가 LLVM으로 하강하면서 Cranelift 폴백보다 느려짐 | `93b15f5` LLVM `pool_msg`(+5.6%) | 백엔드 전환만 확인했고 enum descriptor의 복제·해제 경로는 분석하지 않았다. A 수정 뒤 LLVM `pool_msg`가 `0.1.5`보다 10.7% 빠르다. | 해소 (A에 포함) |
| **A** | 런타임 할당·해제의 감사 분기와 `replace` 프레임 | `6d10d20` 양 백엔드 전 작업(+5.7~17.3%) | H1에서 두 런타임을 64바이트 정렬해도 `6d10d20`이 +6.2~14.6% 느렸고, `93b15f5` 컴파일러에 `6d10d20` 런타임만 바꿔도 +8.1~16.2% 느렸다. 기계어를 비교하면 `avocet_alloc`·`avocet_free`가 인라인이 바뀌어 할당마다 감사 스레드 로컬(`AUDIT_STACK`의 `LocalKey::with`)을 부르고, `avocet_arena_replace_owned_v1`에 `push`/`pop` 프레임이 생겼다. | 확인 (수정 후 측정) |
| **D** | `ReleasePlan`의 상자 해제가 지연 해제 목록을 거침 | `2f62b0d` Cranelift `pool_str_get`(+21.5%) | 정렬 런타임에서도 차이가 같다. `0.1.5`는 `Option<str>` 상자를 `avocet_drop_with_dtor`로 놓았고, `2f62b0d`부터 생성한 해제 함수가 `avocet_drop_deferred`를 부른다. 이 함수는 마지막 참조마다 스레드 로컬 `RefCell<Vec>`에 넣고 곧바로 꺼냈다. | 확인 (수정 후 측정) |

`2f62b0d`의 LLVM `pool_get_set`(+3.7%)과 `pool_insert`(+5.2%)는 기준 경계이며 분석하지 않았다.

원인 C를 조사하다 측정 밖의 비효율도 발견했다. 런타임의 단어 경로 조건 `moves_word`는 `size == 8`만 받는다. 그래서 `Inline8` 저장 정책에 속하는 8바이트 미만 trivial 값(`bool`, `i32`, `f32` 등)은 `accepts` 검사와 저장 정책 `match`를 거치는 일반 경로로 간다. 이번 벤치마크는 모두 `i64`이므로 위 측정에는 영향이 없다.

## 범위

### 포함

- 원인 L의 확인 실험과 배치 고정(런타임 함수 정렬)
- 원인 R의 중복 분기 제거
- 원인 C: 기존 descriptor ABI 안의 Cranelift·런타임 최적화(F3a)와, 그것으로 부족할 때 trivial 1-word 값의 레지스터 진입점(F3b)
- 원인 M의 원인 분석
- 15회 교대 재측정과 보고서

### 제외

- `0.1.5` 이후 새로 지원된 기능(`list_nested`, `Pool<Msg>` LLVM 하강)의 성능 목표 신설
- `Option`·`Result` 무할당 표현([0.2 마일스톤](../../roadmap/milestone-0.2.md))
- Windows·macOS 측정(`0.1.6-w8` 통합 게이트에서 실행)

## 관련 계약과 설계

- 명세: [RFC-0023](../../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)의 `Retired` slot과 세대 0 ID
- 설계 또는 ADR: [ADR-0025](../../adr/0025-unified-value-storage-and-release.md) Q4(1-word 빠른 경로는 `> 3%` 회귀가 측정될 때만 추가), [풀 설계](../../design/memory/pool-and-handle.md), [Cranelift 설계](../../design/codegen/cranelift.md), [성능 목표와 측정 규칙](../../quality/performance-targets.md#측정-규칙)
- 기존 회귀 테스트·사례: `arena.rs`의 `Retired`·세대 0 단위 테스트, [`memory_storage_matrix_e2e.rs`](../../../crates/avocet-cli/tests/memory_storage_matrix_e2e.rs), [`verify-map-asan.py`](../../../tools/verify-map-asan.py), [`tests/benchmarks/value_storage`](../../../tests/benchmarks/value_storage)

원인 C에 대해서는 ADR-0025 Q4의 결정을 다시 검토한다. 그 조건인 "15회 교대 측정에서 1-word 풀 조회·삽입이 `> 3%` 회귀"는 이미 충족됐다(Cranelift `93b15f5`에서 `pool_get_set` +32.3%, `pool_insert` +9.4%). 다만 기존 ABI를 유지하는 최적화(F3a)를 먼저 시도하고, 새 진입점(F3b)은 F3a 뒤에도 기준을 넘을 때만 추가한다. 지금 [풀 설계](../../design/memory/pool-and-handle.md)의 Pool ABI 절은 "별도의 1-word ABI는 두지 않는다"고 적고 있다. F3b를 채택하면 같은 커밋에서 이 문장과 ADR-0025 Q4의 결과 기록을 고친다.

## 수정 계획

1. [x] **H1, 배치 가설 확인 (코드 변경 없음):** `93b15f5`와 `6d10d20`의 런타임을 `RUSTFLAGS="-C llvm-args=-align-all-functions=6"`(함수 64바이트 정렬)로 다시 빌드해 두 커밋을 15회 교대 비교한다. `6d10d20`의 차이가 `±3%` 안이면 L을 확정한다. `dd67143`→`2f62b0d` Cranelift `pool_str_get`도 같은 방법으로 확인한다.
2. [x] **F1, 배치 고정 (원인 L):** H1이 부정되어 정렬을 고정하지 않고 기계어를 다시 분석해 원인 A를 고쳤다([결과](#결과)). 아래는 원래 계획이다. H1이 확정되면 Release 런타임 빌드(`avocet-rt`, 배포 패키지)에 함수 정렬을 고정한다. 벤치마크 스크립트에는 정렬을 바꾼 런타임으로도 측정하는 선택 사항을 넣어 배치 민감도를 보고하게 한다. H1이 부정되면 `6d10d20`의 차이를 기계어 단위로 다시 분석한다.
3. [x] **F2, `RFC-0023` 중복 분기 제거 (원인 R):** `Pool::get`·`get_mut`·`contains`에서 `id.generation == 0` 검사를 빼고, "`Retired` slot의 `value`는 항상 `None`"을 불변식으로 주석과 `debug_assert`로 남긴다. `remove`는 같은 근거로 검사 없이 동작하는지 확인한다. 세대 0 위조 ID와 `Retired` slot 단위 테스트가 그대로 통과해야 한다.
4. [x] **F3a, 기존 ABI 안의 최적화 (원인 C, 1차):** 진입점의 서명과 계약(`value`가 성공 시 밀려난 값을 담는다)은 바꾸지 않고, 아래를 적용한 뒤 F1·F2와 함께 15회 교대로 측정한다.
   - Cranelift 호출 지점에서 상태 ≠ 0 블록(`emit_pool_handle_check`의 `miss_bb`)도 cold로 표시한다. 지금은 불변식 trap 블록만 cold라서 이전 세대 분기가 본 경로 사이에 놓인다.
   - 한 함수 안에서 같은 배치의 staging slot을 호출 지점마다 새로 만들지 않고 다시 쓴다. 프레임과 스택 접근 범위가 줄어든다.
   - 런타임 단어 경로의 조건을 `size == 8`에서 `Inline8` 저장 정책의 trivial 값(`size <= 8`, `align <= 8`)으로 넓히고, `size` 바이트만 복사한다. `bool`·`i32`가 일반 경로로 가지 않게 된다. 단, 위 측정에는 영향이 없다.
   - 값이 메모리를 한 번 오가는 것, 런타임의 맞바꾸기 되쓰기, `i32` 상태 비교는 포인터 ABI에 들어 있는 비용이라 남는다. 그래서 F3a만으로 C를 얼마나 되찾을지는 미리 추정하지 않고 측정으로 정한다.
   - **판정:** F1+F2+F3a 뒤 Cranelift `pool_get_set`·`pool_insert`·`pool_reuse` 가운데 `0.1.5` 대비 `> 3%`인 작업이 남고 그 잔여가 `93b15f5` 몫(C)이면 F3b로 간다. 남지 않으면 F3b를 만들지 않고 ADR-0025 Q4에 "기존 ABI 최적화로 해소"라고 기록한다.
5. [x] **F3b, trivial 1-word 레지스터 진입점 (원인 C, 2차, F3a 판정에 따름):** F3a 뒤 Cranelift `pool_get_set`이 +31.0%여서 진행했다. `set`만 추가했다. 아래 [F3 설계 원칙](#f3-설계-원칙)에 따라 Cranelift 전용 레지스터 진입점을 추가한다. LLVM은 descriptor 경로를 유지한다(LLVM 영향 +0.2%). 진입점과 선택 조건은 풀 설계와 Cranelift 설계에 적는다.
6. [x] **F4, `Pool<Msg>` LLVM 경로 분석 (원인 M):** A 수정으로 회귀가 사라져 따로 분석하지 않았다. LLVM이 만든 enum 원소의 복제·해제 호출과 폴백 시절의 크기 함수 경로를 비교해 원인을 기록하고, 필요하면 별도 계획으로 분리한다.
7. [x] **재측정과 기록:** 각 단계 뒤에 같은 호스트에서 `f31ad63` 대비 15회 교대로 측정하고, 결과를 이 계획과 새 보고서에 남긴다. Windows는 `0.1.6-w8`에서 측정한다.

### F3 설계 원칙

모든 네이티브 `Pool`은 `ValueDescriptorV1`과 공통 Pool 상태 기계를 쓴다. 범용 descriptor ABI가 기본이다. 측정된 성능 회귀를 해소하려고, 지원되는 trivial 1-word 값에 한해 레지스터로 호출하는 진입점을 둘 수 있다. 이 진입점은 별도의 저장 방식이나 소유권 체계를 도입하지 않는다.

- **같은 상태 기계:** 단어 진입점도 `Pool.new`에서 받은 descriptor로 만든 같은 `NativePool`의 `PoolStorage::Inline8` slot을 읽고 쓴다. 세대, `Retired` slot, 세대 0 무효, 소진(`RFC-0023`)은 descriptor 진입점과 같은 `Pool` 코드를 지난다. 두 진입점을 한 풀에 섞어 불러도 결과가 같아야 한다. 바뀌는 것은 호출 규약뿐이다.
- **trivial의 정의:** descriptor에 `clone_into`와 `drop_at`이 없고(`ValueDescriptorV1::trivial`, MIR `needs_rc`가 거짓), 저장 정책이 `Inline8`(`size <= 8`, `align <= 8`)인 값이다. 예: `i64`, `u64`, `f64`, `i32`, `f32`, `bool`과 좁은 정수. `str`, 리스트, 박스, 참조를 세는 값, 16바이트 `Id<T>`는 제외한다.
- **이전 값을 돌려주지 않는다:** trivial 값은 복제·해제가 없으므로, 밀려난 값을 호출자에게 돌려줘도 호출자가 할 일이 없다. 지금 호출자도 그 값을 읽지 않는다. 따라서 `set` 진입점은 slot을 제자리에서 덮어쓰고 상태만 돌려준다. 이전 값을 레지스터로 돌려주는 방식(이 문서의 이전 판)보다 반환 레지스터 하나와 읽기 하나가 적다. 이는 `0.1.5`의 `avocet_arena_set`과 같은 형태다.
- **진입점(이름과 세부는 구현 때 풀 설계에 확정):**
  - `avocet_arena_set_word_v1(arena, pool_id, raw_id, value: u64) -> i32`: 값을 레지스터로 받아 덮어쓴다. 결과는 `ARENA_OK`·`ARENA_STALE`·`ARENA_INVALID`다.
  - (추가하지 않음: 최종 측정에서 Cranelift `pool_insert`가 +2.4%) `avocet_arena_insert_word_v1(arena, value: u64, ...) -> u64`: slot 단어 `(generation << 32) | index`를 레지스터로 돌려준다. 세대 0 단어는 유효한 ID가 될 수 없으므로(`RFC-0023`) 0을 실패 신호로 쓰고, 소진과 잘못된 호출은 cold 경로에서 구분한다. 풀 식별자를 넘기는 방법은 `0.1.5`처럼 출력 포인터를 쓰는 방법과 레지스터로 두 단어를 돌려주는 방법 중 Windows x64 호출 규약까지 맞는 쪽을 고른다.
  - 조회(`get`)와 제거(`remove`)는 회귀가 측정되지 않았으므로 추가하지 않는다. 필요해지면 같은 원칙으로 측정한 뒤 추가한다.
- **선택과 검사:** Cranelift는 컴파일 시 원소 타입이 trivial일 때만 단어 진입점을 부른다. 런타임도 진입할 때 descriptor가 trivial이고 `Inline8`인지 검사하고, 아니면 `ARENA_INVALID`를 돌려준다. 호출 지점은 이것을 불변식 trap으로 바꾼다. descriptor 경로로 조용히 돌아가지 않는다.
- **범위:** LLVM과 WASM은 descriptor 진입점만 쓴다. trivial이 아닌 값은 모든 백엔드에서 descriptor 진입점만 쓴다.

## 예측 효과

커밋별 비율을 곱셈으로 분해할 수 있다는 가정(위 표에서 곱과 전체가 0~6%p 안에서 일치)에 따라, 수정이 해당 커밋 비율을 없앤다고 보고 계산했다. 예측 비율 = 15회 전체 짝 비율 ÷ 제거한 커밋 비율, 예측 시간 = `0.1.5` 중앙값 × 예측 비율, 개선 = 1 − 예측 비율 ÷ 현재 짝 비율(현재 `0.1.6` 실행 시간 대비 감소율)이다.

- **L:** 배치를 고정하면 좋은 배치와 나쁜 배치 중 하나로 정해지므로 개선 폭은 0~표의 값이다. 표는 `6d10d20`(Cranelift `pool_str_get`은 `2f62b0d` 포함)의 비율이 모두 사라진다고 본 상한이다. 확실한 효과는 이후 측정에서 배치 잡음이 줄어드는 것이다.
- **R:** 분기 제거로 `get`·`set`이 `dd67143` 이전 명령 수로 돌아가므로 해당 비율이 모두 사라진다고 본다.
- **C:** F3a는 포인터 왕복과 맞바꾸기 되쓰기를 남기므로 미리 추정하지 않는다(0~C의 값). 표의 C 열과 "F1+F2+F3 후" 열은 F3b까지 적용한 경우다. F3b의 단어 진입점은 `93b15f5` 이전 호출 형태(값은 레지스터 인자, 결과는 레지스터 상태, 이전 값 반환 없음)와 같으므로 해당 비율이 모두 사라진다고 본다.

### LLVM Release

| 작업 | `0.1.5` (ms) | 현재 (ms) | L | R | F1 후 | F1+F2 후 | 개선 (현재 대비) | 잔여 회귀 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `pool_get_set` | 372.5 | 494.5 (+32.9%) | +7.5% | +18.8% | 460.5 (+23.6%) | 387.6 (+4.0%) | **21.7%** | +4.0% (`2f62b0d` +3.7%) |
| `pool_str_get` | 801.5 | 930.3 (+16.6%) | +15.4% | — | 809.6 (+1.0%) | 809.6 (+1.0%) | 13.4% | +1.0% |
| `pool_reuse` | 816.0 | 932.6 (+14.7%) | +11.7% | — | 838.0 (+2.7%) | 838.0 (+2.7%) | 10.5% | +2.7% |
| `pool_msg` | 258.4 | 310.3 (+19.2%) | +10.8% | — | 278.1 (+7.6%) | 278.1 (+7.6%) | 9.7% | +7.6% (M, F4) |
| `list_str` | 725.1 | 821.4 (+11.4%) | +10.1% | — | 733.9 (+1.2%) | 733.9 (+1.2%) | 9.2% | +1.2% |
| `pool_insert` | 302.7 | 257.5 (-15.8%) | -0.7% | — | 256.8 (-15.2%) | 256.8 (-15.2%) | -0.7% | 없음 |

F3a·F3b는 LLVM에 적용하지 않는다. LLVM에서 F1+F2 뒤 `3%` 기준을 넘는 작업은 `pool_get_set`(+4.0%)과 `pool_msg`(+7.6%)이다.

### Cranelift Debug

| 작업 | `0.1.5` (ms) | 현재 (ms) | L | R | C | F1 후 | F1+F2 후 | F1+F2+F3b 후 | 개선 (현재 대비) | 잔여 회귀 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `pool_get_set` | 408.3 | 639.2 (+56.4%) | +10.8% | +5.9% | +32.3% | 576.0 (+41.1%) | 543.8 (+33.2%) | 410.9 (+0.6%) | **35.6%** | +0.6% |
| `pool_str_get` | 832.8 | 1155.9 (+40.0%) | +33.5% | — | — | 873.3 (+4.9%) | 873.3 (+4.9%) | 873.3 (+4.9%) | **25.1%** | +4.9% (`93b15f5` +3.9%) |
| `pool_reuse` | 807.2 | 1016.1 (+24.7%) | +11.4% | — | +8.4% | 903.6 (+11.9%) | 903.6 (+11.9%) | 833.3 (+3.2%) | **17.2%** | +3.2% |
| `pool_msg` | 262.7 | 318.6 (+20.9%) | +13.8% | — | — | 279.0 (+6.2%) | 279.0 (+6.2%) | 279.0 (+6.2%) | 12.1% | +6.2% |
| `list_str` | 781.3 | 895.0 (+11.9%) | +17.3% | — | — | 745.5 (-4.6%) | 745.5 (-4.6%) | 745.5 (-4.6%) | 14.7% | 없음 |
| `pool_insert` | 350.4 | 371.2 (+5.6%) | +5.7% | — | +9.4% | 350.1 (-0.1%) | 350.1 (-0.1%) | 319.9 (-8.7%) | **13.6%** | 없음 |

Cranelift에서 F1~F3b 뒤 `3%` 기준을 넘는 작업은 `pool_str_get`(+4.9%), `pool_reuse`(+3.2%), `pool_msg`(+6.2%)이다. `pool_str_get`이 회복된다는 예측은 `2f62b0d` 비율이 배치 효과라는 가설(H1)에 달려 있다.

### 단계별 기대치 요약

| 수정 | 대상 | LLVM 예상 개선 | Cranelift 예상 개선 | 확신도 |
| --- | --- | --- | --- | --- |
| F1 배치 고정 | 전 작업 | 0~13.4% (상한 기준 `pool_str_get` 13.4%, `pool_reuse` 10.5%, `list_str` 9.2%) | 0~25.1% (`pool_str_get` 25.1%, `list_str` 14.7%, `pool_msg` 12.1%) | 낮음~중간 (H1로 확정) |
| F2 중복 분기 제거 | `get`·`set` | `pool_get_set` 15.8% (460.5→387.6 ms) | `pool_get_set` 5.6% | 높음 |
| F3a 기존 ABI 최적화 | `set`·`insert`·`reuse` | 없음 | 0~F3b 값. 사전 추정 없음, 측정으로 F3b 필요 여부를 정함 | 낮음 |
| F3b trivial 1-word 진입점 | `set`·`insert`·`reuse` | 없음 | `pool_get_set` 24.5%, `pool_insert` 8.6%, `pool_reuse` 7.8% (F3a 효과를 포함한 합계) | 높음 |

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| H1 배치 가설 | 정렬 고정 런타임으로 `93b15f5`·`6d10d20` 15회 교대 비교 | `6d10d20` 차이 `±3%` 안 | 부정: 15회 교대 +6.2~14.6% |
| F2 의미 보존 | `cargo test --locked -p avocet-rt` (`Retired`·세대 0 테스트), `storage_matrix_e2e`, `verify-map-asan.py` | 전체 통과, ASAN·LSan 0건 | 통과. rfc0023 테스트에 위조한 세대 0 ID의 `get_mut`·`set`·`remove`를 추가했다. |
| F3a 판정 | F1+F2+F3a 뒤 `measure_release_pair.py` 15회 교대 (Cranelift) | `pool_get_set`·`pool_insert`·`pool_reuse` `+3%` 이하면 F3b 생략, 초과하면 F3b | 9회: `pool_get_set` +31.0%, `pool_insert` +9.3%, `pool_reuse` +0.1% → F3b |
| F3 일치 | `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked --workspace`, `storage_matrix_e2e`(trivial 원소 풀의 JIT·Debug·Release 일치), `verify-map-asan.py` | 전체 통과, ASAN·LSan 0건 | 통과: 996개 통과·실패 0, ASAN·LSan 오류 0·누수 0 |
| F3b 상태 기계 공유 | 한 풀에 단어·descriptor 진입점을 섞어 부르는 런타임 단위 테스트(세대, `Retired`, 세대 0, 소진), trivial이 아닌 descriptor로 단어 진입점을 부르면 `ARENA_INVALID` | 전체 통과 | 통과 (`word_set_*` 단위 테스트) |
| 성능 | `measure_release_pair.py` `f31ad63` 대비 15회 교대 | 회귀 작업이 `+3%` 이하. 초과하면 원인과 후속 작업 기록 | LLVM은 모두 기준 안. Cranelift `pool_get_set` +5.4%, `pool_str_get` +9.0%가 남아 원인과 후속 작업을 기록했다([보고서](../../reports/benchmarks/0.1.6-hotfix-value-storage-linux.md)). |
| 문서 | `python tools/check-docs.py` | 0건 | 이 hotfix의 문서 0건 |

## 위험과 복구

- **F1:** 함수 정렬은 런타임 크기를 늘린다(함수당 최대 63바이트). 정렬로 고정된 배치가 나쁜 쪽일 수 있으므로 정렬 값을 바꿔 가며 측정한다. 되돌리기는 빌드 플래그 제거로 끝난다.
- **F2:** `Retired` slot이 값을 가지는 경로가 생기면 세대 0 ID가 그 값을 읽는다. 불변식을 `debug_assert`와 단위 테스트로 고정하고, 새로 slot을 퇴역시키는 경로는 값을 먼저 꺼내야 한다.
- **F3a:** 서명과 계약을 바꾸지 않으므로 ABI 위험은 없다. 단어 경로 조건을 `size <= 8`로 넓히면 `size` 바이트만 복사해야 한다. 8바이트를 쓰면 staging slot 밖을 쓰므로 ASAN과 canary(`AVOCET_STRICT_ALLOC_AUDIT`)로 확인한다.
- **F3b:** 런타임 ABI가 늘어나므로 생성 코드와 런타임의 버전이 맞아야 한다([RFC-0025 Compatibility](../../rfcs/0025-unified-value-storage-and-release.md#compatibility)). 단어 경로의 선택 조건이 틀리면 해제가 필요한 값을 단어로 옮겨 누수나 이중 해제가 날 수 있다. 런타임이 trivial이 아닌 descriptor를 `ARENA_INVALID`로 거부하므로 선택 오류는 조용한 손상이 아니라 trap으로 드러난다. 엄격 할당 감사와 ASAN으로도 확인한다. 실패하면 Cranelift가 기존 descriptor 경로를 쓰도록 되돌린다.

## 결과

측정과 원인 실험의 상세는 [hotfix 측정 보고서](../../reports/benchmarks/0.1.6-hotfix-value-storage-linux.md)에 있다.

### 원인 판정의 변경

- **L(배치) 부정:** H1에서 `93b15f5`·`6d10d20` 런타임을 모두 함수 64바이트 정렬로 빌드해도 `6d10d20`이 +6.2~14.6% 느렸다. 실제 원인은 A(런타임 감사 분기와 `replace` 프레임)였다. 원인 표 L 행의 "`6d10d20`은 기계어가 같다"는 판단은 반복문이 부르는 풀 함수만 비교한 결과였고, 할당·해제 함수를 빠뜨렸다.
- **`2f62b0d` Cranelift `pool_str_get`도 배치가 아니었다:** 원인 D(상자 해제의 지연 해제 목록 경유)다.

### 적용한 수정

| ID | 수정 | 위치 |
| --- | --- | --- |
| A | 감사 범위가 열려 있는지 원자 계수기(`OPEN_AUDIT_SCOPES`)로 먼저 보고, 열려 있을 때만 `#[cold]` 감사 함수를 부른다. `avocet_free`는 감사도 외부 할당도 없으면 바로 해제한다. | [`alloc.rs`](../../../runtime/avocet-rt/src/alloc.rs) |
| A | `avocet_arena_replace_owned_v1`의 일반 경로를 `#[inline(never)]` 함수로 분리해 단어 경로에 프레임이 없다. | [`arena.rs`](../../../runtime/avocet-rt/src/arena.rs) |
| R (F2) | `get`·`get_mut`·`contains`·`remove`의 `generation == 0` 검사를 빼고, `Retired` slot의 값이 `None`인 불변식을 `debug_assert`와 테스트로 고정했다. | [`arena.rs`](../../../runtime/avocet-rt/src/arena.rs) |
| C (F3a) | ID를 `isplit`으로 나누고, ID 검사는 상태가 0이 아닐 때만 cold 블록으로 가며 합류 블록 매개변수를 없앴다. COW 복사 경로 전체(성공·실패)를 cold로 두고, 실패는 합류 없이 트랩으로 반환하며, 이전 객체를 놓은 뒤 복사본을 읽는다. | [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/calls.rs), [`jit_cow.rs`](../../../crates/avocet-codegen-cranelift/src/support/cow.rs) |
| C (F3b) | `avocet_arena_set_word_v1(arena, pool_id, raw_id, value: u64) -> i32`. 풀을 만들 때 descriptor에서 구한 `word_size`(1·2·4·8, 아니면 0) 한 바이트만 검사하고 slot을 덮어쓴다. Cranelift는 trivial 원소(`i64`·`u64`·`f64`·`i32`·`u32`·`f32`·`i16`·`u16`·`i8`·`u8`·`bool`)의 `Pool.set`에서만 부르고 `ARENA_INVALID`만 트랩으로 보낸다. | [`arena.rs`](../../../runtime/avocet-rt/src/arena.rs), [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/calls.rs), [풀 설계](../../design/memory/pool-and-handle.md#performance-considerations) |
| D | 해제가 진행 중이 아니면 카운트가 다한 객체를 목록에 넣지 않고 바로 스캔·해제한 뒤 스캐너가 넣은 자식을 반복문으로 해제한다. 목록은 나중에 넣은 것을 먼저 꺼내므로 순서·스택 깊이·통계가 같다. LLVM의 같은 해제에도 적용된다. | [`deferred.rs`](../../../runtime/avocet-rt/src/deferred.rs), [지연 해제 설계](../../design/memory/deferred-drop.md) |

ADR-0025 Q4의 결과는 [ADR](../../adr/0025-unified-value-storage-and-release.md#consequences)에 기록했다.

### 측정 (`0.1.5` 대비 15회 교대 짝 비교)

| 작업 | LLVM Release (계획 시 → 수정 후) | Cranelift Debug (계획 시 → 수정 후) |
| --- | ---: | ---: |
| `pool_get_set` | +32.9% → **+2.3%** | +56.4% → **+5.4%** |
| `pool_str_get` | +16.6% → -12.7% | +40.0% → **+9.0%** |
| `pool_reuse` | +14.7% → -14.6% | +24.7% → -1.9% |
| `pool_msg` | +19.2% → -10.7% | +20.9% → -5.6% |
| `list_str` | +11.4% → -11.3% | +11.9% → -12.6% |
| `pool_insert` | -15.8% → -19.2% | +5.6% → +2.4% |
| `closure_call`·`closure_make`·`closure_make_str` | -32.3%·-24.4%·-17.3% → -32.6%·-40.5%·-34.8% | -19.3%·-22.2%·-10.1% → -17.4%·-34.2%·-24.4% |

예측과 비교하면 LLVM `pool_get_set`은 예측(+4.0%)보다 좋았다. 예측에서 남는다고 본 `pool_msg`(+7.6%)와 Cranelift `pool_reuse`(+3.2%)도 A·D 수정으로 기준 안에 들어왔다. Cranelift `pool_str_get`은 예측(+4.9%)보다 나빴다. 예측은 L이 맞다는 가정에 기댔는데 L이 부정되었다.

### 남은 회귀와 후속 작업

- **Cranelift `pool_get_set` +5.4%:** `Pool.set` 반복문이 남았다. i7-9700KF는 JCC erratum의 영향을 받고 Cranelift는 반복문을 정렬하지 않는다. 그래서 같은 프로그램이 함수 위치만 바뀌어도 `0.1.5` 0.26~0.33초, 수정 후 0.30~0.38초로 움직인다. 잔여분은 이 범위 안이다. 기계어가 더 짧은 두 변경(COW 복사 함수 분리, null 분기 cold)은 측정 이득이 없어 넣지 않았다.
- **Cranelift `pool_str_get` +9.0%:** 지연 해제 함수의 프레임·스레드 로컬 표시와 `clone_into` 간접 호출이 `0.1.5`의 전용 해제 함수보다 길다. 구성 요소별로 나눠 측정하지는 않았다.
- **발견한 기존 결함:** `avocet_drop_deferred`가 고정(pinned) 객체를 검사하지 않는다. 이 hotfix와 무관하며 [기술 부채](../../roadmap/technical-debt.md)에 기록했다.
- Cranelift 잔여 두 건, 측정의 배치 민감도와 Windows 측정(`0.1.6-w8`)은 [기술 부채](../../roadmap/technical-debt.md)의 성능 항목으로 넘긴다.

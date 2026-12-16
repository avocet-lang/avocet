# Avocet LLVM Lowering 보완 및 Cranelift Fallback 제거 계획

> **보관 문서.** 작성 당시의 기록이며 더 이상 고치지 않는다. 현행 문서: [LLVM Release 설계](../../design/codegen/llvm.md)

- **문서 상태:** 구현 제안 (미완료)
- **작성일:** 2026-12-13
- **권장 저장 위치:** `docs/llvm-lowering-completion-plan.md`
- **대상:** 호스트 CPU 네이티브 Release 백엔드 (MIR → MLIR → LLVM → native executable/object)
- **관련 구현:** `avocet-mir`, `avocet-codegen-mlir`, `avocet-codegen-cranelift`, `avocet-cli`, 공통 레이아웃 및 런타임

## 1. 목적

현재 `avocet build --release`는 LLVM으로 실행 파일을 생성하지 못하면 Cranelift로 전환한다. 이는 실행 가능성을 유지하지만, LLVM 미지원 기능과 코드 생성 오류를 정상 빌드 결과로 숨길 수 있으며 Release 모드의 성능 목표와 실제 백엔드가 불일치하는 문제가 있다.

본 계획의 목표는 다음과 같다.

- [ ] `buf.push`, `sift_down`, `bump_node`에 필요한 LLVM lowering을 완성한다.
- [ ] Cranelift에서 지원하는 **명세상 호스트 네이티브 실행 기능**을 LLVM Release에서도 동일하게 실행할 수 있도록 보완한다.
- [ ] MVS(Mutable Value Semantics), Copy-on-Write(COW), Perceus 참조 카운팅, FBIP(Functional But In-Place)를 보존한다.
- [ ] 공통 메모리 레이아웃 및 함수 ABI를 사용하여 백엔드 간 표현 불일치를 제거한다.
- [ ] Release 빌드의 자동 Cranelift fallback을 제거하고 LLVM 실패를 명시적인 빌드 오류로 보고한다.
- [ ] 정확성, 메모리 안전성, 성능을 독립적으로 검증한다.

Cranelift 백엔드 자체를 제거하는 것은 목표가 아니다. Debug/AOT/JIT 등 기존 Cranelift 실행 경로는 유지한다. WASM, GPU, SPIR-V 자체의 기능 완성은 별도 작업으로 하되, 공통 MIR 및 런타임 변경으로 기존 경로가 퇴행하지 않아야 한다. 명세상 아직 미지원인 기능을 새로 구현하는 것도 별도 범위로 관리한다.

## 2. 현재 상태와 문제 분석

### 2.1 Release 실행 경로

```text
Avocet source → HIR → MIR
                       ├─ Debug / JIT → Cranelift
                       └─ Release → MLIR → LLVM IR → LLVM toolchain → native binary
                                      │
                                      └─ 현재: 실패 시 Cranelift fallback
```

공개 저장소의 `native_release.rs`에서 `prepare_native_release()`는 타입과 함수 매개변수, 연산을 검사한다. `check_ops()`는 실행 가능한 연산을 제한하며, `llvm_lower.rs`에는 일부 리스트·복합 표현에 대한 IR 방출 코드가 이미 있다. 따라서 단순히 지원 목록을 확대하는 것이 아니라, 기존 lowering의 실행 가능성 및 ABI·ownership 정합성을 검증하고 누락 부분을 구현해야 한다.

### 2.2 재현된 경고 및 구현 공백

| 벤치마크 | 경고 원인 | 필요한 작업 | 우선순위 |
|---|---|---|---|
| `numeric_loop` | 이전 실행에서 LLVM 도구 탐색 실패. 최신 로그에서는 LLVM 실행 성공 | 도구 탐색, 버전 및 링크 검증 | P0 |
| `parser_scan` | `buf.push` 실행 lowering 누락 | 리스트 삽입, COW 및 런타임 ABI | P1 |
| `sort_bench` | `sift_down`의 `mut [i64]` 매개변수 | 가변 참조 ABI, 리스트 갱신 및 중첩 호출 | P1 |
| `tree_update` | `bump_node`의 사용자 정의 재귀 레코드 및 optional 표현 | 레코드, optional, ownership, aggregate ABI, FBIP | P1 |

공개 코드에서는 `MutRef` 매개변수가 진입 검사에서 거부되며, 지원 타입도 일부 스칼라와 `[i64]`로 제한되어 있다. 첫 번째 실패 지점만 진단되므로 이를 해결한 뒤 추가 미지원 연산이 발견될 수 있다. 특히 `sort_bench`는 초기 리스트 구성에도 `push`를 사용한다.

### 2.3 기준 성능

아래 값은 제공된 테스트 로그의 프로세스 시작 시간 보정 후 실행 시간(ms)이다. `parser_scan`은 이전 측정값을 사용한다.

| 벤치마크 | Avocet backend | Avocet net | C -O3 net | Rust -O3 net | C 대비 성능 | C 대비 소요 시간 |
|---|---|---:|---:|---:|---:|---:|
| numeric_loop | LLVM | 44.94 | 44.58 | 42.55 | 99.2% | 1.01배 |
| sort_bench | Cranelift | 174.79 | 37.46 | 48.62 | 21.4% | 4.67배 |
| tree_update | Cranelift | 471.25 | 58.83 | 58.84 | 12.5% | 8.01배 |
| parser_scan (이전) | Cranelift | 214.86 | 16.46 | 20.62 | 7.7% | 13.05배 |

이 수치는 비교 기준일 뿐 LLVM 전환 시 기대되는 개선율을 의미하지 않는다. 서로 다른 실행 시점 및 병렬 테스트의 영향을 배제하지 못했으므로 정식 성능 기준선은 동일 환경에서 다시 측정한다.

## 3. 구현 원칙

1. **공통 MIR 의미 보존:** LLVM이 독자적으로 값 의미론이나 참조 카운팅 정책을 재정의하지 않는다.
2. **공통 레이아웃 사용:** 크기, 정렬, 필드 오프셋, stride, 태그/payload, 참조 필드 정보는 공통 레이아웃에서 얻는다. 포인터 크기나 객체 헤더를 백엔드에서 임의로 가정하지 않는다.
3. **공통 런타임 재사용:** 검증된 리스트, 객체, 참조 카운팅, 할당·재사용 루틴을 우선 사용한다. LLVM 전용 최적화 경로는 의미가 동일할 때만 추가한다.
4. **실행 lowering과 분석 IR 구별:** LLVM 텍스트를 출력할 수 있다는 사실만으로 해당 기능이 지원되었다고 판단하지 않는다. 검증·컴파일·링크·실행까지 통과해야 한다.
5. **Fail closed:** 알 수 없는 타입, 연산, ABI는 오류로 처리한다. 미지원 연산을 무시하거나 0, null, no-op으로 대체하지 않는다.
6. **정확성 우선:** 경계 검사, 계약, overflow 처리, 소유권 검증을 성능을 위해 임의로 생략하지 않는다.
7. **일반화된 구현:** 벤치마크 함수명, 체크섬, 고정 반복 횟수에 특화된 분기 및 테스트 약화를 금지한다.

## 4. 단계별 구현 계획

### L0. 기능 조사 및 엄격한 LLVM 검증 기반 (P0)

- [ ] 로컬 HEAD를 기록하고 기존 마일스톤 및 레이아웃 작업과의 중복/의존성을 확인한다.
- [ ] Cranelift에서 실행 가능한 MIR 타입·연산·builtin·함수 호출 형태를 목록화한다.
- [ ] 각 항목에 대해 MLIR 변환, 실행 LLVM lowering, 런타임 심볼, ABI, 검증 테스트를 연결한 지원 매트릭스를 작성한다.
- [ ] `prepare_native_release()` 및 `check_ops()`의 제한을 목록화하고 지원 실패 원인을 타입/연산/ABI/도구/링크/검증 오류로 구분한다.
- [ ] LLVM만 사용하도록 강제하는 내부 테스트 경로를 먼저 도입한다. CLI 옵션을 노출하는 경우 `--require-llvm` 등의 이름은 기존 CLI와 충돌 여부를 검토한 뒤 결정한다.
- [ ] LLVM 도구가 설치된 CI에서 `numeric_loop`가 실제 LLVM으로 실행되는지 검증한다.
- [ ] LLVM 도구 부재·잘못된 경로·호환되지 않는 버전·링크 실패를 구분해 보고한다.

**완료 기준:** 각 실패 원인이 재현 가능하고, LLVM 전용 테스트에서는 fallback으로 통과할 수 없다. LLVM 검증 환경에서 도구가 없으면 테스트를 조용히 건너뛰지 않고 실패한다.

### L1. 공통 메모리 레이아웃 및 네이티브 ABI 정합성 (P0)

- [ ] HIR/MIR 타입에서 공통 레이아웃을 조회하고 MLIR/LLVM 표현으로 변환하는 단일 경로를 정의한다.
- [ ] 타입별 `size`, `align`, 필드 offset, 리스트 stride, optional tag/payload, heap reference 및 drop 정보를 일관되게 전달한다.
- [ ] LLVM `target triple`과 data layout, 런타임의 실제 표현 및 alignment가 일치하는지 검증한다.
- [ ] 다중 워드 값(예: ID), 중첩 optional 및 레코드의 메모리 표현과 함수 경계 표현을 구별한다. 기존 `i128` 및 두 워드 pack/unpack 경로를 조사하고 필요한 경우 공통 ABI로 이관한다.
- [ ] 직접 반환, 다중 워드 반환, 간접 반환 등 필요한 ABI를 설계하고 호출자·피호출자·외부 런타임 선언에 동일하게 적용한다. 플랫폼 C ABI와 Avocet 내부 ABI를 구분한다.
- [ ] 런타임 함수 선언 및 호출의 인자 수, 타입, 크기, alignment, 반환 및 소유권 규약을 검증한다.
- [ ] 레이아웃을 이용한 `load`, `store`, GEP, 복사, 초기화가 실제 저장 크기를 벗어나지 않는지 검사한다.

**완료 기준:** 지원 대상 타입에 대해 Cranelift와 LLVM의 논리적 레이아웃 및 ABI 계약이 일치하며, 함수 경계를 왕복한 다중 워드 값이 손실되지 않는다. 지원하지 않는 레이아웃은 명시적으로 실패한다.

### L2. 리스트 및 `push` 실행 lowering (P1)

**대상:** `parser_scan`, `sort_bench`.

- [ ] MIR에서 리스트 `push`에 해당하는 builtin/연산을 식별하고 MLIR에 수신자, 원소 타입, 레이아웃, 갱신 방식 및 ownership을 보존한다.
- [ ] LLVM 실행 IR에서 기존 런타임의 리스트 생성 및 삽입 루틴과 연결한다. 공개 코드에 보이는 `avocet_list_push` 및 `avocet_list_push_bytes`는 기존 호출 경로의 예이며, 실제 최신 런타임 ABI를 확인하여 사용한다.
- [ ] `len`, `capacity`, `buffer`, `stride`를 공통 레이아웃과 일치시키고, 버퍼 확장 및 비확장 경로 모두를 검증한다.
- [ ] COW로 리스트 핸들이 교체되는 경우 수신자 저장 위치에 새 값을 반영한다. 원래 리스트를 공유하는 값은 변경하지 않는다.
- [ ] 용량 증가·크기 곱셈 overflow, 할당 실패 및 경계 오류를 기존 언어/런타임 규약대로 처리한다.
- [ ] 원소 삽입·교체 시 이동/복사 및 참조 카운트 증감의 책임을 명시한다. MIR과 런타임의 이중 `dup/drop`을 방지한다.
- [ ] `[i64]`부터 구현하고 레이아웃 기반 경로를 통해 기타 스칼라, 문자열, 다중 워드 값, 레코드 및 중첩 리스트로 확장한다.
- [ ] 리스트 생성, 읽기, 쓰기, 길이 조회 및 현재 지원하는 나머지 리스트 builtin에 대해서도 같은 규약을 적용한다.

```text
push(receiver_place, value):
    receiver = load receiver_place
    unique = ensure_unique(receiver)   # MIR/런타임 계약에 따라 수행
    grow_and_append(unique, value, element_layout)
    write_back(receiver_place, updated_handle_if_needed)
```

위 의사 코드는 의미적 순서이며 실제 런타임 API 및 COW 삽입 위치는 기존 ownership 계약에 따라 결정한다.

**회귀 테스트:** 빈 리스트, 용량 경계 전후, 150,000회 연속 삽입, 전체 원소 보존, 공유 리스트의 독립 갱신, 함수 안에서의 push, 다중 워드 및 참조 원소, 정상·오류 경계 검사.

**완료 기준:** `parser_scan`의 LLVM 실행에서 체크섬 `3752465280`이 일치한다. 추가 미지원 연산으로 실패하면 해당 연산까지 해결해야 하며 fallback은 허용하지 않는다.

### L3. 가변 매개변수(`MutRef`) 및 함수 호출 ABI (P1)

**대상:** `sift_down`, `heapsort` 및 일반적인 `mut` 매개변수.

- [ ] MIR의 매개변수 소유권을 LLVM 함수 선언과 호출에서 보존한다. `MutRef`의 실제 표현은 공통 ABI에 따라 정의한다.
- [ ] 가변 인자의 저장 위치(place), 간접 전달 또는 write-back 규약을 정의한다. 단순한 객체 포인터 전달만으로 COW 후 변경된 핸들의 반영을 가정하지 않는다.
- [ ] 호출 시 독점 접근 및 필요한 COW를 적용하고, 피호출자에서 변경된 원소·필드·핸들이 호출자의 가변 값에 반영되는지 검증한다.
- [ ] `heapsort → sift_down`과 같은 재전달 및 중첩 가변 호출, 반환 후 cleanup을 지원한다.
- [ ] 읽기 전용·값 전달·가변 전달의 규약을 구분하고 참조 수명과 소유권 이전을 일치시킨다.
- [ ] `noalias`, `readonly`, `nocapture` 등 LLVM 속성은 실제 접근 범위와 호출 ABI에서 안전성이 증명된 경우에만 부여한다. MVS라는 이유만으로 모든 내부 포인터에 적용하지 않는다.
- [ ] 가변 매개변수에 대한 사전 거부 조건은 실제 구현 및 테스트가 확보된 타입부터 단계적으로 제거한다.

**회귀 테스트:** 원소 교환, 가변 인자 push 및 재할당, 중첩 가변 호출, 공유값 COW, 복수 인자 alias 규칙, 함수 반환 후 호출자 변경 확인, scalar 및 aggregate 가변 매개변수.

**완료 기준:** `sort_bench`의 전체 프로그램이 LLVM으로 빌드·실행되어 체크섬 `3218632609`를 반환하며, 가변 리스트 공유 시 다른 값이 손상되지 않는다.

### L4. 레코드, optional, 재귀적 자료형 및 aggregate ABI (P1)

**대상:** `bump_node` 및 `TreeNode`.

- [ ] 사용자 정의 레코드의 생성, 필드 읽기·쓰기, 값 복사 및 전달을 구현한다.
- [ ] 필드 offset과 정렬은 공통 레이아웃에서 결정한다. boxed/inline 표현은 기존 설계를 따르며 재귀 타입을 무한 크기의 inline 구조체로 만들지 않는다.
- [ ] optional의 `none`, `some`, 태그 검사, payload 추출, 중첩 표현 및 필요한 match 분기를 구현한다. 초기화되지 않은 payload는 읽거나 drop하지 않는다.
- [ ] 레코드 및 optional의 함수 인자, 반환, 지역변수, 임시값, 분기 합류(phi 또는 대응 표현)를 구현한다.
- [ ] 레코드의 참조 필드 복사 및 소유권 이전 시 적절한 retain/release가 이루어지는지 검증한다.
- [ ] 레코드 리스트와 중첩 레코드 등 조합된 표현에도 동일한 레이아웃과 호출 규약을 적용한다.
- [ ] 레코드 패턴 매칭 및 현재 네이티브에서 지원되는 enum/variant 표현을 후속 지원 매트릭스와 연계한다.

**회귀 테스트:** 빈/중첩 optional, 재귀 레코드 생성, 양쪽 자식 노드 보존, 레코드 반환, 레코드 안의 리스트, 리스트 안의 레코드, 16바이트 값 및 혼합 크기 필드의 왕복.

**완료 기준:** FBIP 최적화 적용 여부와 관계없이 `tree_update`를 LLVM으로 실행하여 체크섬 `199999997`을 반환하고, 자식 노드와 공유 원본의 내용이 유지된다.

### L5. Perceus, FBIP 및 메모리 안전성 (P1)

L2~L4 구현에서 ownership의 기본 정확성을 함께 확보하고, 이 단계에서는 모든 경로의 정합성과 제자리 재사용을 완성한다.

- [ ] MIR의 `dup`, `drop`, COW/uniqueness 및 재사용 관련 연산을 빠짐없이 lowering한다.
- [ ] 이동, 빌림, 복사, 반환, 분기, 루프, 조기 반환, 정상 cleanup 경로에서 참조 카운팅 책임을 검증한다.
- [ ] 재사용 토큰, `drop_reuse`, `alloc_at` 또는 현행 MIR의 대응 연산을 기존 Perceus 규약대로 연결한다.
- [ ] 독점 소유 객체는 가능한 경우 기존 저장 공간을 재사용한다. 공유 중인 객체는 값 의미론을 유지하도록 복제하거나 새 객체를 생성한다.
- [ ] 재사용 시 보존 필드와 교체 필드의 ownership 이전 순서를 검증한다. use-after-free, double free, 참조 카운트 누락을 방지한다.
- [ ] `bump_node`의 hot loop에서 할당·해제·복사·retain/release 횟수를 계측하고, 독점 재사용이 가능한 경우 반복당 불필요한 객체 할당이 발생하지 않도록 한다.
- [ ] 정상 종료에서 엄격한 allocation audit를 수행한다. 런타임에서 명시적으로 관리하는 영구 객체가 있다면 근거와 수명을 별도로 기록한다.

**회귀 테스트:** `let b = a` 이후 `a` 변경, 자기 참조 형태의 값 갱신, 중첩 구조 공유, 공유/독점 양쪽 재사용 경로, 루프·분기·반환의 cleanup, 재귀 구조 drop, 다중 워드 값 리스트의 RC 처리.

**완료 기준:** native LLVM에서도 MVS와 Cranelift 의미 동등성을 유지하고 allocation audit를 통과한다. 독점 노드의 FBIP 경로에서 불필요한 반복 할당이 없음을 계측으로 입증한다. 단순히 체크섬이 맞는 것만으로 완료 처리하지 않는다.

### L6. 전체 네이티브 기능 지원 확대 (P1)

세 벤치마크의 성공은 전체 fallback 제거를 위한 필요조건이지 충분조건이 아니다. L0 매트릭스를 기준으로 누락 항목을 모두 처리한다.

| 기능군 | 조사 및 구현 범위 |
|---|---|
| 스칼라 | 지원되는 정수/부동소수점/불리언/ID, 캐스트, 비교, overflow 및 signed division/remainder 의미 |
| 제어 흐름 | 분기, 루프, 조기 반환, 계약, bounds check, trap, cleanup |
| 복합 값 | 일반 리스트, 문자열, 레코드, optional, enum, tuple, map 등 현행 네이티브 지원 범위 |
| 함수 | 소유권별 호출 ABI, 모듈/패키지 호출, 제네릭의 현행 구체화 경로, closure와 간접 호출 |
| 런타임 | 문자열, 컬렉션, I/O, 표준 라이브러리 builtin 및 기존 native 런타임 연결 |
| 동시성/외부 연동 | 현행 지원되는 task/async, C/Python FFI, pinning, 텐서 및 호스트 HAL 연동 |
| 빌드 산출물 | executable, object, 라이브러리/링크 경로 등 명세에 정의된 네이티브 산출물 |

- [ ] 각 기능이 실제 현재 네이티브 지원 범위인지 확인하고 범위 밖 항목을 명시한다.
- [ ] `supported_ty`의 제한을 검증된 레이아웃/ABI 지원 판정으로 대체한다.
- [ ] `check_ops`와 실제 emitter 지원 여부가 어긋나지 않도록 검증을 통합하거나 일관성 테스트를 추가한다.
- [ ] `FuncCall`의 인자 수 및 타입, 반환 타입, 호출 규약을 엄격하게 검증한다.
- [ ] 도달 가능한 함수뿐 아니라 실제 방출하는 모든 함수의 지원 여부를 검증한다. 미사용 함수 제거를 적용한다면 export 및 간접 호출의 도달 가능성을 보존한다.
- [ ] 표준 라이브러리와 기존 네이티브 회귀 테스트를 엄격한 LLVM 모드로 실행하고 차이를 수정한다.

**완료 기준:** 합의된 네이티브 지원 매트릭스의 모든 항목에 대해 실행 LLVM lowering과 회귀 테스트가 확보된다. 의도적으로 미지원인 기능은 명세 및 진단에 명확히 표시된다.

### L7. LLVM 성능 최적화 (P2, 정확성 확보 후)

| 벤치마크 | 집중 조사 항목 |
|---|---|
| numeric_loop | 기존 최적화 성능 유지, 루프 및 정수 연산 코드 생성 |
| parser_scan | `is_digit` 인라이닝, 경계 검사, 리스트 읽기 및 반복 런타임 호출 |
| sort_bench | `sift_down` 인라이닝, 중복 경계 검사, COW 검사 위치, 원소 교환 |
| tree_update | FBIP 재사용, RC 제거, 필드 접근, 객체 할당 및 함수 호출 |

- [ ] 프로파일링으로 hot path를 확인하고 할당·RC·bounds check·runtime call 횟수를 비교한다.
- [ ] 안전성이 증명되는 경우 직접 메모리 접근, 루프 불변식 이동, bounds check 제거, 불필요한 RC/COW 제거를 적용한다.
- [ ] LLVM이 최적화할 수 있도록 실제 호출 및 메모리 효과를 올바르게 표현한다. 런타임 호출의 LTO 또는 인라이닝 가능성은 ABI·빌드 비용과 함께 검토한다.
- [ ] `-O3` 적용 위치를 확인한다. `llc -O3`의 코드 생성 최적화만으로 `clang -O3`의 IR 최적화 파이프라인과 동등하다고 가정하지 않는다. 필요한 경우 `opt` 등 검증된 IR 최적화 단계를 사용한다.
- [ ] `llvm.assume`, overflow/alias 속성 등은 계약과 증명이 성립하는 경우에만 사용한다.
- [ ] LLVM/Cranelift/C/Rust의 동일 알고리즘, 입력 크기, 데이터 타입 및 결과 의미를 비교한다.

**완료 기준:** 재현 가능한 성능 리포트 및 프로파일링 근거를 작성하고 성능 회귀를 해결한다. 성능 수치 미달을 숨기기 위한 fallback이나 테스트 변경을 금지한다.

### L8. Release 자동 fallback 제거 및 정책 전환 (P0, 최종 단계)

기능 구현 중에는 엄격한 LLVM 테스트를 먼저 적용하고 기존 사용자 경로 변경은 마지막에 시행한다. 최종 정책은 다음과 같이 제안한다.

| 상황 | 최종 동작 |
|---|---|
| `avocet build --release` 및 LLVM 컴파일 성공 | LLVM 네이티브 산출물 생성 |
| LLVM 도구 부재/호환 실패 | 비정상 종료 및 설치/설정 진단 |
| LLVM 미지원 타입/연산 | 비정상 종료 및 해당 함수·연산·타입 진단 |
| IR 검증·컴파일·링크 실패 | 비정상 종료 및 원인 진단 |
| 기존 Debug/Cranelift 경로 | 기존 방식 유지 |

- [ ] CLI의 Release 빌드에서 자동 Cranelift fallback 분기 및 관련 경고를 제거한다.
- [ ] 모든 호스트 Release 산출물 경로가 같은 정책을 사용하는지 확인한다.
- [ ] 오류 시 새 실행 파일을 생성하거나 성공으로 보고하지 않는다. 기존 산출물이 남아 있을 때 새 빌드 결과로 오인되지 않도록 명확한 진단 및 원자적 산출물 생성을 검토한다.
- [ ] LLVM 부재 진단에는 실제 탐색한 도구 및 설정 방법을 제공한다.
- [ ] 기존 fallback을 의도적으로 검증하던 테스트는 삭제만 하지 말고 LLVM 실패 시 nonzero exit와 정확한 진단을 확인하는 테스트로 전환한다.
- [ ] README, 언어 명세, CLI 도움말, 설치 문서, CHANGELOG, 릴리스 노트에서 정책 변경을 일치시킨다.

**완료 기준:** Release 성공은 실제 LLVM 산출물이 생성된 경우에만 가능하다. 실패 시 자동으로 Cranelift를 실행하는 경로가 남아 있지 않다. Debug/Cranelift는 별개의 정상 실행 경로로 계속 동작한다.

## 5. 작업 순서 및 의존성

```text
L0 지원 매트릭스 / strict LLVM test
 └─ L1 공통 레이아웃 및 ABI
     ├─ L2 리스트 push ── parser_scan
     │    └─ L3 MutRef ── sort_bench
     └─ L4 aggregate ── tree_update
          └─ L5 Perceus / FBIP / allocation audit

L2~L5 → L6 전체 네이티브 지원 → L8 fallback 제거
           └─ L7 성능 최적화 (정확성 확보된 기능부터 병행)
```

L5의 기본 RC/COW 의미 보존은 L2~L4의 선행 조건이다. 단계 번호는 완료 검증 순서를 나타내며 모든 구현이 직렬로 진행되어야 한다는 뜻은 아니다. L8 전환 전에 L7의 합의된 성능 게이트도 검토한다.

기존 주차별 개발 계획의 번호를 임의로 변경하지 않는다. 로컬 마일스톤과 비교하여 각 작업을 기존 항목에 배치하고 필요한 경우에만 별도 보완 주차를 추가한다.

## 6. 테스트 및 CI 계획

### 6.1 테스트 분리

| 테스트 종류 | 검증 내용 | 실행 정책 |
|---|---|---|
| Layout/ABI unit test | 크기, alignment, offset, stride, 호출 규약 | 일반 CI, 병렬 |
| LLVM lowering test | 각 MIR/MLIR 연산의 IR 및 오류 처리 | 일반 CI, 병렬 |
| LLVM executable test | 실제 LLVM 컴파일·링크·실행 | LLVM 필수 CI, 병렬 |
| Backend parity test | LLVM과 Cranelift의 결과 및 계약 의미 일치 | LLVM 필수 CI, 병렬 |
| Memory audit | leak, RC, COW, FBIP 및 cleanup | 별도 계측 또는 CI |
| Performance benchmark | 실행 시간 및 할당·RC 비용 | 전용 job, 순차 실행 |
| Regression suite | 기존 native, WASM, GPU 관련 회귀 | 기존 CI 정책 유지 |

일반 정확성 테스트는 프로그램을 한 번 실행하고, 성능 테스트는 5회 이상 실행한 중앙값을 측정한다. 벤치마크별로 테스트를 분리하되, 단일 테스트가 30초 이상 걸리는 경우 컴파일/실행/초기화 비용을 계측하고 테스트 설계를 개선한다. 단순히 반복 횟수를 줄여 기존 대규모 회귀 검증을 없애지 않는다. 성능 측정은 CI의 정확성 테스트 타임아웃 정책과 분리한다.

### 6.2 필수 LLVM 벤치마크 통과 기준

| 벤치마크 | 기대 체크섬 | 필수 백엔드 | fallback |
|---|---:|---|---|
| numeric_loop | 2399999909 | LLVM | 금지 |
| sort_bench | 3218632609 | LLVM | 금지 |
| tree_update | 199999997 | LLVM | 금지 |
| parser_scan | 3752465280 | LLVM | 금지 |

다음은 현행 로그 형식을 이용한 과도기 테스트 예시이다. 최종적으로는 문자열 검색보다 구조화된 빌드 결과 또는 backend 식별자를 검증하는 방식을 권장한다.

```rust
assert!(build.status.success(), "LLVM build failed: {build:?}");
let stdout = String::from_utf8_lossy(&build.stdout);
let stderr = String::from_utf8_lossy(&build.stderr);
assert!(stdout.contains("[LLVM -O3:"), "{stdout}\n{stderr}");
assert!(!stdout.contains("[Cranelift fallback]"));
assert!(!stderr.contains("falling back to Cranelift"));
```

이후 산출물을 실제 실행해 기대값과 일치하는지 검사한다. LLVM 전용 테스트를 단순히 `--release` 성공 여부나 IR 출력 여부로 대체하지 않는다.

### 6.3 오류·메모리 회귀 테스트

- [ ] LLVM 미설치 환경에서 Release가 실패하고 Debug는 정상 동작한다.
- [ ] 미지원 연산, 잘못된 LLVM IR, 컴파일 및 링크 오류가 각각 명확히 진단된다.
- [ ] LLVM 도구가 있는 환경에서 모든 기존 정상 native 프로그램의 결과와 exit status가 Cranelift와 일치한다.
- [ ] 경계 초과, 계약 위반, 정수 예외 등 오류 경로의 의미가 일치한다.
- [ ] 리스트/레코드/optional/다중 워드 ABI와 COW 검증이 통과한다.
- [ ] 기존 strict allocation audit 및 가능한 플랫폼의 sanitizer/메모리 검증을 통과한다.
- [ ] 기존 WASM heap 및 component aggregate round-trip 회귀 테스트가 통과한다.

### 6.4 검증 명령 예시

```bash
# LLVM 도구 확인
clang --version
llc --version

# LLVM 백엔드 회귀 테스트
cargo test -p avocet-codegen-mlir

# CPU 벤치마크를 순차 실행 (제공된 테스트 이름 기준)
cargo test -p avocet-cli parity_and_timing_against_c_o3_and_rust_o3 \
    -- --nocapture --test-threads=1

# WASM 회귀 테스트
cargo test -p avocet-cli --test wasm_cli_e2e

# 전체 회귀 테스트
cargo fmt --all -- --check
cargo nextest run --workspace --profile ci
```

현재 저장소의 테스트명, CI profile 및 LLVM 도구 탐색 정책을 확인하여 필요한 경우 명령을 조정한다. 호스트별 LLVM 필수 CI job은 Linux, Windows, macOS의 실제 지원 대상 아키텍처와 링크 환경에서 수행한다.

## 7. 성능 측정 및 목표

성능 측정은 Avocet LLVM, Avocet Cranelift, C -O3, Rust -O3를 명시적으로 선택하고 서로 다른 백엔드를 한 결과로 합산하지 않는다. 동일 장비·입력·컴파일러 버전에서 순차적으로 반복 실행하며 raw/net 시간, 중앙값 및 변동 범위를 기록한다. 기존 noop 시작 시간 보정은 근사치이므로 raw 시간도 함께 보존한다.

```text
C 대비 상대 성능(%) = C net / Avocet net × 100
LLVM 개선 배수     = Cranelift net / LLVM net
```

| 지표 | 1차 목표 | 장기 목표 |
|---|---|---|
| 4개 CPU 벤치마크 LLVM 실행률 | 100% (필수) | 유지 |
| 지원 매트릭스의 LLVM 실행률 | 100% (필수) | 신규 기능에도 유지 |
| 체크섬 및 의미 동등성 | 100% (필수) | 유지 |
| Release 자동 fallback | 0건 (필수) | 유지 |
| 메모리 누수 및 MVS 위반 | 검증 범위 내 0건 (필수) | 유지 |
| numeric_loop 상대 성능 | 현재 기준선 수준 유지 | C 수준 이상 지향 |
| sort_bench / parser_scan / tree_update | LLVM 전환 전후 차이 계측 및 병목 해소 | C/Rust와의 격차 최소화 |

일률적인 C 대비 100% 성능을 출시 필수 조건으로 설정하지 않는다. 값 의미론, 데이터 표현, 알고리즘 및 최적화 수준의 차이를 고려하여 기능별 수치 목표와 회귀 허용 범위는 안정된 기준선 측정 후 합의한다. LLVM 지원 완료가 자동으로 성능 향상을 보장하지 않으며, 성능 미달 시 원인과 후속 과제를 기록한다.

## 8. 변경 대상 파일 및 산출물

| 위치 | 변경 계획 |
|---|---|
| `crates/avocet-codegen-mlir/src/native_release.rs` | 타입/연산 capability 검사 정합성, 미지원 진단 |
| `crates/avocet-codegen-mlir/src/llvm_lower.rs` | 실행 IR, 호출 ABI, 런타임 연산 및 최적화 |
| `crates/avocet-codegen-mlir/src/`의 dialect/MIR lowering/검증 모듈 | 타입·ownership·레이아웃 메타데이터 보존 |
| `crates/avocet-mir/` 및 현행 공통 레이아웃 모듈 | 공통 의미와 레이아웃 계약 보완 (필요한 경우) |
| `runtime/` | 공통 런타임 ABI 및 allocation audit (필요한 경우) |
| `crates/avocet-codegen-cranelift/` | 비교 기준 및 공통 변경에 대한 회귀 검증 |
| `crates/avocet-cli/` | strict LLVM 검증, Release fallback 제거, 진단 |
| `tests/benchmarks/cpu/` | 기존 워크로드 및 체크섬 보존, 별도 성능 측정 |
| `crates/avocet-cli/tests/` | LLVM 실행, parity, 오류, 메모리 회귀 테스트 |
| `.github/workflows/` 및 CI 설정 | LLVM 필수 검증 및 성능 측정 분리 |
| `docs/milestone.md`, README, 명세, RFC, CHANGELOG | 실제 완료 상태 및 Release 정책 동기화 |

정확한 수정 파일은 로컬 브랜치의 구조와 기존 공통 레이아웃 작업을 조사한 후 확정한다.

## 9. 최종 완료 기준 (Definition of Done)

다음 항목을 **모두** 충족해야 자동 fallback 제거 작업을 완료 처리한다.

- [ ] 네 가지 CPU 벤치마크가 모두 실제 LLVM 백엔드로 실행되며 체크섬이 일치한다.
- [ ] `buf.push`, `sift_down`, `bump_node`뿐 아니라 합의된 네이티브 지원 매트릭스 전체가 실행 검증을 통과한다.
- [ ] LLVM IR 검증, 외부 LLVM 컴파일, 링크 및 실행이 지원 플랫폼에서 정상적으로 이루어진다.
- [ ] 공통 레이아웃/ABI의 정확성과 MVS/COW/Perceus/FBIP의 의미 보존이 검증된다.
- [ ] strict allocation audit 및 기존 전체 회귀 테스트가 통과한다.
- [ ] LLVM 미설치, 미지원 기능 및 컴파일/링크 오류에서 명시적으로 실패한다.
- [ ] Release 자동 Cranelift fallback 분기가 제거된다. Debug 및 기존 Cranelift 경로는 유지된다.
- [ ] 동일 환경의 백엔드별 성능 비교 및 병목 분석이 문서화되고 합의한 성능 게이트를 충족한다.
- [ ] 명세, 설치 문서, CLI 도움말, 마일스톤 및 CHANGELOG가 실제 동작과 일치한다.
- [ ] 단계별 구현과 테스트 결과를 커밋에 기록한다. 미해결 오류, 미실행 테스트 또는 미지원 범위를 완료로 표시하지 않는다.

## 10. 참고 자료 및 확인 범위

공개 `main` 브랜치와 사용자가 제공한 벤치마크 로그를 바탕으로 작성한 계획이다. 로컬 미커밋 코드 및 정확한 현재 HEAD는 확인되지 않았다. 공개 소스의 일부 lowering 및 다중 워드 ABI 지원은 이미 존재하므로 구현 전에 재사용 가능 여부와 실제 실행 지원을 확인한다. 본 문서는 계획서이며 소스 수정이나 테스트 실행을 완료했다는 의미가 아니다.

- [공개 README](https://github.com/doosik71/avocet/blob/main/README.md) — Release/Debug 경로 및 현재 지원 범위
- [native_release.rs](https://github.com/doosik71/avocet/blob/main/crates/avocet-codegen-mlir/src/native_release.rs) — Release 지원 제한 및 연산 검사
- [llvm_lower.rs](https://github.com/doosik71/avocet/blob/main/crates/avocet-codegen-mlir/src/llvm_lower.rs) — LLVM IR 방출 및 런타임 호출, 기존 ABI 표현
- [CPU benchmarks](https://github.com/doosik71/avocet/tree/main/tests/benchmarks/cpu) — 실제 벤치마크 소스
- [RFC-0003](https://github.com/doosik71/avocet/blob/main/docs/rfcs/0003-backend-mlir-llvm.md) — 백엔드 아키텍처
- [마일스톤](https://github.com/doosik71/avocet/blob/main/docs/milestone.md) — 기존 개발 일정

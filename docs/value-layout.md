# 공통 값 레이아웃 설계

## 구현 진행 상태 (2026-12-13)

공통 타입 layout 계산기와 generic record 필드 치환이 구현되었다. Week 78에서는 중첩 제네릭 치환, 옵션·튜플·원소 stride, 결정적 결과와 기존 64비트 word 레코드 오프셋을 HIR 단위 테스트로 고정했다. Week 79에서는 Cranelift JIT/AOT가 다중 워드 ID를 함수·레코드·옵션·리스트 경로에서 전달하고 저장하도록 이관했다. Cranelift는 ID의 두 워드를 `i128` SSA/ABI carrier에 비트 단위로 담고, 이를 수치 연산으로 취급하지 않는다. 레코드 필드는 공통 크기·오프셋에 맞는 메모리 폭으로 접근하며, 64비트 값은 기존 단일 워드 접근을 유지한다. `??` fallback은 단락 평가한다. 이 수정으로 트리 graph test의 strict audit에서 회수되던 빈 리스트 9개가 더는 생성되지 않는다. Week 80에서는 LLVM 함수 경계의 `i128` carrier를 `{ i64, i64 }` 인자·반환 aggregate로 낮추고, 리스트 생성·조회·수정과 SIMD 버퍼에 공통 원소 크기와 stride를 적용했다. LLVM IR 회귀가 이를 검사한다. 이 환경에는 `clang`, `llc`, `llvm-as`가 없어 LLVM object 생성 및 실행 검증은 아직 완료되지 않았다. Week 81에서는 WASM 함수 인자·반환 및 SSA local에서 ID를 두 `i64` lane으로 전달하고, 레코드·리스트 저장과 좁은 정수 접근을 layout 크기·stride에 연결했다. Canonical ABI 리스트 변환의 allocator 호출과 복사 대상 주소도 원소 stride를 사용한다. Optional ID niche와 boxed 다중 워드 payload도 처리한다. Node Core WASM 회귀와 Wasmtime CLI 그래프 실행이 통과했으며, 테스트 fixture의 네이티브 출력과도 일치한다. Week 82에서는 같은 중첩 그래프 fixture를 JIT strict audit, Cranelift Debug/Release, Wasmtime에서 실행해 출력 일치를 확인했다. strict audit가 multiword `StackListInit`의 heap fallback leak과 Optional ID 리스트의 상위 lane 미초기화를 드러내 수정했다. 스칼라와 그래프 측정, 논리적 ID payload 메모리 델타는 [Week 82 보고서](reports/week82-value-layout-gate.md)에 기록했다. LLVM 도구가 없어 LLVM object 실행·결과 비교는 미완료이고, graph peak-memory 측정도 남아 있으므로 Week 80 및 Week 82 동결 게이트는 보류한다.

이 문서는 Avocet 컴파일러에서 타입의 메모리 배치, 실행 중 값 표현, 함수 호출 ABI를 분리하기 위한 설계와 이행 계획을 기록한다. 현재 백엔드 다수는 값과 필드를 8바이트 단위로 배치한다. 이 가정은 스칼라에는 맞지만, 128비트 풀 ID와 향후 인라인 복합값을 레코드·튜플·리스트·함수 경계에서 안전하게 전달하지 못한다.

## 설계 원칙

- 64비트 이하 기존 스칼라는 기존 크기·정렬·전달 비용을 유지한다.
- 타입이 정하는 메모리 레이아웃은 타깃 백엔드와 독립적으로 계산한다.
- SSA 값 표현은 메모리 레이아웃과 별도다. 레코드처럼 메모리에는 여러 필드가 있어도 실행 값은 포인터일 수 있다.
- ABI lowering은 값 표현을 각 타깃의 지원 가능한 인자·반환 조각으로 바꾼다. 백엔드 사이의 ABI 호환성을 이 단계에서 명시한다.
- MVS와 Perceus는 값의 소유권을 계속 추적한다. 여러 워드로 된 비참조 값은 RC 대상이 아니며, 객체 포인터는 기존처럼 한 워드로 보존한다.

## 세 계층

### Memory Layout

`MemoryLayout { size, align, field_offsets, stride }`는 레코드의 필드 위치, 튜플 요소 위치, 컬렉션 원소 stride를 정의한다. 필드 오프셋은 이전 필드의 크기와 정렬을 반영한다. 크기 0인 값도 컬렉션 stride는 0이 되지 않도록 규칙을 둔다. 기존 64비트 필드만 있는 레코드는 현재의 8바이트 배치를 유지한다.

현재 선택한 ID 배치는 `(slot_word: u64, pool_identity: u64)`로 총 16바이트, 8바이트 정렬이다. 옵션 ID는 0인 두 워드를 `none`으로 쓰는 niche 표현을 유지한다. ID는 정수 연산이 필요한 수치 타입이 아니므로 `i128` 정수 의미를 부여하지 않는다.

### Value Representation

`ValueRepresentation`은 IR 값이 스칼라 워드, 두 워드, 또는 간접 포인터인지 나타낸다. `Id<T>`와 `Id<T>?`는 두 워드 비참조 값이다. 구조체·튜플·리스트·문자열은 현재 소유권 의미를 유지하는 간접 포인터 표현이다. 미래의 인라인 복합값은 이 계층에서 표현하되 메모리 배치 계산에 backend별 오프셋을 섞지 않는다.

### ABI Lowering

`AbiLowering`은 표현을 호출 규약이 허용하는 조각으로 낮춘다. 두 워드 값은 타깃이 지원하는 경우 두 개의 `i64` 조각으로 인자와 반환값을 전달한다. 반환 규칙이 여러 조각을 직접 지원하지 않으면 명시적인 caller-provided result slot을 쓴다. 이는 `i128` 정수 ABI 확장에 의존하지 않으며, C FFI에서는 ID를 기본적으로 비호환 타입으로 유지한다.

## 컬렉션과 소유권

리스트 버퍼 원소 위치는 `base + index * stride`로 계산한다. CoW 복사는 전체 바이트 크기와 각 원소의 Value Representation을 사용한다. ID 원소는 16바이트를 복사하되 retain/release하지 않는다. 객체 포인터 원소는 현재의 요소별 dup/drop을 유지한다. FBIP은 재사용되는 레코드의 새 필드 오프셋과 payload 크기를 공통 layout 결과에서 가져온다. GC·deferred drop 스캐너는 포인터 필드 descriptor를 사용하고, 비참조 다중 워드 값 내부를 포인터로 오인하지 않는다.

## 백엔드 대응

- **Cranelift JIT/AOT:** `Id<T>`는 두 워드를 담는 `i128` carrier로 함수 시그니처와 SSA에서 전달한다. ID는 숫자처럼 연산하지 않고 pool token과 slot word를 분리해 비교·조회하며, ABI 변환은 Cranelift의 타깃 호출 규약에 맡긴다. 레코드의 compact scalar 접근, 리스트 stride, CoW, FBIP 및 drop scanner는 공통 메모리 레이아웃을 사용한다. 다른 백엔드는 이 carrier를 그대로 복제하지 않고 각 타깃 ABI descriptor에 맞게 낮춘다.
- **MLIR/LLVM:** SSA에서는 ID를 `i128` carrier로 유지하고 함수 인자·반환 경계에서 `{ i64, i64 }` aggregate로 분해·재조립한다. 레코드 필드 offset, 리스트 원소 크기·stride와 리스트 backing-buffer 접근은 공통 layout을 사용한다. 64비트 정수 리스트는 기존 word 단위 경로를 유지한다. MLIR 전용 stack-list lowering은 현재 올바른 리스트 헤더·stride 계약을 보장하기 위해 runtime 리스트 할당으로 대체되며, stack allocation 최적화는 후속 성능 검증 대상이다.
- **WASM/WASI:** Wasm에 없는 `i128` 타입을 만들지 않는다. 두 개의 `i64` local/stack 조각 또는 linear memory의 16바이트 값을 사용한다. 함수 경계는 core wasm의 다중 결과 지원 범위를 확인해 명시적으로 펼치거나 결과 슬롯으로 내린다.

## 단계별 수용 기준

1. 공통 layout API와 타입별 크기·정렬·오프셋·stride 테스트를 추가한다. generic substitution과 중첩 타입을 검사한다.
2. Cranelift의 두 워드 값, ABI 전달, 레코드·튜플·옵션·리스트·CoW·FBIP 경로를 구현한다.
3. MLIR/LLVM을 같은 descriptor에 연결하고 함수 ABI와 저장 결과를 교차 검사한다.
4. WASM/WASI를 두 워드 표현으로 연결한다. 지원하지 않는 multi-value ABI를 암묵적으로 축소하지 않고 결과 슬롯으로 처리한다.
5. MVS/Perceus 메모리 감사, 제네릭·중첩 그래프 실행, 타깃 간 결과 비교, 기존 64비트 스칼라 성능과 ID 그래프 메모리·처리량을 기록한다.

모든 단계와 세 백엔드의 회귀 검증이 통과하기 전에는 Feature Freeze 및 API 동결을 선언하지 않는다.

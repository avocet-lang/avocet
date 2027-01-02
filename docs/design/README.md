# 상세 설계

Avocet 내부 구현의 단일 원본이다. 코드는 여기에 적힌 불변 조건과 계약을 지켜야 하고, 둘이 다르면 [문서 정책](../documentation-policy.md#운영-원칙)에 따라 해결한다.

| 영역 | 문서 | 정하는 내용 |
| --- | --- | --- |
| 프런트엔드 | [generics-and-type-inference.md](frontend/generics-and-type-inference.md) | 단형화, 모듈 간 인스턴스, 기대 타입 추론, 선언 기본값 |
| 프런트엔드 | [language-attributes.md](frontend/language-attributes.md) | 선언 Attribute의 검증, API 상태 진단, 인라인 힌트 전달 |
| 프런트엔드 | [structural-equality-lowering.md](frontend/structural-equality-lowering.md) | 구조적 `==`/`!=`를 concrete 타입별 MIR 비교 함수로 생성하는 구현 (초안) |
| 프런트엔드 | [struct-field-visibility.md](frontend/struct-field-visibility.md) | 비공개 필드의 접근, JSON, WIT 검사 |
| MIR | [optimization-pipeline.md](mir/optimization-pipeline.md) | 검사와 변환 패스의 순서와 이유 |
| MIR | [analysis-sharing.md](mir/analysis-sharing.md) | 패스 사이의 분석 결과 공유와 무효화 규칙 |
| MIR | [sort-merge-element-moves.md](mir/sort-merge-element-moves.md) | `sort_by` 병합의 참조 카운트 없는 원소 이동 |
| MIR | [iteration-plan.md](mir/iteration-plan.md) | 공통 반복 source, adapter, borrow 및 cleanup contract |
| MIR | [value-equality-plan.md](mir/value-equality-plan.md) | 구조적 `==`/`!=` plan, ownership 및 backend lowering contract |
| MIR | [contract-clauses.md](mir/contract-clauses.md) | `requires`, `ensures`, `old(...)`를 함수로 만드는 하강과 검사 순서 |
| 메모리 | [object-layout.md](memory/object-layout.md) | 힙 객체 헤더와 종류별 본문 |
| 메모리 | [perceus.md](memory/perceus.md) | 참조 카운트 삽입, 빌림, 상쇄, 원자적 승격 |
| 메모리 | [fbip.md](memory/fbip.md) | 죽는 객체의 메모리 재사용 |
| 메모리 | [copy-on-write.md](memory/copy-on-write.md) | 공유 객체를 고치기 전의 복사 |
| 메모리 | [stack-promotion.md](memory/stack-promotion.md) | 탈출 분석과 스택 배치 |
| 메모리 | [value-layout.md](memory/value-layout.md) | 크기, 정렬, 필드 오프셋, 원소 간격 |
| 메모리 | [memory/README.md](memory/README.md) | 메모리 관리·저장 설계 문서 목록 |
| 메모리 | [generic-map-value-storage.md](memory/generic-map-value-storage.md) | 공통 `MapValuePlan`·`ValueDescriptorV1` 기반 Map 저장, 소유권, 혼합 ABI 및 검증 계약 (단일 기준) |
| 메모리 | [common-map-implementation.md](memory/common-map-implementation.md) | 0.1.5 공통 Map 이관 설계안 (`generic-map-value-storage.md`로 통합·대체됨) |
| 메모리 | [pool-and-handle.md](memory/pool-and-handle.md) | `Pool<T>`와 `Id<T>` |
| 메모리 | [deferred-drop.md](memory/deferred-drop.md) | 깊은 구조의 반복 해제 |
| 코드 생성 | [value-representation.md](codegen/value-representation.md) | SSA 값이 차지하는 워드와 포인터 여부 |
| 코드 생성 | [abi-lowering.md](codegen/abi-lowering.md) | 내부 호출, 모듈 간 호출, C 호출 규약 |
| 코드 생성 | [cranelift.md](codegen/cranelift.md) | JIT, AOT, 함수 단위 캐시 |
| 코드 생성 | [llvm.md](codegen/llvm.md) | 함수 단위 혼합 Release 빌드 |
| 코드 생성 | [object-cache.md](codegen/object-cache.md) | 빌드 사이의 Cranelift 함수·LLVM 객체 캐시 |
| 코드 생성 | [wasm.md](codegen/wasm.md) | WebAssembly와 컴포넌트 |
| 코드 생성 | [function-values.md](codegen/function-values.md) | 클로저와 간접 호출 |
| 런타임 | [ffi.md](runtime/ffi.md) | 고정(pin), 리스트와 구조체 전달, 콜백 |
| 표준 라이브러리 | [api-compatibility.md](stdlib/api-compatibility.md) | 공개 API를 확장하는 규칙 |
| 표준 라이브러리 | [declarations-and-bindings.md](stdlib/declarations-and-bindings.md) | `.avo` 선언과 내장 구현의 연결, 계약 검사, 연결 검사 |
| 도구 | [package-manager.md](tooling/package-manager.md) | 의존성 해석, 공개 모듈, `[native]` 전파 |
| 도구 | [native-build.md](tooling/native-build.md) | 패키지 C 소스의 빌드, 캐시, 링크 전달 |
| 도구 | [incremental-native-selection.md](tooling/incremental-native-selection.md) | MCP·LSP 증분 네이티브 선택 요약과 무효화 |
| 도구 | [incremental-project-index.md](tooling/incremental-project-index.md) | MCP 프로젝트 인덱스의 workspace·모듈 의존성 캐시와 무효화 |
| 도구 | [documentation-comments.md](tooling/documentation-comments.md) | 문서 주석 보존, 선언 연결, API 문서 생성 |
| 도구 | [workspace-build-cache.md](tooling/workspace-build-cache.md) | 작업 공간 빌드 캐시의 키, 무효화, 경고 저장과 재출력 |

아직 독립 설계 문서가 없는 영역은 [기술 부채](../roadmap/technical-debt.md#설계-문서가-없는-영역)에 적었다.

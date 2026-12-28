# RFC

큰 변경의 제안과 논의를 남긴다. 승인된 뒤의 현행 설계는 "현행 문서"에 있으며, RFC 본문은 승인 당시의 기록으로 유지한다.

| 번호 | 제안 | 상태 | 현행 문서 |
| --- | --- | --- | --- |
| [RFC-0001](0001-memory-mvs-perceus.md) | 가변 값 의미론과 Perceus 메모리 관리 | Accepted | [메모리 관리 구조](../architecture/memory-management.md) |
| [RFC-0002](0002-ai-json-and-mcp.md) | AI-JSON 진단과 내장 MCP 서버 | Accepted | [AI 도구 구조](../architecture/ai-native-toolchain.md) |
| [RFC-0003](0003-backend-mlir-llvm.md) | MIR에서 CPU, WASM, GPU로 가는 백엔드 | Accepted | [컴파일러 구조](../architecture/compiler.md) |
| [RFC-0004](0004-zero-cost-ffi.md) | C와 Python 직접 호출, 메모리 고정 규칙 | Accepted | [FFI 설계](../design/runtime/ffi.md) |
| [RFC-0005](0005-avocet-hal-runtime.md) | 이기종 런타임과 Fat Binary | Accepted | [이기종 실행 구조](../architecture/heterogeneous-computing.md) |
| [RFC-0006](0006-self-hosting-compiler.md) | 셀프 호스팅 컴파일러 | Draft | 없음 |
| [RFC-0007](0007-checked-integer-arithmetic.md) | 모든 정수 타입의 산술 오버플로 검사 | Accepted | [정수 산술 ADR](../adr/0007-checked-integer-arithmetic.md) · [값 표현](../design/codegen/value-representation.md) |
| [RFC-0008](0008-generic-map-value-storage.md) | 범용 Map 값 저장과 복합 자료형의 소유권 관리 | Accepted | [ADR-0018](../adr/0018-generic-map-value-storage.md) · [설계](../design/memory/generic-map-value-storage.md) |
| [RFC-0009](0009-list-index-out-of-bounds.md) | 리스트 읽기의 범위 검사와 공통 트랩 진단 | Accepted | [ADR-0009](../adr/0009-list-index-out-of-bounds.md) |
| [RFC-0010](0010-document-comments.md) | 문서 주석과 API 문서 설명 | Accepted | [결정 기록](../adr/0010-document-comments.md) · [설계](../design/tooling/documentation-comments.md) |
| [RFC-0011](0011-borrowed-sort-comparator-elements.md) | `sort_by` 클로저 매개변수의 읽기 전용 빌림 | Accepted | [ADR-0011](../adr/0011-borrowed-sort-comparator-elements.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) |
| [RFC-0012](0012-llvm-list-alias-metadata.md) | LLVM 리스트 헤더와 원소 저장소의 별칭 메타데이터 | Accepted | [ADR-0012](../adr/0012-llvm-list-tbaa.md) · [LLVM 백엔드](../design/codegen/llvm.md) |
| [RFC-0013](0013-sort-merge-element-moves.md) | `sort_by` 병합의 참조 카운트 없는 원소 이동 | Accepted | [ADR-0013](../adr/0013-sort-merge-element-moves.md) · [설계(미구현)](../design/mir/sort-merge-element-moves.md) |
| [RFC-0014](0014-list-index-write-bounds.md) | 리스트 인덱스 쓰기의 범위 검사 | Accepted | [ADR-0014](../adr/0014-list-index-write-bounds.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) |
| [RFC-0015](0015-incremental-mcp-native-selection.md) | 증분 MCP 검사에서 네이티브 선택 분석 재사용 | Proposed | [ADR-0015 검토안](../adr/0015-incremental-mcp-native-selection.md) |
| [RFC-0016](0016-incremental-mcp-project-index.md) | 증분 MCP 프로젝트 인덱스 재구성 비용 줄이기 | Accepted | [ADR-0016](../adr/0016-mcp-project-index-cache.md) · [설계](../design/tooling/incremental-project-index.md) |
| [RFC-0017](0017-functional-iteration-and-early-termination.md) | 함수형 반복 연산과 조기 종료 | Draft | [ADR-0017 검토안](../adr/0017-defer-lang-2-until-iteration-rfc-review.md) |
| [RFC-0018](0018-common-iteration-design.md) | 반복 연산의 공통 설계 | Accepted | [ADR-0019](../adr/0019-common-iteration-semantics.md) · [IterationPlan 설계](../design/mir/iteration-plan.md) |
| [RFC-0019](0019-structural-value-comparison.md) | 구조적 비교의 공통 설계 | Accepted | [ADR-0021](../adr/0021-structural-value-equality.md) · [설계](../design/mir/value-equality-plan.md) |
| [RFC-0020](0020-language-attributes.md) | 언어 Attribute | Accepted | [ADR-0020](../adr/0020-language-attributes.md) · [설계](../design/frontend/language-attributes.md) |
| [RFC-0021](0021-memory-exhaustion-optimization-policy.md) | 메모리 자원 고갈에 대한 공통 최적화 정책 | Draft | 없음 |
| [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md) | 통합 수치 연산과 산술 의미론 | Accepted | [수치 연산 명세](../spec/avocet-spec.ko.md#산술-비트-연산-및-수치-메서드) |
| [RFC-0023](0023-pool-id-identity-stability-and-generation-exhaustion.md) | Pool/Id identity 안정성과 generation 소진 정책 | Accepted | [ADR-0004](../adr/0004-pool-identity.md) · [설계](../design/memory/pool-and-handle.md) |
| [RFC-0024](0024-package-resolution-and-update.md) | 패키지 의존성 해석과 업데이트 정책 | Accepted | [패키지 관리자 설계](../design/tooling/package-manager.md) |
| [RFC-0025](0025-unified-value-storage-and-release.md) | 네이티브 값의 저장과 해제 분류 단일화 | Accepted | [ADR-0025](../adr/0025-unified-value-storage-and-release.md) · [설계](../design/memory/release-plan.md) |
| [RFC-0026](0026-avocet-stdlib-and-builtin-bindings.md) | Avocet 표준 라이브러리와 내장 구현 연결 | Draft | 없음 |
| [RFC-0027](0027-pool64.md) | Compact Pool과 `Pool64<T>` 도입 | Draft | 없음 |
| [RFC-0028](0028-struct-field-visibility.md) | 구조체 필드의 공개 범위 | Draft | 없음 |
| [RFC-0029](0029-native-build-support.md) | 패키지의 C 소스 빌드 | Accepted | [ADR-0027](../adr/0027-declarative-native-builds.md) · [설계(미구현)](../design/tooling/native-build.md) |
| [RFC-0030](0030-contract-clause-calls.md) | 계약식에서 허용할 호출 | Accepted | [ADR-0028](../adr/0028-contract-clause-calls.md) |
| [RFC-0031](0031-native-tensor-abi.md) | 패키지 C 커널의 텐서 접근과 런타임 함수 테이블 | Proposed | 없음 |

## 작성

언어 의미론, 메모리 관리, ABI, 새 백엔드처럼 영향이 큰 변경에 쓴다. [템플릿](../templates/rfc.md)을 복사하고 다음 번호를 붙인다.

| 상태 | 뜻 |
| --- | --- |
| Draft | 작성 중 |
| Proposed | 검토 요청 |
| Accepted | 승인. 결정 이유를 [ADR](../adr/README.md)에, 설계를 [설계 문서](../design/README.md)에 반영한다. |
| Rejected | 받아들이지 않음 |
| Withdrawn | 작성자가 철회 |
| Superseded | 다른 RFC가 대체 |

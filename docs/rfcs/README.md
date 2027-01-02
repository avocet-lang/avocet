# RFC

큰 변경의 제안과 논의, 승인 상태와 구현 진행은 [GitHub RFC 이슈](https://github.com/avocet-lang/avocet/issues?q=is%3Aissue+label%3Arfc)와 [Project #2](https://github.com/orgs/avocet-lang/projects/2)에서 관리한다. 이슈의 승인 상태와 구현 상태는 서로 구별하며, 작업을 시작하거나 마감할 때 이슈와 Project 상태를 함께 갱신한다.

이 폴더의 RFC 문서는 기존 제안과 논의의 기록이다. 승인된 뒤의 현행 설계는 아래 "현행 문서"를 참고한다. 이슈에는 이관 시점의 RFC 본문이 복사되어 있으므로, 이관 이후의 논의와 상태는 해당 이슈를 확인한다.

## 이관 목록

다음 승인 상태, 구현 상태, 목표 버전은 2027-01-02 이관 당시의 기록이다. 최신 정보는 각 이슈를 확인한다.

| 번호 | 제안 | 이슈 | 승인 상태 | 구현 상태 | 목표 버전 | 현행 문서 |
| --- | --- | --- | --- | --- | --- | --- |
| [RFC-0001](0001-memory-mvs-perceus.md) | 가변 값 의미론과 Perceus 메모리 관리 | [#411](https://github.com/avocet-lang/avocet/issues/411) | Accepted | verified | 0.1.0 | [메모리 관리 구조](../architecture/memory-management.md) |
| [RFC-0002](0002-ai-json-and-mcp.md) | AI-JSON 진단과 내장 MCP 서버 | [#412](https://github.com/avocet-lang/avocet/issues/412) | Accepted | complete | 0.1.0 | [AI 도구 구조](../architecture/ai-native-toolchain.md) |
| [RFC-0003](0003-backend-mlir-llvm.md) | MIR에서 CPU, WASM, GPU로 가는 백엔드 | [#413](https://github.com/avocet-lang/avocet/issues/413) | Accepted | partial | 0.1.0 | [컴파일러 구조](../architecture/compiler.md) |
| [RFC-0004](0004-zero-cost-ffi.md) | C와 Python 직접 호출, 메모리 고정 규칙 | [#414](https://github.com/avocet-lang/avocet/issues/414) | Accepted | verified | 0.1.0 | [FFI 설계](../design/runtime/ffi.md) |
| [RFC-0005](0005-avocet-hal-runtime.md) | 이기종 런타임과 Fat Binary | [#415](https://github.com/avocet-lang/avocet/issues/415) | Accepted | partial | 0.1.0 | [이기종 실행 구조](../architecture/heterogeneous-computing.md) |
| [RFC-0006](0006-self-hosting-compiler.md) | 셀프 호스팅 컴파일러 | [#416](https://github.com/avocet-lang/avocet/issues/416) | Withdrawn | not-applicable | 없음 | 없음 |
| [RFC-0007](0007-checked-integer-arithmetic.md) | 모든 정수 타입의 산술 오버플로 검사 | [#417](https://github.com/avocet-lang/avocet/issues/417) | Accepted | verified | 0.1.2 | [정수 산술 ADR](../adr/0007-checked-integer-arithmetic.md) · [값 표현](../design/codegen/value-representation.md) |
| [RFC-0008](0008-generic-map-value-storage.md) | 범용 Map 값 저장과 복합 자료형의 소유권 관리 | [#418](https://github.com/avocet-lang/avocet/issues/418) | Accepted | complete | 0.1.5 | [ADR-0018](../adr/0018-generic-map-value-storage.md) · [설계](../design/memory/generic-map-value-storage.md) |
| [RFC-0009](0009-list-index-out-of-bounds.md) | 리스트 읽기의 범위 검사와 공통 트랩 진단 | [#419](https://github.com/avocet-lang/avocet/issues/419) | Accepted | verified | 0.1.3 | [ADR-0009](../adr/0009-list-index-out-of-bounds.md) |
| [RFC-0010](0010-document-comments.md) | 문서 주석과 API 문서 설명 | [#420](https://github.com/avocet-lang/avocet/issues/420) | Accepted | verified | 0.1.3 | [결정 기록](../adr/0010-document-comments.md) · [설계](../design/tooling/documentation-comments.md) |
| [RFC-0011](0011-borrowed-sort-comparator-elements.md) | `sort_by` 클로저 매개변수의 읽기 전용 빌림 | [#421](https://github.com/avocet-lang/avocet/issues/421) | Accepted | verified | 0.1.3 | [ADR-0011](../adr/0011-borrowed-sort-comparator-elements.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) |
| [RFC-0012](0012-llvm-list-alias-metadata.md) | LLVM 리스트 헤더와 원소 저장소의 별칭 메타데이터 | [#422](https://github.com/avocet-lang/avocet/issues/422) | Accepted | verified | 0.1.3 | [ADR-0012](../adr/0012-llvm-list-tbaa.md) · [LLVM 백엔드](../design/codegen/llvm.md) |
| [RFC-0013](0013-sort-merge-element-moves.md) | `sort_by` 병합의 참조 카운트 없는 원소 이동 | [#423](https://github.com/avocet-lang/avocet/issues/423) | Accepted | partial | 0.1.3 | [ADR-0013](../adr/0013-sort-merge-element-moves.md) · [설계](../design/mir/sort-merge-element-moves.md) |
| [RFC-0014](0014-list-index-write-bounds.md) | 리스트 인덱스 쓰기의 범위 검사 | [#424](https://github.com/avocet-lang/avocet/issues/424) | Accepted | verified | 0.1.3 | [ADR-0014](../adr/0014-list-index-write-bounds.md) · [MIR 최적화 파이프라인](../design/mir/optimization-pipeline.md) |
| [RFC-0015](0015-incremental-mcp-native-selection.md) | 증분 MCP 검사에서 네이티브 선택 분석 재사용 | [#425](https://github.com/avocet-lang/avocet/issues/425) | Accepted | complete | 0.1.3 | [ADR-0015](../adr/0015-incremental-mcp-native-selection.md) · [설계](../design/tooling/incremental-native-selection.md) |
| [RFC-0016](0016-incremental-mcp-project-index.md) | 증분 MCP 프로젝트 인덱스 재구성 비용 줄이기 | [#426](https://github.com/avocet-lang/avocet/issues/426) | Accepted | complete | 0.1.3 | [ADR-0016](../adr/0016-mcp-project-index-cache.md) · [설계](../design/tooling/incremental-project-index.md) |
| [RFC-0017](0017-functional-iteration-and-early-termination.md) | 함수형 반복 연산과 조기 종료 | [#427](https://github.com/avocet-lang/avocet/issues/427) | Accepted | complete | 0.1.8 | [ADR-0032](../adr/0032-sequential-collection-operations.md) · [IterationPlan 설계](../design/mir/iteration-plan.md) |
| [RFC-0018](0018-common-iteration-design.md) | 반복 연산의 공통 설계 | [#428](https://github.com/avocet-lang/avocet/issues/428) | Accepted | complete | 0.1.8 | [ADR-0019](../adr/0019-common-iteration-semantics.md) · [IterationPlan 설계](../design/mir/iteration-plan.md) |
| [RFC-0019](0019-structural-value-comparison.md) | 구조적 비교의 공통 설계 | [#429](https://github.com/avocet-lang/avocet/issues/429) | Accepted | complete | 0.1.7 | [ADR-0021](../adr/0021-structural-value-equality.md) · [설계](../design/mir/value-equality-plan.md) |
| [RFC-0020](0020-language-attributes.md) | 언어 Attribute | [#430](https://github.com/avocet-lang/avocet/issues/430) | Accepted | complete | 0.1.4 | [ADR-0020](../adr/0020-language-attributes.md) · [설계](../design/frontend/language-attributes.md) |
| [RFC-0021](0021-memory-exhaustion-optimization-policy.md) | 메모리 자원 고갈에 대한 공통 최적화 정책 | [#431](https://github.com/avocet-lang/avocet/issues/431) | Draft | not-started | 미정 | 없음 |
| [RFC-0022](0022-unified-numeric-operations-and-arithmetic-semantics.md) | 통합 수치 연산과 산술 의미론 | [#432](https://github.com/avocet-lang/avocet/issues/432) | Accepted | partial | 0.1.4 | [ADR-0033](../adr/0033-numeric-semantics.md) · [수치 연산 명세](../spec/avocet-spec.ko.md#산술-비트-연산-및-수치-메서드) |
| [RFC-0023](0023-pool-id-identity-stability-and-generation-exhaustion.md) | Pool/Id identity 안정성과 generation 소진 정책 | [#433](https://github.com/avocet-lang/avocet/issues/433) | Accepted | complete | 0.1.6 | [ADR-0004](../adr/0004-pool-identity.md) · [설계](../design/memory/pool-and-handle.md) |
| [RFC-0024](0024-package-resolution-and-update.md) | 패키지 의존성 해석과 업데이트 정책 | [#434](https://github.com/avocet-lang/avocet/issues/434) | Accepted | partial | 0.1.8 | [패키지 관리자 설계](../design/tooling/package-manager.md) |
| [RFC-0025](0025-unified-value-storage-and-release.md) | 네이티브 값의 저장과 해제 분류 단일화 | [#435](https://github.com/avocet-lang/avocet/issues/435) | Accepted | complete | 0.1.6 | [ADR-0025](../adr/0025-unified-value-storage-and-release.md) · [설계](../design/memory/release-plan.md) |
| [RFC-0026](0026-avocet-stdlib-and-builtin-bindings.md) | Avocet 표준 라이브러리와 내장 구현 연결 | [#436](https://github.com/avocet-lang/avocet/issues/436) | Accepted | partial | 0.1.9 | [ADR-0036](../adr/0036-stdlib-declarations-as-source.md) · [설계](../design/stdlib/declarations-and-bindings.md) |
| [RFC-0027](0027-pool64.md) | Compact Pool과 `Pool64<T>` 도입 | [#437](https://github.com/avocet-lang/avocet/issues/437) | Draft | not-started | 미정 | 없음 |
| [RFC-0028](0028-struct-field-visibility.md) | 구조체 필드의 공개 범위 | [#438](https://github.com/avocet-lang/avocet/issues/438) | Accepted | verified | 0.1.8 | [ADR-0031](../adr/0031-struct-field-visibility.md) · [설계](../design/frontend/struct-field-visibility.md) |
| [RFC-0029](0029-native-build-support.md) | 패키지의 C 소스 빌드 | [#439](https://github.com/avocet-lang/avocet/issues/439) | Accepted | partial | 0.1.8 | [ADR-0027](../adr/0027-declarative-native-builds.md) · [ADR-0035](../adr/0035-cpp-in-native-builds.md) · [설계](../design/tooling/native-build.md) |
| [RFC-0030](0030-contract-clause-calls.md) | 계약식에서 허용할 호출 | [#440](https://github.com/avocet-lang/avocet/issues/440) | Accepted | complete | 0.1.8 | [ADR-0028](../adr/0028-contract-clause-calls.md) |
| [RFC-0031](0031-native-tensor-abi.md) | 패키지 C 커널의 텐서 접근과 런타임 함수 테이블 | [#441](https://github.com/avocet-lang/avocet/issues/441) | Proposed | not-started | 0.1.9 | 없음 |
| [RFC-0032](0032-tag-based-git-dependencies.md) | 태그 기반 Git 의존성과 패키지 캐시 단순화 | [#442](https://github.com/avocet-lang/avocet/issues/442) | Accepted | partial | 0.1.8 | [ADR-0034](../adr/0034-tag-based-git-dependencies.md) · [설계](../design/tooling/package-manager.md#git-의존성) |
| [RFC-0033](0033-essential-host-apis.md) | 필수 호스트 API와 실행 파일 경로 | [#443](https://github.com/avocet-lang/avocet/issues/443) | Draft | not-started | 미정 | 없음 |
| [RFC-0034](0034-list-capacity-preallocation.md) | 리스트(`[T]`) 용량 사전 예약 API (`List.with_capacity`, `reserve`, `capacity`) | [#472](https://github.com/avocet-lang/avocet/issues/472) | Draft | not-started | 미정 | 없음 |

## 이관 당시 남은 구현

다음은 이관 당시 `partial`인 RFC의 기록이다. 현재 남은 일과 검증 근거는 위 목록의 각 이슈를 확인한다.

| 번호 | 남은 일 | 근거 |
| --- | --- | --- |
| RFC-0003 | 호스트가 아닌 타깃과 `--emit-obj`의 LLVM 코드 생성 | [타깃 지원표](../reference/target-support.md#실행-방식) |
| RFC-0005 | CUDA에서 PyTorch DLPack 왕복 검증 | [이기종 실행 구조](../architecture/heterogeneous-computing.md#현재-범위) |
| RFC-0013 | WASM의 `sort_by` 지원, 취소되는 비교자의 메모리 검증, 전체 릴리스 비교 | [설계](../design/mir/sort-merge-element-moves.md#implementation-status) |
| RFC-0022 | `avocet run`과 네이티브·WASM 실행 파일의 수치 트랩 메시지에 소스 위치 표시 | [hotfix](../hotfix/2026-12-30-numeric-trap-source-location.md) |
| RFC-0024 | SSH와 TLS 검증, LSP와 MCP의 잠금 원인 진단, Windows CI 확인 | [0.1.8 일정](../roadmap/schedule-0.1.8.md#status) |
| RFC-0026 | Avocet 본문 컴파일(2단계)과 기존 함수의 이전(3단계). 따로 승인한다 | [설계](../design/stdlib/declarations-and-bindings.md#implementation-status) |
| RFC-0029 | 2·3단계의 정적 라이브러리와 macOS는 일정 없음 | [설계](../design/tooling/native-build.md#implementation-status) |
| RFC-0032 | macOS 확인, `todo`에서 C 소스를 빌드한 뒤의 스냅샷 확인 | [0.1.8 일정](../roadmap/schedule-0.1.8.md#018-w14--태그-기반-git-의존성-pkg-11) |

## 작성

언어 의미론, 메모리 관리, ABI, 새 백엔드처럼 영향이 큰 변경에 쓴다. [템플릿](../templates/rfc.md)을 복사하고 다음 번호를 붙여 RFC 문서를 작성한다. 해당 제안은 `rfc` 레이블을 붙인 GitHub 이슈로 등록하고 Project #2에 연결한다. 이슈와 RFC 문서는 서로 링크한다.

| 승인 상태 | 뜻 |
| --- | --- |
| Draft | 작성 중 |
| Proposed | 검토 요청 |
| Accepted | 승인. 결정 이유를 [ADR](../adr/README.md)에, 설계를 [설계 문서](../design/README.md)에 반영한다. |
| Rejected | 받아들이지 않음 |
| Withdrawn | 작성자가 철회 |
| Superseded | 다른 RFC가 대체 |

## 구현 상태와 목표 버전

승인 상태, 구현 상태, 목표 버전과 남은 작업은 해당 GitHub 이슈에서 관리한다. 이관 목록은 과거 기록으로 유지한다.

각 RFC 이슈에는 `rfc`와 함께 승인 상태를 나타내는 `rfc:approval:<상태>` 레이블 하나와 구현 상태를 나타내는 `rfc:implementation:<상태>` 레이블 하나를 붙인다. 상태 이름은 아래 승인 상태와 문서 관리 정책의 구현 상태를 소문자로 쓴다. 상태가 바뀌면 이슈 본문의 상태와 해당 레이블을 함께 갱신하고 이전 상태 레이블은 제거한다.

- **구현 상태:** [문서 관리 정책](../documentation-policy.md#메타데이터)의 `implementation` 값을 쓴다. `complete`와 `verified`에는 테스트나 보고서가 필요하다. `partial`이면 이슈에 남은 일과 근거를 적는다. Rejected, Withdrawn, Superseded는 `not-applicable`로 둔다.
- **목표 버전:** 구현을 배정했거나 마친 patch 버전이다. 일정은 [마일스톤](../roadmap/README.md)에서 정하고 이슈에는 그 버전만 기록한다. 배정하지 않았으면 `미정`으로 둔다. 승인 전의 목표 버전은 승인을 전제로 한 계획이다.

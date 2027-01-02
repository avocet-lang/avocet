# 기술 결정 기록(ADR)

바꾸는 비용이 큰 결정과 그 이유를 기록한다. 결정이 바뀌면 기존 기록을 고치지 않고 새 ADR을 쓰고, 이전 기록의 `status`를 `superseded`로 바꾼다.

| 번호 | 결정 |
| --- | --- |
| [0001](0001-mutable-value-semantics.md) | 가변 값 의미론을 사용한다 |
| [0002](0002-perceus-memory-management.md) | Perceus로 메모리를 회수한다 |
| [0003](0003-dual-native-backend.md) | Cranelift와 LLVM을 함께 사용한다 |
| [0004](0004-pool-identity.md) | 풀 ID에 런타임 풀 식별자를 넣어 128비트로 한다 |
| [0005](0005-language-name-avocet.md) | 언어 이름을 Avocet, 확장자를 `.avo`로 한다 |
| [0006](0006-common-value-layout.md) | 모든 백엔드가 공통 Value Layout을 사용한다 |
| [0007](0007-checked-integer-arithmetic.md) | 정수 산술 범위 검사 통일 |
| [0008](0008-native-check-rejected-bodies.md) | 네이티브 경로가 거부하는 본문을 `check`에서 `E4017`로 보고한다 |
| [0009](0009-list-index-out-of-bounds.md) | 리스트 읽기의 범위 검사와 공통 트랩 |
| [0010](0010-document-comments.md) | 문서 설명은 선언 앞의 `///` 및 `/** ... */` 주석으로 작성한다 |
| [0011](0011-borrowed-sort-comparator-elements.md) | 인라인 `sort_by` 비교자의 `mut` 없는 매개변수는 원소를 빌린다 |
| [0012](0012-llvm-list-tbaa.md) | LLVM 리스트 헤더와 원소 접근을 TBAA로 구분한다 |
| [0013](0013-sort-merge-element-moves.md) | `sort_by` 병합은 힙 원소를 참조 카운트 없이 옮긴다 |
| [0014](0014-list-index-write-bounds.md) | 리스트 읽기와 쓰기에 같은 범위 실패 계약을 적용한다 |
| [0015](0015-incremental-mcp-native-selection.md) | 증분 MCP 검사에서 모듈별 네이티브 선택 요약을 재사용한다 |
| [0016](0016-mcp-project-index-cache.md) | MCP 프로젝트 인덱스 의존성 입력을 서버 수명 안에서 재사용한다 |
| [0017](0017-defer-lang-2-until-iteration-rfc-review.md) | RFC-0017 검토까지 LANG-2를 보류한다 ([0032](0032-sequential-collection-operations.md)로 대체) |
| [0018](0018-generic-map-value-storage.md) | Map 값은 공통 descriptor와 typed 소유권 계약으로 저장한다 |
| [0019](0019-common-iteration-semantics.md) | IterationPlan으로 반복 의미와 소유권을 통일한다 |
| [0020](0020-language-attributes.md) | 선언 Attribute는 닫힌 built-in 집합과 공통 검증으로 도입한다 |
| [0021](0021-structural-value-equality.md) | 공통 ValueEqPlan으로 구조적 값 동등 비교를 정한다 |
| [0022](0022-build-and-run-diagnostic-reports.md) | `build`와 `run`도 경고를 보고하고 `run`은 진단을 표준 오류로 낸다 |
| [0023](0023-persistent-object-cache.md) | Cranelift 객체를 함수 단위로 CLIF를 키로 하여 디스크에 보관한다 |
| [0024](0024-structural-equality-functions.md) | 구조적 동등 비교는 concrete 타입별 MIR 비교 함수로 구현한다 |
| [0025](0025-unified-value-storage-and-release.md) | 네이티브 값의 저장과 해제 분류를 공통 ReleasePlan으로 단일화한다 |
| [0026](0026-strict-llvm-release-policy-and-async-lowering.md) | 호스트 Release 빌드를 기본 fail-closed LLVM으로 전환하고 명시적 Cranelift 폴백 옵션을 둔다 |
| [0027](0027-declarative-native-builds.md) | 패키지의 C 소스는 선언형으로 소스 밖에서 빌드한다 |
| [0028](0028-contract-clause-calls.md) | 계약식에는 판정된 함수와 순수한 내장 연산을 허용한다 |
| [0029](0029-associated-function-calls.md) | 사용자 타입의 연관 함수를 타입 이름으로 호출한다 |
| [0030](0030-trait-contract-inheritance.md) | 트레이트 메서드의 계약을 구현 메서드가 물려받는다 |
| [0031](0031-struct-field-visibility.md) | 구조체의 비공개 필드는 정의 모듈에서만 접근한다 |
| [0032](0032-sequential-collection-operations.md) | 리스트 연산은 즉시 평가하고 순차로 실행하며 LANG-2를 계속 보류한다 |
| [0033](0033-numeric-semantics.md) | 수치 연산의 결과와 트랩을 모든 백엔드에서 같게 정한다 |
| [0034](0034-tag-based-git-dependencies.md) | Git 의존성은 버전 태그로 고르고 잠긴 커밋으로 고정한다 |
| [0035](0035-cpp-in-native-builds.md) | 네이티브 빌드의 C++는 공유 런타임에 연결하고 C 소스와 함께 빌드한다 |
| [0036](0036-stdlib-declarations-as-source.md) | 표준 라이브러리의 선언은 내장 소스 한 곳에만 둔다 |
| [0037](0037-stdlib-avocet-bodies-and-call-site-locations.md) | 표준 라이브러리의 Avocet 본문을 사용하고 호출 위치를 숨은 인자로 전달한다 |

# RFC-0015 — 증분 MCP 검사에서 네이티브 선택 분석 재사용

- **상태:** Accepted (2026-12-30) · [ADR-0015](../adr/0015-incremental-mcp-native-selection.md)
- **작성일:** 2026-12-20
- **관련 구성 요소:** `avocet-mcp` Salsa 가상 파일 데이터베이스, Cranelift 프로젝트 네이티브 선택, MCP·LSP 검사 경로

## Summary

`avocet_check`와 LSP 검사에서 모듈 하나를 수정할 때마다 전체 import 폐쇄를 대상으로 다시 수행하는 Cranelift 네이티브 선택 분석을 모듈별 요약으로 분리하고 재사용한다. 순환 import는 유효하지 않으며 기존 import 해석 단계에서 오류로 거부한다. 따라서 유효한 의존성 그래프는 DAG이고 dependency-first 순서로 한 번 전파한다. 변경이 없거나 출력 요약이 그대로인 모듈은 다시 준비하거나 선택 분석하지 않는다.

최종 진단과 네이티브 export는 기존 전체 계산과 같아야 한다. 이 변경은 공개 API·언어 의미론·진단을 바꾸지 않으며 성능 기준을 낮추지 않는다.

## Motivation

[W7 10k 증분 편집 프로파일](../reports/release-validation/0.1.3-w7-release-candidate.md#10k-증분-편집-병목-측정)에서 Release MCP `avocet_check` 편집 중앙값은 54.503ms였고, 같은 공유 검사 경로를 쓰는 LSP `didChange`는 53.867ms였다. 둘 다 10ms 기준에 미달했다. Debug MCP는 167.854ms로 해당 회귀 테스트의 100ms 상한도 넘었다.

측정 픽스처는 10,598줄·25개 모듈의 연쇄 import DAG다. 테스트가 수정하는 `mod_24`는 `mod_23`을 import하는 검사 루트/importer이고, 그 dependency-first 폐쇄는 `mod_0`부터 `mod_24` 순이다. 따라서 `mod_24`의 변경이 `mod_0..mod_23`의 summary를 바꾸는 전파는 없지만, 현재 `check_native_modules`는 이 의존 모듈들을 모두 다시 `native_codegen_diagnostics`에 전달한다. 임시 구간 계측에서 전체 호출은 41.8–45.9ms, MIR `prepare_program`은 5.8–7.6ms, 네이티브 선택 분석은 33.1–36.7ms였다. 선택 분석은 25개 모듈을 두 차례 처리했다. 이 입력에 실제 순환은 없으므로 SCC 분할만으로 전체 계산 범위는 줄지 않는다.

작은 단일 파일 self-healing 검사에서 관찰된 27.95ms 초과는 같은 조건에서 반복되지 않았다. WSL 단독 재실행 5회는 모두 10ms 기준을 통과했다. 해당 검사는 별도 저지연 회귀 게이트로 유지하되, 10k 프로젝트 최적화의 재현 근거로 간주하지 않는다.

현재 경로는 [`McpServer::tool_check`](../../crates/avocet-mcp/src/server.rs), [`check_native_modules`](../../crates/avocet-mcp/src/db.rs), [`native_codegen_diagnostics`](../../crates/avocet-codegen-cranelift/src/support/project.rs)에 있다. MCP와 LSP가 공유 검사기를 사용하므로 중복 서비스별 최적화 대신 공통 모듈 분석을 개선한다([AI 도구 구조](../architecture/ai-native-toolchain.md)).

## Proposed Design

### 모듈별 선택 요약

현재 전체 프로젝트 진단을 준비·선택·루트 진단 단계로 분리한다.

1. 각 모듈의 MIR을 필요한 경우에만 `prepare_program`으로 준비한다.
2. 현재 모듈의 함수·메서드가 선택할 수 있는 네이티브 경로와 다른 모듈에 제공할 `native_exports`를 span 없는 구조 요약으로 만든다.
3. 요청 대상 루트의 현재 MIR과 현재 의존 요약을 사용해 루트에 귀속되는 `E4017` 등 진단을 만든다. 캐시된 요약 안에 이전 소스 위치를 가진 진단을 보관하지 않는다.

요약 키에는 적어도 모듈의 네이티브 선택 결과에 영향을 주는 MIR 구조, 함수·메서드 export, 직접 의존 모듈의 native summary, 타입 및 ABI에 필요한 모듈 정보가 포함되어야 한다. 파일 수정 시각이나 전체 파일 텍스트만으로 동치를 판단하지 않는다. 기존 함수별 MIR 지문을 사용할 경우 span을 제외해도 되는 필드와 반드시 포함해야 하는 필드를 검증한다.

### Salsa 쿼리와 캐시 일관성

모듈별 DAG summary는 현재 가상 파일 Salsa 데이터베이스의 tracked query 결과로 둔다. 쿼리는 해당 모듈의 최신 MIR, 직접 import summary, 실제 선택에 영향을 주는 target triple·Cranelift 설정을 입력으로 읽는다. Salsa query graph가 직접 의존 관계를 기록하므로, importer summary는 실제로 읽은 dependency summary가 달라질 때만 새 결과를 계산한다. summary의 구조적 동치와 Salsa의 early cutoff가 후속 importer 재실행을 막는지 검증한다. 막지 못하면 dependency summary hash/generation을 tracked query 입력으로 명시한다.

순환 import는 지원하지 않는다. 현재 import 준비가 활성 재방문을 오류로 반환하므로, 이 경로에 SCC 분해나 고정점 계산을 추가하지 않는다. 모듈 요약 query는 import 그래프의 DAG 순서로 계산하며, query 실패 시 부분 요약을 공개하지 않는다. MCP와 LSP는 각자의 서버/Salsa 데이터베이스를 사용하며 캐시를 서비스 사이에서 공유하지 않는다. 별도 mutable side table은 두지 않아 요청 간 수동 동기화나 재진입을 만들지 않는다.

캐시와 요약은 서버 세션 사이에 보존하지 않는다. 모듈 생성·삭제, import 변경, 불완전한 그래프, target/config 변경 또는 알 수 없는 입력은 Salsa 의존성으로 표현한다. 그 관계를 표현할 수 없거나 summary schema가 달라졌을 때는 캐시 결과를 사용하지 않고 기존 전체 계산으로 안전하게 폴백한다. 영속 캐시의 필요성, 저장 키, 무효화 및 버전 호환 정책은 이번 RFC에서 결정하지 않으며 별도 제안으로 미룬다.

### 안정적인 summary 식별자

summary 내부의 안정적인 식별자는 컴파일러 실행 중 임시 ID가 아니라 정규화된 언어 수준 이름으로 구성한다.

- 모듈 ID는 import resolver가 확정한 정규 모듈 경로(패키지 이름과 점으로 구분한 하위 모듈 경로)다. `VirtualFile` ID, 파일 절대 경로, 모듈 처리 순서는 사용하지 않는다. import alias도 대상 모듈의 정규 이름으로 해소한다.
- 최상위 함수 ID는 `(모듈 ID, 함수 이름)`이다.
- 메서드 ID는 `(모듈 ID, 정규 대상 타입 이름, 메서드 이름)`이다. 구체 타입 인자로 특수화된 메서드는 정규 대상 타입 이름에 해당 인자까지 포함해 구별한다.
- 함수의 반환형, 소유권 인자 요약 등 선택 결과에 영향을 주는 데이터는 ID가 아니라 summary 값에 둔다. MIR 인덱스, Cranelift `FuncId`, span, 선언 순서는 ID로 사용하지 않는다.

이 식별자는 현재 프로세스의 Salsa 세션 안에서 증분 재사용을 위한 것이다. 모듈 경로 변경은 다른 모듈 ID로 취급한다. 프로세스 간 안정성이나 컴파일러 버전 간 호환성을 보장하지 않으며, 영속 캐시의 식별자·스키마 정책은 별도 결정으로 남긴다.

### DAG 전파

간선 방향을 두 종류로 구분한다. **import 간선** `importer → dependency` 기준으로 fixture는 `mod_24 → mod_23 → ... → mod_0`이다. **summary 전파 간선**은 반대인 `dependency → importer`이며 `mod_0 → mod_1 → ... → mod_24`다. 한 모듈이 import하는 모듈의 native summary는 해당 모듈의 선택 입력이다. `module_closure`가 제공하는 순서가 summary 전파 dependency-first 순서인지 DAG 테스트로 확인한 뒤 그 순서로 처리한다.

- 순환 import는 오류로 거부되므로 유효한 그래프는 DAG다. SCC 계산은 필요하지 않다.
- 모듈 요약은 dependency-first 위상 순서로 한 번 계산한다. 기존 전체 반복 경로와의 차등 비교가 일치함을 확인하기 전에는 단일 패스 결과를 채택하지 않는다.
- 현재 선택 로직의 key-set 수렴 조건을 요약 동치의 정의로 그대로 재사용하지 않는다. 네이티브 선택에 영향을 주는 전체 summary 값의 안정성을 정하고 비교한다.

import/dependency 그래프는 요약 입력으로 쓰고, 변경의 영향 집합은 역의존 간선으로 계산한다. 함수 호출 그래프는 더 좁은 영향 집합을 안전하게 증명할 때만 추가로 사용하며 두 그래프를 하나의 간선 의미로 취급하지 않는다.

### 변경 영향 전파

Salsa 입력 변경을 시작점으로 삼되, 입력 변경 자체만으로 모든 의존 모듈을 다시 계산하지 않는다.

1. 변경 모듈의 파싱·HIR·MIR 및 native summary를 계산한다.
2. 새 summary가 기존과 같으면 호출자에 대한 네이티브 선택 전파를 중단한다.
3. summary가 달라졌을 때만 역의존 모듈을 영향 집합에 넣고 dependency-first 순서로 필요한 요약을 갱신한다.
4. 요청 루트에 필요한 현재 span의 진단을 만든다.

방향상 예를 들면, 10k fixture의 검사 루트 `mod_24` 본문만 바뀌고 summary가 같다면 dependency인 `mod_0..mod_23`의 기존 prepared MIR/summary를 다시 계산하지 않고 입력으로 읽는다. `mod_0` 본문을 바꿔 summary가 달라지면 역의존 importer `mod_1..mod_24`로만 전파한다. summary가 같으면 해당 경계에서 전파를 멈춘다. 이 구분을 테스트 재계산 계수로 확인한다.

### 단계적 구현

첫 변경은 캐시 없이 DAG dependency-first 단일 패스와 기존 전체 반복 결과를 차등 비교한다. 단일 패스가 모든 진단·native export·루트 지원 결과에서 기존 결과와 같을 때만 DAG fast path를 선택한다. 하나라도 다르면 단일 패스를 쓰지 않고 기존 전체 반복 계산으로 폴백한다. 이후 모듈별 prepared MIR/native summary Salsa 쿼리와 영향 전파를 추가한다. 모든 단계에서 기존 전체 계산 경로를 비교 기준과 폴백으로 보존한다.

## Compatibility

공개 프로토콜, 응답 형식, 진단 코드·위치·패치, 함수의 네이티브 지원 여부는 바뀌지 않는다. MCP, LSP 및 CLI `check`의 공유 검사 결과는 기존 전체 계산과 같아야 한다. 외부 동작 변화는 응답 지연 감소뿐이다.

증분 캐시 결과는 전체 계산과 다를 때 사용할 수 없다. summary에 필요한 필드를 알 수 없거나 그래프/버전 불일치가 감지되면 전체 계산으로 폴백한다. self-healing 단일 파일의 첫 검사 기준 10ms와 10k 검사 Debug 100ms·Release 10ms 기준은 그대로 적용한다.

## Alternatives

- **전체 프로젝트 두 차례 선택 분석만 한 차례로 줄인다.** 현재 구현은 빈 `seen_native`로 시작한다. 첫 패스에서 export 키가 발견되면 종료 시 key set이 빈 초기값과 달라 불안정으로 보고, 두 번째 패스에서 같은 key set을 확인해 종료한다. 별도 그래프를 각각 도는 두 단계가 아니다. dependency-first DAG에서는 첫 패스 도중 앞선 dependency의 export를 뒤 importer가 읽을 수 있으므로 단일 패스 가능성이 있다. 단, 차등 검증에서 다르면 기존 반복을 유지해야 한다. 선택 분석을 한 차례로 줄여도 MIR 준비와 한 차례 분석 비용이 남으므로 Release 10ms 달성을 보장하지 않는다.
- **SCC 분할을 도입한다.** 순환 import가 오류로 거부되므로 유효 입력에 SCC가 없고, 분할은 비용만 추가한다.
- **`avocet_check`에서 native selection 검사를 생략한다.** 현재 `check`가 거부하는 네이티브 미지원 본문을 놓치고 CLI·MCP·LSP 결과 일치를 깨므로 채택하지 않는다.
- **시간 한도나 Debug allowance를 높이거나 성능 테스트를 건너뛴다.** 기준을 약화해 실제 Release 54.5ms 병목을 숨기므로 채택하지 않는다.

## Verification

1. 기존 전체 계산과 새 증분 계산의 진단, 패치 ID·편집, status, native export 및 루트 지원 여부를 차등 비교한다. DAG 단일 패스가 다르면 이를 fast path로 쓰지 않고 전체 반복을 유지한다. 같지 않으면 캐시 결과를 채택하지 않는다.
2. 간선 방향을 `importer → dependency`와 역방향 native-summary 전파 `dependency → importer`로 고정한다. 25모듈 fixture에서 `mod_24`는 `mod_23`을 import하는 검사 루트다. `mod_24` 본문 수정 시 dependency `mod_0..mod_23`의 요약은 재계산하지 않고, `mod_0`의 summary 변경 시 importer `mod_1..mod_24`만 영향 집합으로 전파되는지 계수로 검사한다. export signature 변경·추가·삭제, native 가능 여부 변경과 export 변화 없는 본문 수정도 포함한다.
3. 순환 import가 기존 오류로 거부되는지 확인하고, 순환 입력이 native summary 경로에 부분 결과를 남기지 않는지 검사한다. 다이아몬드 의존성과 한 경로의 native summary 변경, 모듈 추가·삭제·import 변경, 요약 불일치 폴백도 포함한다.
4. 안정 식별자가 모듈 처리 순서 및 파일 경로와 무관하고 정규 모듈·선언 이름에 따라 일관되는지 검사한다. 같은 이름의 서로 다른 모듈, 메서드의 대상 타입 및 특수화 타입 인자를 구별한다. 매 경우 MCP·LSP·CLI에서 같은 진단과 패치를 확인한다. 캐시 초기화, 동일 입력 재검사, 여러 번 수정, 오류가 있는 의존성, target/config 변경, 소스 위치가 이동한 변경에서도 오래된 요약·진단을 사용하지 않는다.
5. 단독 반복 측정과 CI 전체 실행에서 Debug의 100ms, Release의 10ms 10k MCP gate를 통과한다. 10k 편집의 p50 및 샘플 범위를 보고서에 남기고, self-healing 첫 `avocet_check`의 10ms gate도 통과한다. `cargo test --release`에서만 통과하는 것으로는 Debug CI gate를 완료 처리하지 않는다.
6. 전체 `native_codegen_diagnostics` 결과와 네이티브 지원 진단 회귀, strict allocation audit 및 CI의 Linux ASAN/LSAN을 통과한다. 성능 측정 중 계측 출력은 기본 실행에 포함하지 않는다.

## Implementation Notes

2026-12-30에 구현과 검증을 마쳤다. 현재 구조는 [설계 문서](../design/tooling/incremental-native-selection.md)에, 항목별 결과는 [검증 보고서](../reports/release-validation/rfc-0015-incremental-native-selection.md)에 있다. 구현하면서 제안과 달라진 점은 다음과 같다.

- **진단이 바뀌는 경우가 있다.** 차등 검증에서 MCP와 LSP가 다른 모듈의 제네릭 함수와 소유 매개변수를 쓰는 올바른 프로그램을 `E4017`로 거부하는 결함이 드러났다. MIR 하강을 CLI의 프로젝트 빌드와 같게 고쳤으므로 이런 입력의 진단은 바뀐다.
- **불일치 폴백이 없다.** 필요한 관계를 모두 Salsa 질의로 표현해, 요약이 없거나 순서가 어긋난 상태가 생기지 않는다. 전체 계산은 제네릭 본문이 있는 프로그램의 선택과 테스트의 비교 기준으로 쓴다.
- **Cranelift target은 입력이 아니다.** 검사는 항상 호스트를 대상으로 하므로 세션 안에서 바뀌지 않는다.

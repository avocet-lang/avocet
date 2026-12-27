# RFC-0016 — 증분 MCP 프로젝트 인덱스 재구성 비용 줄이기

- **상태:** Accepted
- **작성일:** 2026-12-20
- **관련 구성 요소:** `avocet-mcp` 프로젝트 인덱스, 패키지 manifest/workspace 해석, Salsa 가상 파일 데이터베이스

## Summary

`avocet_slice_context`가 프로젝트 인덱스를 다시 만들 때 모든 모듈의 패키지 의존성을 재해석하지 않도록 한다. DB 수명 동안 manifest와 lockfile을 바탕으로 한 workspace 해석 결과를 재사용하고, 모듈의 import 요약과 workspace 해석 입력이 그대로인 경우 기존 `VirtualDeps`를 재사용한다. 외부 파일 변경이나 workspace 입력을 확인할 수 없을 때는 캐시를 무효화하고 기존 전체 해석 경로를 사용한다.

이 변경은 공개 응답과 의미론을 유지하면서 10k slice-context Release 10ms 성능 기준을 충족하는 것을 목표로 한다. 기준 자체는 낮추지 않는다.

## Motivation

Release 10k fixture의 반복 측정에서 프로젝트 인덱스 재구성은 약 15.36–16.00ms였고 `slice_context` 탐색·토큰 패킹은 약 0.03ms였다. 재구성 안에서는 25개 모듈에 대한 `deps_for`가 각각의 누적 시간으로 약 14.04–14.85ms, Salsa 모듈 인덱스 쿼리가 약 0.10–0.17ms, 전체 심볼 인덱스 결합이 약 0.75–0.85ms였다. 10ms slice assertion은 인덱스 재구성 때문에 실패했다.

현재 [`McpServer::project_index`](../../crates/avocet-mcp/src/server.rs)는 index가 dirty하면 모든 등록 모듈에 `deps_for`를 호출한다. 패키지 경로에서 각 호출은 `discover_manifest`와 `resolve_workspace_offline`을 실행하고, 이후 `prepare_package_deps`가 import를 다시 걷는다. 본문만 수정되어 import 집합이 그대로인 다른 모듈도 같은 경로를 밟는다. 현재 측정은 이 작업을 합산한 값이며 manifest 탐색, workspace 해석, 패키지 의존성 준비의 개별 비중은 아직 나누어 측정하지 않았다.

RFC-0015는 네이티브 선택 요약을 최적화하지만, 이 slice 경로의 앞단인 프로젝트 인덱스 의존성 준비 비용을 다루지 않는다. 이 RFC는 해당 비용과 무효화 계약을 다룬다. 프로젝트 수준 캐시의 안정성은 import 요약만으로 보장되지 않는다. manifest, lockfile, package 경계 또는 모듈 파일 집합이 바뀌면 같은 import 문자열도 다른 대상으로 해석될 수 있다.

## Proposed Design

### Workspace 해석 캐시

`McpServer`가 보유한 세션 내 캐시에 manifest 탐색 결과와 `ResolvedWorkspace`를 저장한다. 캐시는 workspace 루트/manifest 경로 및 해석에 영향을 주는 입력 지문으로 구분한다. manifest와 lockfile은 실제 내용 또는 이를 대표하는 갱신 세대가 지문에 반영되어야 한다. 프로세스 사이에 저장하거나 MCP 세션별로 분리하지 않는다.

manifest·lockfile 변경, workspace 루트 변경, package 경계 변경, 캐시 입력을 확인할 수 없는 경우 해당 workspace 결과를 폐기하고 `discover_manifest`와 `resolve_workspace_offline`을 다시 수행한다. 외부 파일 추가·삭제가 모듈 해석 가능성에 영향을 줄 수 있으므로 workspace 파일 집합을 새로 읽는 경로에서는 관련 해석 상태도 무효화한다. 파일 변경을 감지할 수 없거나 지문이 불완전하면 캐시를 사용하지 않고 기존 전체 해석으로 폴백한다.

입력 지문 확인이 해석 캐시 자체의 이득을 상쇄하지 않는지 Release 프로파일로 확인한다. RFC 승인 후 구현 단계에서 Salsa 입력 세대, manifest/lock 내용 해시, workspace 재검색 시 명시적 세대 증가 중 가장 단순하고 정확한 조합을 확정한다. 어떤 방식을 택하든 외부 manifest·lock 변경이 감지되지 않은 채 오래된 workspace를 재사용해서는 안 된다.

### 모듈 의존성 입력 재사용

모듈별 의존성 캐시는 다음 정보를 함께 검증한다.

- 정규 모듈/파일 식별자와 파싱 결과의 import 요약
- workspace 해석 캐시의 세대 또는 동등한 입력 지문
- 해당 모듈의 resolver 결과, include 디렉터리 및 의존성 오류

본문 수정 뒤 import 요약과 workspace 지문이 같으면 기존 `VirtualDeps` Salsa 입력을 그대로 사용한다. import 집합이 바뀌면 해당 모듈의 의존성을 다시 해석하고, 바뀐 dependency edge와 그에 영향받는 import closure를 갱신한다. workspace 지문이 바뀌면 관련 모듈의 의존성을 재검증한다. 오류 결과도 유효한 입력과 함께 캐시할 수 있지만, 오래된 오류를 유지하지 않도록 같은 무효화 조건을 적용한다.

캐시 적중은 dependency-first 모듈 인덱스 입력, import 대상, 진단 결과, include 경로가 기존 전체 재계산과 같아야 한다. 불완전하거나 모순된 의존성 요약은 재사용하지 않는다.

### 요청 직렬화와 수명

캐시는 `McpServer`/Salsa DB 수명에 귀속된다. 현재 HTTP 경로는 공유 상태 `Mutex` 안에서 요청을 처리하고 stdio 경로는 mutable server를 순차 사용하므로, 캐시 접근은 해당 서버 상태 변경과 함께 직렬화된다. 별도 캐시 잠금이나 부분 갱신 side table을 추가하지 않는다. HTTP 세션들은 한 서버 인스턴스를 공유하며, 프로세스가 끝나면 캐시도 사라진다.

### 성능 목표와 단계

10k slice-context 전체 호출은 Release에서 10ms 미만이어야 한다. `deps_for`를 줄인 뒤에도 심볼 인덱스 결합 약 0.8ms, 모듈 쿼리 및 호출 오버헤드가 남으므로 단순히 캐시 적중만 확인해서 완료 처리하지 않는다. 전체 p50과 측정 범위를 재고, CI 노이즈에 견딜 수 있는 여유를 확인한다.

첫 단계에서 manifest 탐색, workspace 해석, `prepare_package_deps`, index build, slice 탐색/패킹을 각각 계측한다. 다음 단계에서 workspace cache와 모듈 의존성 재사용을 적용하고, 각 단계의 시간 및 전체 기준을 다시 잰다. 계측은 기본 실행에서 출력하지 않는다.

## Compatibility

MCP tool schema, 응답, 진단 및 slice 결과는 바뀌지 않는다. workspace나 module import 해석이 바뀌면 기존 전체 해석 경로와 같은 결과를 내야 한다. 불확실한 캐시 상태에서의 폴백은 지연만 늘릴 수 있으며 결과를 바꾸지 않는다.

## Alternatives

- **`slice_context` 탐색·패킹을 최적화한다.** 측정상 해당 구간은 약 0.03ms이므로 10ms 실패 원인을 해결하지 못한다.
- **전체 workspace 해석을 캐시하되 모듈별 의존성 준비는 매번 수행한다.** manifest/workspace 비용은 줄이지만 `deps_for`에 측정된 반복 비용을 모두 해소한다는 보장이 없으므로 모듈별 재사용도 함께 다룬다.
- **import 집합만으로 `VirtualDeps`를 재사용한다.** workspace나 package 경계가 바뀌면 같은 문자열의 import가 다른 대상이 될 수 있어 안전하지 않다.
- **파일 변경 시 인덱스 전체를 다시 만든다.** 구현은 단순하지만 모듈별 의존성 재사용을 포기해 측정된 병목을 그대로 남긴다.
- **성능 assertion을 완화한다.** 목표를 낮추면 관찰된 병목을 해결하지 못하므로 채택하지 않는다.

## Implementation Questions

- manifest·lock과 해석된 package manifest의 파일 내용을 fingerprint로 사용한다. manifest 탐색은 요청 epoch 안에서 디렉터리별로 공유하고, workspace 재검색은 scan generation을 올린다. 파일 구성 또는 resolver 결과를 확인할 수 없으면 cache를 재사용하지 않는다.
- 현재 in-memory virtual buffer가 디스크 소스 내용보다 우선한다. `load_workspace_dir` 재검색에서 사라진 파일과 resolver-loaded 파일 중 현재 import closure에서 도달할 수 없는 파일을 인덱스에서 제거한다.
- import 요약은 서버 cache에 두고 소스 입력이 바뀔 때 무효화한다. `prepare_package_deps`가 반환한 closure의 의존성 입력을 모두 cache에 채워 repeated index rebuild에서 dependency walk를 건너뛴다.

## Verification

1. Release 10k fixture에서 `deps_for` 하위 단계, module query, global index build, slice 탐색·패킹 및 전체 latency를 각각 측정한다.
2. 본문 변경(import 불변), import 추가·삭제·대상 변경, workspace/manifest/lock 변경, package 경계 변경, 파일 추가·삭제에서 cache 결과와 전체 재계산의 `VirtualDeps`, index 및 slice 결과를 비교한다.
3. 잘못된 import와 workspace 해석 오류가 변경 후 갱신되는지, 오래된 오류나 모듈 핸들이 캐시에 남지 않는지 확인한다.
4. 동일한 서버 인스턴스의 반복 MCP 요청과 순차 LSP 변경에서 일관성을 검사하고 프로세스 재시작 뒤 상태가 이어지지 않는지 확인한다.
5. W7 10k slice-context Debug 100ms·Release 10ms assertion을 통과하고 p50을 기록한다. 전체 workspace 테스트와 문서 검사를 실행한다.

구현 검증: Debug 및 Release `avocet-mcp` 전체 테스트와 W7 gate는 통과했다. Windows Release p50은 incremental check 2.11ms, incremental slice 1.74ms였다. 전체 workspace 테스트는 MCP/LSP 변경 범위 밖의 `avocet-cli/tests/async_frames_and_timeouts_e2e.rs::check_reports_operations_unavailable_in_an_async_frame` 진단 수 assertion에서 실패했고, 단독 재실행에서도 재현되었다.

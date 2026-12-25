# Hotfix 계획

hotfix 계획은 정식 로드맵이나 다음 patch 일정을 기다리지 않고 처리할 긴급 수정의 범위, 근거, 구현 순서와 완료 조건을 기록한다. 구현 설계 자체를 새로 정의하지 말고, 필요한 명세·설계 문서를 확인해 링크한다.

## 계획 파일 작성

1. [`template.md`](template.md)를 복사한다.
2. 파일 이름은 `YYYY-MM-DD-<주제>.md`로 정하고, 주제는 소문자와 하이픈으로 쓴다.
3. 재현 절차와 현재 결과를 기록하고, 예상 결과 및 원인 판단의 근거를 구분한다.
4. 변경 대상과 필요한 명세·설계·테스트를 식별하고, 작고 검증 가능한 구현 단계로 나눈다.
5. 관련 백엔드와 회귀 범위를 포함한 완료 조건을 적는다. 아직 확인하지 않은 결과를 완료로 표시하지 않는다.
6. hotfix가 끝나면 실제 변경과 검증 결과를 계획에 반영하고, 장기 작업은 해당 마일스톤이나 백로그로 옮긴다.

## 계획 목록

| 계획 | 범위 | 상태 |
| --- | --- | --- |
| [탈출 분석이 호출의 `Borrowed` 인자를 비탈출로 오판해 스택 승격하는 결함](2026-12-26-escape-analysis-borrowed-call-args.md) | `mut` 매개변수·외부 호출 등으로 보관되는 `Borrowed` 인자를 `escape.rs`가 `StackStructInit`/`StackListInit`으로 승격해 Use-After-Return(`0xC0000005`/`0xC0000374`)을 일으키는 결함 (`gui` `examples/m7` `VirtualTable` 포함, 전체 백엔드 공통) | 완료 |
| [교차 모듈 제네릭 특수화에서 자기 모듈 정규화 타입 누락(`E4017`)](2026-12-26-cross-module-self-qualified-types.md) | 외래 타입 필드가 제네릭 정의 모듈의 타입(`gui.event.Key`)을 정규화 이름으로 참조할 때 `ReleasePlanner` 조회 실패로 발생하는 `E4017` 및 트레이트 구현 메서드 `Owned` 승격 연쇄 `E4017` (`m4`·`m6`) | 완료 |
| [라이브러리 패키지 빌드 정식 지원 (`avocet build` / `--release`)](2026-12-26-library-package-build.md) | `src/lib.avo` 라이브러리 패키지의 Debug(Cranelift)·Release(LLVM) 전체 모듈 컴파일, 객체 캐시 갱신 및 정적 라이브러리 산출물 생성 지원 | 완료 |
| [구조체 필드를 인덱스로 쓰는 리스트 원소 대입](2026-12-25-field-index-list-write.md) | 리스트·맵 인덱스 정규화, 중첩 변경 대상 일반화 및 네이티브 코드 생성·소유권 검증 | 완료 |
| [네이티브 구조체 필드 갱신과 리스트 인덱싱 지원](2026-12-22-restore-revision-native-codegen.md) | restore_revision 예제의 E4017 원인 조사와 네이티브 코드 생성 수정 | 완료 |
| [네이티브 내장 타입의 Optional 지원 및 소유권 처리 결함 수정](2026-12-22-native-builtin-optional-support.md) | `Duration?`·`Instant?`의 E4017과 옵션·`Result` 상자의 누수 수정, 내장 타입 지원 조사 | 완료 |
| [제네릭 본문의 동등 비교](2026-12-23-generic-equality-instantiation.md) | 제네릭 `impl` 메서드의 `==`와 제네릭 함수의 `T? == none`이 E4001로 거부되는 회귀. `arena.avo` 검사 실패 포함 | 완료 |
| [중첩 제네릭 타입의 `>>`](2026-12-23-nested-generic-closing.md) | `Gen<Gen<i64>>`의 닫는 괄호를 시프트로 읽는 E1025 | 완료 |
| [왼쪽 `none`과 `Result` 비교](2026-12-23-equality-operand-typing.md) | `none == x`의 E4017, `Ok(1) == Err("e")`의 `<error>` 진단 | 완료 |
| [`Pool<Id<T>>` 코드 생성](2026-12-23-pool-of-id-native-codegen.md) | `check` 통과 뒤의 Cranelift 검증 오류를 E4017로 진단 | 완료 |
| [0.1.6 풀·`[str]` 실행 속도 회귀](2026-12-25-value-storage-performance-regressions.md) | `0.1.5` 대비 LLVM 11~33%, Cranelift 6~56% 회귀의 커밋별 원인(런타임 감사 분기, `RFC-0023` 중복 분기, Cranelift descriptor 호출 지점, 지연 해제 경유)과 수정. LLVM은 모두 `+3%` 안, Cranelift 2건 잔여 | 완료 |
| [고정 객체 해제](2026-12-25-pinned-object-release.md) | `ffi.pin`한 레코드·튜플·enum·옵션 상자를 지연 해제 경로가 고정 중에 해제(heap-use-after-free, `0.1.5`부터)하고, FBIP 재사용 경로와 상자 원소 리스트가 보류하지 않아 누수되고, LLVM 쓰기 시 복사가 제자리에서 고치는 결함. 두 백엔드 공통 | 완료 |
| [동등 비교 테스트 기대값](2026-12-23-equality-test-expectations.md) | 구현과 어긋난 테스트 3개와 옵션 `==`의 LLVM 전환 | 완료 |
| [가져온 구조체의 `invariant` 검사 누락](2026-12-25-imported-struct-invariant.md) | 다른 모듈의 구조체를 리터럴로 만들 때 `E3014`가 발생하지 않고 잘못된 값으로 계속 실행되는 결함. JIT·Debug·LLVM Release 공통 | 완료 |

hotfix 계획은 [개발 로드맵](../roadmap/README.md)의 버전별 계획을 대체하지 않는다. 공개 의미론이나 내부 설계가 바뀌면 일반 문서 정책에 따라 명세·설계 문서도 함께 갱신한다.

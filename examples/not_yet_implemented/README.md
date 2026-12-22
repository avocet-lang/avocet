# 아직 네이티브 백엔드에서 실행할 수 없는 예제

이 폴더의 소스는 Avocet 문법·타입 검사를 통과할 수 있지만, 현재 네이티브 코드 생성 경로가 필요한 연산이나 값을 지원하지 않아 `E4017`로 컴파일이 거부되는 사례다. 예제는 컴파일 실패가 의도되어 있으며, 실패를 무시하거나 다른 진단으로 바꾸지 않는다.

| 소스 | 빠진 백엔드 지원 | 예상 진단 |
| --- | --- | --- |
| [restore_revision.avo](restore_revision.avo) | 문서의 현재 구조체 필드에 이력 리스트에서 선택한 구조체 값을 대입 | `E4017` |
| [async_await.avo](async_await.avo) | 가변 매개변수와 맵을 보유하는 비동기 프레임 및 `await` 실행 | `E4017` |
| [mutable_index_arguments.avo](mutable_index_arguments.avo) | 동적 리스트 인덱스로 선택한 두 필드에 대한 비지역 가변 인자 접근 | `E4017` |

재현은 저장소 루트에서 파일별로 실행한다.

```sh
avocet check examples/not_yet_implemented/restore_revision.avo
avocet check examples/not_yet_implemented/async_await.avo
avocet check examples/not_yet_implemented/mutable_index_arguments.avo
```

이 예제는 언어 명세상 금지된 코드를 모은 것이 아니다. `E4017`이 사라지고 각 파일이 정상 실행될 때 이 목록에서 제거한다. 백엔드 지원 범위와 그 밖의 제한은 [언어 명세의 현재 백엔드 제한](../../docs/spec/avocet-spec.ko.md#현재-백엔드-제한-사항)과 [beta.4 검증 보고서](../../docs/reports/release-validation/v0.1.0-beta.4-release-validation.md#5-known-limitations)에 기록한다.

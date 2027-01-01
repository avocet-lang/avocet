---
title: 표준 라이브러리 API 호환성
id: DESIGN-STD-001
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2027-01-02
related: [QUALITY-CONF-001, DESIGN-STD-002]
---

# 표준 라이브러리 API 호환성

## Overview

이미 공개한 API를 깨지 않고 표준 라이브러리를 확장하는 규칙이다. 개별 API의 계약은 [명세](../../spec/avocet-spec.ko.md)와 [표준 라이브러리 문서](../../../stdlib/README.md)에 있다.

## Invariants

공개 계약에는 다음이 모두 포함된다. 하나라도 바꾸면 호환성 변경이다.

- 한정 이름, 인자와 반환 타입, 제네릭 제약, 동기·비동기 여부
- 공개 필드와 enum variant
- 빈 입력, EOF, 값의 순서, 기본 제한 시간과 크기 한도, 취소 후 상태
- 호출자가 분기에 쓰는 오류 접두사
- 지원 타깃과 WIT 시그니처

## Design Principles

1. **새 의미는 새 이름으로 추가한다.** 기존 `net.read`의 `[i64]`, `http.request_bytes`의 결과 튜플, `db.query`의 텍스트 행, `process.run`의 인자 순서는 유지한다. 내부 구현은 공유할 수 있다.
2. **늘어날 타입은 생성 함수와 접근자로 공개한다.** 사용자가 모든 필드를 쓰게 하면 필드 추가가 호환성을 깬다. `Url`, `ProcessOutput`, `IoError`, `JsonError`의 현재 공개 필드는 유지 대상이다.
3. **실패는 종류와 설명을 함께 준다.** 새 오류 타입은 분기용 종류와 표시용 메시지를 나눈다. OS가 만든 메시지는 표시용이다.
4. **바이트는 `[u8]`로 통일한다.** 새 바이너리 API는 `[u8]`를 사용한다.
5. **예외는 릴리스 단위로 결정한다.** 계약을 지킬 수 없으면 재현, 영향받는 호출, 대안, 이관 예제를 남기고 결정한다.
6. **실행할 수 있을 때 공개한다.** 구현 예정 기능을 선언만 먼저 올리지 않는다.

## Interfaces and Contracts

모듈을 확장할 때 먼저 정해야 하는 내용이다.

| 모듈 | 확장 전에 정할 계약 |
| --- | --- |
| `std.fs` | 덮어쓰기, 원자성, 내구성을 별도 계약으로 나눈다. 실패 후 남는 파일의 상태를 적는다. |
| `std.net`, `std.http` | 부분 읽기와 쓰기, 이미 보낸 바이트, 취소 후 재사용, 반복 헤더, 서버 종료 순서 |
| `std.url`, `std.mime` | 정규화와 원문 보존을 구분한다. 확장자 추가는 기존 `none`을 바꾸므로 변경 기록에 적는다. |
| `std.process`, `std.env` | 정상 종료와 시그널의 구분, 스트림 동시 수집, 자식 트리의 범위 |
| `std.time`, `task` | 새 API는 `Duration`을 받는다. 호출별 한도와 전체 기한을 나눈다. 벽시각과 단조 시계를 섞지 않는다. |
| `std.json` | 엄격 디코딩을 유지한다. 알 수 없는 필드, 기본값, 명시적 `null`은 별도 정책 API로 다룬다. |
| `std.db` | NULL과 타입 있는 값의 구분, 드라이버별 오류, 연결 반환 후 정리 |
| `std.collections`, `std.arena` | 순회 순서, 순회 중 변경, ID의 수명 |
| `std.par`, `std.tensor` | 저장 장치, 실행 장치, CPU 전환 정책을 각각 적는다. 형상과 허용 오차를 정한다. |

새 API는 실제 호출 예제, 기준 입력과 결과, 타깃별 제한, 기존 API의 회귀 테스트를 함께 제공한다.

## Testing and Verification

- 선언과 구현의 일치: [선언과 내장 구현의 연결](declarations-and-bindings.md#연결-검사)
- 선언과 생성 문서의 일치: [`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs)
- 네트워크, JSON, 프로세스, 파일: `crates/avocet-cli/tests/std_*_e2e.rs`, [`stdlib_subprocess_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_subprocess_e2e.rs)
- API별 계약의 테스트 유무: [`stdlib_api_coverage_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs), [집계 결과](../../reports/stdlib-api-coverage.md)
- 공개 예제: [`verify_freeze_examples.py`](../../../tests/verify_freeze_examples.py)

## Implementation Status

기존 API에는 위 규칙을 적용했다. 공개 심볼 목록을 릴리스 사이에 자동으로 비교하는 검사는 없다.

## Known Limitations

공개 심볼이 릴리스 사이에 바뀌었는지는 사람이 비교한다.

## Related Documents

[확장 후보](../../roadmap/backlog.md#표준-라이브러리) · [0.1.0 동결 전 검토 원문](../../archive/historical-plans/stdlib-api-review-before-v0.1.0-freeze.md)

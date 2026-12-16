---
title: Avocet 문서 관리 정책
id: POLICY-DOC-001
type: policy
status: active
implementation: complete
since: v0.1.1
last-reviewed: 2026-12-16
related: []
---

# 문서 관리 정책

## 분류

문서 하나는 질문 하나에 답한다. 내용이 두 분류에 걸치면 문서를 나누고 서로 링크한다.

| 폴더 | 적는 내용 | 적지 않는 내용 |
| --- | --- | --- |
| `spec/` | 프로그램과 도구가 지켜야 하는 공개 계약 | 구현 방법, 일정 |
| `architecture/` | 구성 요소의 책임, 의존 방향, 데이터 흐름 | 개별 알고리즘의 세부 |
| `design/` | 현재 유효한 내부 설계와 불변 조건 | 변경 이력, 측정 결과 |
| `rfcs/` | 변경 제안과 당시의 논의 | 승인 후 바뀐 현행 설계 |
| `adr/` | 되돌리는 비용이 큰 결정과 그 이유 | 사소한 구현 선택 |
| `roadmap/` | 목표, 작업 항목, 완료 조건, 상태 | 알고리즘, 자료 구조, 버그 분석 |
| `guides/` | 사용과 기여 방법 | 전체 옵션 목록 |
| `reference/` | 명령, 진단, 타깃, 형식의 조회용 정보 | 단계별 학습 설명 |
| `quality/` | 통과해야 하는 기준과 검증 방법 | 특정 시점의 결과 |
| `reports/` | 특정 시점에 검증하고 측정한 결과 | 앞으로 적용할 기준 |
| `archive/` | 더 이상 현행이 아닌 계획과 기록 | 현행 규칙 |

테스트가 실행하는 `.avo` 예제와 패키지는 문서가 아니라 소스이므로 루트 [`examples/`](../examples/README.md)에 둔다.

## 운영 원칙

이 표는 루트 [`AGENTS.md`](../AGENTS.md)의 문서 정책이 따르는 원본이다.

| 원칙 | 적용 |
| --- | --- |
| Single Source of Truth | 같은 규칙을 두 문서에 정의하지 않는다. 한 곳에 쓰고 나머지는 링크한다. |
| Specification First | 언어 의미론을 바꾸는 변경은 영문·한국어 명세를 함께 고친다. |
| Design First | 주요 내부 구조를 바꾸기 전에 관련 설계 문서를 검토하고 고친다. |
| Traceability | 설계 문서에 명세, 소스, 테스트 링크를 둔다. |
| No Implicit Changes | 명세나 설계와 어긋나는 변경을 설명 없이 넣지 않는다. |
| Backend Consistency | 공통 의미론과 내부 계약을 관련된 모든 백엔드에 적용한다. |
| Documentation as Code | 문서는 코드와 같은 커밋과 리뷰로 관리하고 CI에서 검사한다. |
| Evidence-based Status | 테스트나 보고서 없이 `complete`나 `verified`로 바꾸지 않는다. |
| No Design in Milestones | 마일스톤에 새 설계를 정의하지 않고 설계 문서를 링크한다. |
| Conflict Resolution | 명세, 설계, 구현이 다르면 어느 쪽이 맞는지 밝히고 고치거나 [기술 부채](roadmap/technical-debt.md)에 기록한다. |

## 변경 절차

언어 의미론, 메모리 관리, ABI, 새 백엔드처럼 영향이 큰 변경은 RFC에서 시작한다. 승인되면 결정 이유를 ADR에 남기고, 명세 → 아키텍처 → 설계 → 마일스톤 순서로 반영한 뒤 구현한다. 검증 결과는 보고서로 남긴다.

버그 수정은 관련 명세와 설계를 확인하고 코드와 회귀 테스트를 고치는 것으로 충분하다. 원인이 설계의 빈틈이면 설계 문서도 고친다.

## 파일 이름

- 소문자와 하이픈을 쓴다. 이름만 보고 주제를 알 수 있어야 한다. `plan.md`, `notes.md`처럼 대상이 없는 이름은 쓰지 않는다.
- 폴더가 이미 말하는 분류는 이름에 반복하지 않는다.
- 보고서는 `<버전 또는 주차>-<주제>.md`다. 버전이 있으면 버전을 먼저 쓴다.
- RFC와 ADR은 네 자리 번호를 붙이고 번호를 재사용하지 않는다.
- 번역본은 `.ko.md`처럼 언어를 확장자 앞에 붙인다.

## 메타데이터

`architecture/`, `design/`, `adr/`, `quality/`의 문서(`README.md` 제외)에는 YAML front matter를 둔다.

| 키 | 값 |
| --- | --- |
| `title` | 문서 제목 |
| `id` | 저장소 전체에서 유일한 ID. 예: `DESIGN-MEM-001` |
| `type` | `policy`, `architecture`, `design`, `adr`, `quality` |
| `status` | `draft`, `review`, `active`, `deprecated`, `superseded` |
| `implementation` | `not-started`, `partial`, `complete`, `verified`, `not-applicable` |
| `since` | 처음 적용한 버전 |
| `last-reviewed` | 구현과 대조한 날짜(`YYYY-MM-DD`) |
| `related` | 관련 문서의 ID 목록. RFC는 `RFC-0001`처럼 쓴다. |

`status`는 문서의 상태이고 `implementation`은 코드의 상태다. `verified`는 테스트가 설계를 확인한다는 뜻이며, 본문의 검증 절에 그 테스트를 적는다.

## 본문 형식

[템플릿](templates/README.md)을 사용한다. 설계 문서는 `Invariants`, `Implementation Status`, `Related Documents` 절을 반드시 두고, 나머지 절은 쓸 내용이 있을 때 템플릿 순서로 둔다. 빈 절이나 "추후 작성" 문구만 있는 문서는 만들지 않는다.

## 자동 검사

저장소 루트에서 다음 명령을 실행한다. CI도 같은 명령을 실행한다.

```sh
python tools/check-docs.py
```

검사 대상은 저장소의 모든 Markdown 상대 링크와 제목 앵커, 필수 메타데이터와 허용 값, 문서 ID 중복, `related`가 가리키는 ID, 설계 문서의 필수 절, 폴더 `README.md`의 누락된 항목이다. 예제 실행과 명세 버전 동기화는 [기존 테스트](quality/language-conformance.md)가 검사한다.

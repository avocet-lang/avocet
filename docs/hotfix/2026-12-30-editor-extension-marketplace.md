# Hotfix: 에디터 확장이 마켓플레이스에 배포되지 않음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-30`

## 문제

### 현재 동작

[릴리스 워크플로](../../.github/workflows/release.yml)는 VS Code·Cursor 확장의 `.vsix` 파일을 GitHub Releases에 올린다. Visual Studio Marketplace와 Open VSX에 배포하는 단계는 없으며, [설치 안내](../guides/installation.md)는 파일을 받아 직접 설치하도록 안내한다.

이 작업은 철회한 [RFC-0006](../rfcs/0006-self-hosting-compiler.md#철회에-따른-작업-이관)에서 옮겼다.

### 기대 동작

- 에디터의 확장 검색에서 설치하고 업데이트를 받을 수 있다.
- 확장 버전이 릴리스 버전과 같다.

### 재현

릴리스 워크플로의 `package-vscode-extension`과 `publish` 작업을 본다. 마켓플레이스 배포가 없다.

## 영향과 원인

- 영향받는 사용자: VS Code와 Cursor 사용자.
- 원인 판단: 배포 단계를 구현하지 않았다. 마켓플레이스 등록 여부는 외부에서 확인하지 않았다.
- 명세상 제한인지 구현 결함인지: 새 배포 채널.

## 범위

### 포함

- Visual Studio Marketplace와 Open VSX의 등록 정보, 배포 단계와 설치 안내

### 제외

- 확장의 기능 변경
- 다른 에디터의 확장

## 관련 계약과 설계

- 기준: [릴리스 기준](../quality/release-criteria.md)
- 확장: [`tools/vscode-avocet`](../../tools/vscode-avocet/README.md)
- 기존 회귀 테스트: `release_editor_servers_and_vsix_e2e`

## 수정 계획

1. [ ] 선행 조건: 게시자 이름과 계정, 공개를 승인받는다. 현재 `package.json`의 `publisher`가 최종 이름인지 확인한다.
2. [ ] 마켓플레이스가 요구하는 설명, 아이콘, 라이선스를 확인해 채운다.
3. [ ] 시험 배포로 설치, 업데이트, 제거를 확인한다.
4. [ ] 릴리스 워크플로와 설치 안내에 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 패키지 | `release_editor_servers_and_vsix_e2e` | 실패 0건 | 미실행 |
| 설치와 업데이트 | VS Code와 Cursor의 새 프로필 | 검색, 설치, 업데이트, 제거 성공 | 미실행 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 게시자 이름은 바꾸기 어렵다. 첫 배포 전에 확정한다.
- 문제가 있으면 해당 버전을 내리고 `.vsix` 설치를 안내한다.

## 결과

등록만 했다. 워크플로를 확인했으며 수정은 하지 않았다.

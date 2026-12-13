# Week 84 RC 배포 준비 점검

## 판정

`v0.1.0-rc.1`을 발행하지 않았다. 마일스톤은 Week 83에서 필수 Feature Freeze 및 교차 백엔드 릴리스 게이트를 모두 통과한 뒤 Week 84 RC를 배포하도록 정한다. [Week 83 RC 기록](week83-rc-gate.md)은 LLVM 오브젝트 실행·백엔드 비교, 그래프 peak-memory, 필수 데모 전체 조합, macOS·Windows 검증, 핵심 API 커버리지와 현재 프롬프트 AI 측정이 남았다고 명시한다. 이 차단 조건을 건너뛰고 RC를 발행하면 마일스톤의 릴리스 계약과 어긋난다.

## 배포 및 병합 상태

- 현재 체크아웃은 `develop-id128`의 `97ed48b`다. 로컬 remote-tracking 상태상 개발 브랜치는 `origin/develop-id128`보다 두 커밋 앞서 있고, 로컬 `main`은 `origin/main`보다 한 커밋 앞서 있다. 원격을 확인하지 못했으므로 실제 원격 브랜치 상태는 확정할 수 없다.
- 로컬에 `v0.1.0-rc.1` 태그는 없다. 원격 태그 존재 여부도 조회를 완료하지 못했다.
- `.github/workflows/release.yml`은 `v*` 태그 푸시로 릴리스 검증, Linux·macOS·Windows 패키징, GitHub Release 게시를 시작한다. 현재 `gh auth status`는 저장된 GitHub 토큰이 유효하지 않다고 보고했고, `git ls-remote origin`은 `github.com` DNS 해석 실패로 중단됐다. 릴리스 workflow를 시작하거나 게시 상태를 확인하지 못했다.
- Week 84 표는 Homebrew·Cargo·WinGet 설치 경로와 `avocet-spec.md` v1.0 초안을 명시하지만, 현재 release workflow는 플랫폼별 압축 패키지와 VS Code 확장만 GitHub Release에 올린다. 패키지 채널 리허설은 Week 93에 배치되어 있고 현재 공식 압축 명세는 v0.4.14다. 채널별 배포 구현 및 명세 초안 버전은 RC 준비 시 명확히 조정해야 한다.
- 버전 정리 후 workspace 버전은 `0.1.0`이다. `tools/package-release.py`는 전달된 tag가 workspace 버전과 정확히 일치해야 통과하므로, `v0.1.0-rc.1` 패키지를 만들려면 RC 버전을 다시 지정하거나 RC 패키지와 최종 버전의 관계를 별도 설계해야 한다.
- 요청한 no-fast-forward 병합은 RC 배포가 끝난 뒤 수행하는 조건부 단계이므로 실행하지 않았다. 현재는 배포가 완료되지 않았다.

## 재개 조건

1. Week 83 RC 기록의 필수 미완료 게이트를 검증하고, 통과 근거를 해당 보고서와 마일스톤에 갱신한다.
2. 네트워크가 복구되고 GitHub 자격 증명이 유효한 환경에서 `origin/main`, `origin/develop-id128`, `v0.1.0-rc.1` 태그 상태를 확인한다.
3. RC 배포 후 모든 플랫폼 패키지와 GitHub Release 게시가 성공했음을 확인한다.
4. 그때 요청한 `--no-ff` 방식으로 현재 개발 브랜치를 `main`에 병합한다.

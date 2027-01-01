# 릴리스 절차

배포 조건은 [릴리스 기준](../../quality/release-criteria.md)에 있다. 이 문서는 순서를 설명한다.

## 1. 버전을 맞춘다

- 루트 `Cargo.toml`의 버전과 `Cargo.lock`
- `tools/vscode-avocet/package.json`의 버전
- 공개 계약이 바뀌었으면 영문과 한국어 압축 명세의 버전
- `CHANGELOG.md`의 새 항목과 날짜
- `docs/guides/installation.md`의 버전과 파일 이름

## 2. 게이트를 기록한다

`develop`을 `main`에 병합하고 [로컬 테스트](../../quality/testing-strategy.md#로컬-테스트)로 오류를 먼저 찾은 뒤 푸시해 CI를 실행한다. CI가 재지 않는 [속도 측정](../../quality/testing-strategy.md#속도-측정)도 실행한다. 결과를 `docs/reports/release-validation/<버전>-release-gate.md`에 적고, `docs/roadmap/releases/<버전>.md`의 상태를 고친다.

언어 기능의 성능은 이전 릴리스와 후보를 같은 호스트에서 비교한다. 두 버전의 Release CLI와 각 CLI에 맞는 런타임 디렉터리를 준비한 뒤 실행한다.

```powershell
.venv\Scripts\python.exe tests/benchmarks/language_features/compare_releases.py `
  <이전-릴리스-디렉터리> <후보-릴리스-디렉터리> `
  "C:\Program Files\LLVM\bin\clang.exe" `
  artifacts\release-benchmark-<버전> `
  --baseline-revision v<이전-버전> --candidate-revision <후보-커밋>
```

`results.json`을 릴리스 게이트의 근거로 보존한다. 각 입력의 출력·체크섬이 다르면 비교는 실패한다. 성능 결과에는 입력별 샘플 분포, 시작 비용 보정 후 변화율, 두 빌드의 LLVM 함수 수가 포함된다.

## 3. 패키지를 미리 확인한다

```sh
python tools/package-release.py <타깃> --smoke
```

타깃을 생략하면 이 컴퓨터의 타깃을 쓴다. 아카이브를 임시 폴더에 풀어 버전, 인라인 테스트, GPU 커널을 포함한 Release 빌드와 실행, `println` 실행 파일의 크기(1,000,000바이트 이하)를 확인한다. CI도 Linux, macOS, Windows에서 같은 검사를 실행한다.

## 4. 태그를 올린다

CI가 통과한 커밋에 `v<버전>` 태그를 만들고 푸시한다. [`release.yml`](../../../.github/workflows/release.yml)이 게이트를 다시 실행하고, 다섯 플랫폼의 아카이브와 VS Code 확장을 만들어 GitHub Release에 올린다.

이미 공개한 태그는 옮기지 않는다. 공개한 뒤 문제를 찾으면 다음 패치 버전으로 고친다.

## 5. 배포한 파일을 확인한다

아카이브와 체크섬이 모두 있는지 확인하고, 하나를 내려받아 [설치 확인](../installation.md#설치-확인)을 따라 실행한다. 끝나면 [마일스톤](../../roadmap/milestone-0.1.md)을 다음 작업으로 바꾼다.

# `avocet pkg` 사용 안내

`avocet pkg`는 패키지를 만들고, 의존성을 `Avocet.toml`에 기록하고, 해석한 의존 그래프를 `Avocet.lock`에 고정합니다. 이 문서는 작업 순서와 각 하위 명령의 동작을 설명합니다. 옵션 목록은 [CLI 레퍼런스](../reference/cli.md#pkg), 매니페스트의 표와 키는 [`Avocet.toml` 표준](../spec/package-manifest.ko.md)이 기준입니다.

## 하위 명령 한눈에 보기

| 하위 명령 | 하는 일 | 파일 변경 |
| --- | --- | --- |
| `pkg init` | 새 패키지의 매니페스트와 진입 파일을 만든다. | `Avocet.toml`, `src/main.avo` 또는 `src/lib.avo` |
| `pkg add` | 의존성을 추가하거나 바꾸고 잠금 파일을 갱신한다. | `Avocet.toml`, `Avocet.lock` |
| `pkg remove` | 직접 의존성을 제거하고 잠금 파일을 갱신한다. | `Avocet.toml`, `Avocet.lock` |
| `pkg update` | Git 의존성을 새 버전 태그로 갱신한다. | `Avocet.lock` |
| `pkg lock` | 의존 그래프를 해석해 잠금 파일을 쓰거나 검사한다. | `Avocet.lock`(`--check`이면 없음) |
| `pkg tree` | 해석한 의존 트리를 출력한다. | 없음(Git 의존성의 소스를 받을 수 있음) |
| `pkg publish` | 로컬 디렉터리 레지스트리에 패키지 버전을 등록한다. | 레지스트리 디렉터리 |

## 매니페스트를 찾는 방법

`add`, `lock`, `tree`, `publish`는 `--manifest-path <PATH>`로 대상을 고릅니다. 생략하면 현재 디렉터리에서 시작합니다.

- `PATH`가 `Avocet.toml` 파일이면 그 파일을 씁니다.
- 디렉터리이거나 다른 파일이면 그 위치부터 상위 디렉터리로 올라가며 처음 만나는 `Avocet.toml`을 씁니다.
- 없는 경로면 상위 디렉터리를 찾지 않고 `path '...' does not exist` 오류로 끝납니다.
- 끝까지 찾지 못하면 `could not find Avocet.toml ...` 오류로 끝납니다.

따라서 `--manifest-path checkout`과 `--manifest-path checkout/Avocet.toml`은 같은 매니페스트를 가리킵니다.

## 새 패키지 만들기: `pkg init`

```sh
avocet pkg init hello            # 실행 패키지: hello/src/main.avo
avocet pkg init pricing --lib    # 라이브러리 패키지: pricing/src/lib.avo
avocet pkg init --name my_tool   # 현재 디렉터리에 만들고 이름을 지정
```

- `DIR`을 생략하면 현재 디렉터리에 만듭니다. 디렉터리가 없으면 만듭니다.
- 패키지 이름은 `--name`이 없으면 디렉터리 이름을 쓰고, 공백은 `_`로 바꿉니다.
- 매니페스트는 `name`, `version = "0.1.0"`, `edition = "2026"`과 빈 `[dependencies]`로 시작합니다.
- 진입 파일에는 공개 함수 하나와 인라인 테스트 하나가 들어 있어 바로 `avocet test`를 실행할 수 있습니다. 같은 이름의 진입 파일이 이미 있으면 덮어쓰지 않습니다.
- 이미 `Avocet.toml`이 있는 디렉터리에서는 실패합니다.

```text
$ avocet pkg init pricing --lib
Initialized Avocet library package at pricing\Avocet.toml
```

여러 패키지를 묶는 작업 공간(`[workspace]`)은 `init`이 만들지 않습니다. 루트 `Avocet.toml`을 직접 작성합니다. 작성법은 [표준의 `[workspace]` 절](../spec/package-manifest.ko.md#3-workspace)을 봅니다.

## 의존성 추가하기: `pkg add`

`pkg add <NAME>`은 의존성 출처 하나를 받습니다. 같은 이름이 이미 있으면 새 값으로 바꿉니다. 기록한 뒤 전체 그래프를 해석해 `Avocet.lock`을 다시 씁니다. 해석이나 lock 기록이 정상 오류로 실패하면 기존 매니페스트를 복구합니다.

### 로컬 경로

```sh
avocet pkg add pricing --path ../pricing --manifest-path checkout/Avocet.toml
```

`--path`는 매니페스트에 그대로 기록되고, 빌드할 때는 **그 매니페스트가 있는 디렉터리**를 기준으로 해석합니다. 위 예에서 `../pricing`은 `checkout/`의 형제 디렉터리입니다.

```toml
[dependencies]
pricing = { path = "../pricing" }
```

### Git 저장소

```sh
avocet pkg add json --git https://example.com/json.git                # 가장 높은 정식 버전
avocet pkg add json --git https://example.com/json.git --tag v1.2.0   # 지정한 버전
```

- `git` 명령이 `PATH`에 있어야 합니다.
- 저장소에는 `v1.2.0`이나 `1.2.0` 같은 버전 태그가 있어야 합니다. `v1.3.0-rc.1` 같은 시험판은 `--tag`로 지정했을 때만 씁니다. 자세한 형식은 [표준의 `[dependencies]` 절](../spec/package-manifest.ko.md#4-dependencies)에 있습니다.
- 브랜치와 커밋은 지정할 수 없습니다. 배포하지 않은 변경은 `--path`로 연결하거나 시험판 태그를 만들어 씁니다.
- 선택한 태그와 커밋을 `Avocet.lock`에 기록합니다. 이후의 빌드는 저장소에 묻지 않고 그 커밋을 씁니다.
- 소스는 작업 공간 루트의 `.avocet/deps/snapshots/<이름>@<태그>/`에 읽기 전용으로 둡니다. `.avocet/`은 버전 관리에서 제외합니다. `.avocet/deps/`는 지워도 되며, 다음 온라인 명령이 잠긴 커밋을 다시 받습니다.
- 이 폴더의 파일을 고치거나 폴더에 파일을 추가하면 다음 명령이 `SOURCE_INTEGRITY`로 실패합니다. 이 폴더에서 C 라이브러리를 만들지 마세요. 패키지가 [`[[native.build]]`](avocet-build.md#c-소스-빌드)에 C 소스를 선언하면 Avocet이 폴더 밖에서 빌드합니다.
- 태그의 버전이 패키지의 `version`과 다르면 소스를 받을 때 한 번 경고합니다.

### 로컬 레지스트리의 정확한 버전

```sh
avocet pkg add pricing --registry ../registry --version 0.1.0
```

- `--registry`에는 `--version`이 필요하고, `--path`·`--git`과 함께 쓸 수 없습니다.
- `--registry` 경로는 매니페스트가 아니라 **현재 디렉터리** 기준입니다.
- 인덱스 레코드, 패키지 이름과 버전, 체크섬을 검증한 뒤 레지스트리의 패키지 스냅숏을 경로 의존성으로 기록합니다. 기록되는 경로는 절대 경로이므로 다른 컴퓨터에서 같은 매니페스트를 쓰려면 경로를 맞춰야 합니다.

```toml
[dependencies]
pricing = { path = "C:\\work\\registry\\packages\\pricing\\0.1.0", version = "0.1.0" }
```

레지스트리 디렉터리 형식은 [로컬 패키지 레지스트리](../reference/local-package-registry.md)에 있습니다.

### 주의할 점

- `pkg add`는 매니페스트를 정규 형식으로 다시 씁니다. **주석과 사용자가 정한 키 순서·서식은 남지 않습니다.** 주석이 중요한 매니페스트는 직접 편집한 뒤 `avocet pkg lock`을 실행합니다.
- `[package]`가 없는 가상 작업 공간 매니페스트에는 추가할 수 없습니다. 구성원 패키지의 매니페스트를 `--manifest-path`로 지정합니다.
- `--version`만 있는 의존성(중앙 레지스트리)은 아직 지원하지 않습니다. `--path`, `--git`, `--registry` 중 하나가 필요합니다.
- 의존 패키지의 매니페스트는 의존성 키와 같은 패키지 이름을 선언해야 합니다.

## 의존성 업데이트하기: `pkg update`

```sh
avocet pkg update                 # 모든 Git 의존성
avocet pkg update terminal        # 지정한 의존성
avocet pkg update --dry-run       # 잠금 파일을 쓰지 않고 결과만 확인
```

| 상황 | `pkg update` | `pkg update terminal` |
| --- | --- | --- |
| 더 높은 정식 버전 태그가 생김 | 새 태그로 갱신 | 새 태그로 갱신 |
| 잠긴 태그가 다른 커밋으로 옮겨짐 | 경고하고 잠긴 커밋 유지 | 새 커밋을 받아들임 |
| 매니페스트에 `tag`를 적음 | 태그 유지 | 태그 유지 |

경로 의존성은 바뀌지 않습니다. 다른 버전으로 고정하려면 매니페스트의 `tag`를 바꾸고 `avocet pkg lock`을 실행합니다.

```text
$ avocet pkg update
Updated terminal v0.1.3 -> v0.1.4
```

바뀐 패키지가 없으면 `No package sources changed`를 출력합니다. `--dry-run`은 `Would update ...`로 표시합니다.

태그가 옮겨졌다는 경고를 보면 이유를 확인한 뒤에 받아들입니다. 저장소를 탈취한 공격자도 태그를 옮길 수 있습니다.

```text
warning: tag 'v0.1.4' of 'terminal' moved
  2e0f74879d25 -> a1b2c3d4e5f6
  keeping the locked commit; run `avocet pkg update terminal` to accept the new one
```

## 의존성 제거하기: `pkg remove`

```sh
avocet pkg remove pricing
```

직접 의존성 하나를 제거하고 다시 도달 가능한 그래프를 해석합니다. 정상 오류에서는 기존 매니페스트를 복구합니다.

## 잠금 파일 관리하기: `pkg lock`

```sh
avocet pkg lock            # Avocet.lock을 만들거나 갱신
avocet pkg lock --check                   # 네트워크 없이 구조와 선언 검사
avocet pkg lock --check --verify-sources  # 캐시에 있는 Git 소스의 무결성도 검사
```

`Avocet.lock`은 루트 `Avocet.toml` 옆에 생기며, 해석한 모든 패키지의 이름, 버전, 출처, Git 태그와 커밋, SHA-256 체크섬, 직접 의존성을 이름순으로 기록합니다. 패키지 checksum은 lockfile을 제외한 패키지 내 일반 파일의 상대 경로와 원본 바이트로 계산합니다. 바이너리 파일과 줄바꿈 차이를 보존합니다.

```toml
lockfile_version = 3

[[package]]
name = "pricing"
version = "0.1.0"
source = "path:../pricing"
checksum = "sha256:6956dbbd..."
declaration_fingerprint = "sha256:8a2e4c..."
dependencies = []
```

`--check`는 CI에 맞습니다. 결과는 종료 코드로 구분합니다.

| 상황 | 출력 | 종료 코드 |
| --- | --- | --- |
| 최신임 | `Lockfile ... is up to date (N package(s))` | 0 |
| 내용이 다름 | `... is out of date; run avocet pkg lock to update` | 1 |
| 형식이 깨졌거나 파일이 없음 | `... is malformed ...` 또는 `failed to read ...` | 1 |
| 매니페스트나 의존성 해석 실패 | `error: ...` | 2 |

### 잠금 파일이 바뀌는 시점

`Avocet.lock`은 의존성 선택의 입력이다. 일반 `check`, `build`, `run`, `test`, `doc` 명령은 lock이 없거나 선언이 바뀌면 그래프를 조정하고 lock을 쓴다. 잠긴 Git 커밋은 새 태그가 생기거나 태그가 옮겨져도 바꾸지 않는다. Path 소스 파일 편집은 lock을 바꾸지 않으며 빌드 및 분석 캐시 입력만 바꾼다. 새 버전을 반영하려면 `pkg update`를 실행한다.

`--locked`는 현재 lock이 없거나 매니페스트에 맞지 않으면 실패하고 lock을 수정하지 않는다. `--offline`은 네트워크 접근을 막으며 잠긴 커밋의 소스가 캐시에 없으면 실패한다. `--frozen`은 `--locked --offline`과 동일하다.

이 옵션은 workspace 의존성을 해석하는 `check`, `build`, `run`, `test`, `doc`, `pkg tree`, `pkg lock`에 적용된다. `pkg add/remove/update/init/publish`처럼 매니페스트나 lock을 바꾸는 명령과 `fmt`, `spec`, `emit-mlir`, `mcp`, `lsp`에는 적용되지 않으며, 해당 조합은 오류로 거부된다.

LSP와 MCP는 Git 의존성을 오프라인으로 읽는다. 잠금 파일 누락(`E4033`), 선언과 다른 잠금(`E4034`), 캐시에 없는 스냅샷(`E4035`)은 `use` 위치에 표시한다. 작업 공간에서 온라인으로 `avocet pkg lock`을 실행해 해결한 뒤 다시 분석하면 진단이 사라진다. 이전 잠금 파일의 커밋을 복구할 수 없거나 그 커밋에 릴리스 태그가 없어 이 명령이 실패하면 오류를 확인하고 `avocet pkg update <NAME>`으로 버전을 선택한다. 이 명령은 잠긴 커밋을 바꿀 수 있다. 편집기 분석 자체는 네트워크에 접근하거나 파일을 쓰지 않는다.

의존성 해석 오류는 원인을 구분해 진단한다. 한 패키지 이름이 서로 다른 출처나 태그로 해석되면 `conflicting package '<이름>'` 오류를 낸다.

| 진단 | 원인 | 해결 |
| --- | --- | --- |
| `GIT_REF_UNSUPPORTED` | `branch`나 `rev`를 썼다. | `tag`로 바꾼다. 배포하지 않은 변경은 `path` 의존성이나 시험판 태그로 쓴다. |
| `TAG_INVALID` | `tag`가 버전 형식이 아니다. | `v1.2.0` 같은 태그를 저장소에 추가해 쓴다. |
| `TAG_UNAVAILABLE` | 쓸 수 있는 태그가 없거나 하나로 정할 수 없다. | 오류에 나온 태그 중 하나를 `tag`에 적거나, 저장소에 버전 태그를 추가한다. |
| `LOCK_OUT_OF_DATE` | 잠금 파일이 없거나 선언과 다르다. 이전 형식의 잠금 파일을 `--locked`나 `--offline`으로 읽어도 난다. | 온라인에서 `avocet pkg lock`을 실행한다. |
| `LOCK_INVALID` | 잠금 파일의 형식이나 값이 잘못되었다. | 버전 관리에서 되돌린다. |
| `SOURCE_UNAVAILABLE` | 잠긴 커밋을 캐시나 저장소에서 얻을 수 없다. | `--offline` 없이 실행한다. 저장소에서 커밋이 사라졌으면 `avocet pkg update <NAME>`으로 다른 버전을 고른다. |
| `SOURCE_INTEGRITY` | 캐시의 파일이 추가·변경·삭제되었다. | 필요한 파일을 옮긴 뒤 오류에 나온 폴더를 지우고 다시 실행한다. |
| `SNAPSHOT_IN_USE` | 교체할 소스를 다른 Avocet 프로세스가 쓰고 있다. | 그 프로세스를 끝내고 다시 실행한다. |
| `TRANSACTION_INCOMPLETE` | 매니페스트와 잠금 파일을 바꾸던 명령이 중단되어 복구할 수 없다. | 오류의 안내를 따른다. |
| `LOCK_V1_RECOVERY_REQUIRED` | 잠금 파일 v1에 기록된 커밋을 복구할 수 없다. | 저장소에 커밋을 되돌리거나 `avocet pkg update <NAME>`을 실행한다. |

### 이전 버전의 잠금 파일

0.1.7 이전의 잠금 파일(v1, v2)은 온라인 명령이 v3로 바꿉니다. 잠긴 커밋은 바꾸지 않고, 그 커밋을 가리키는 버전 태그를 찾아 함께 기록합니다. 그런 태그가 없으면 잠금 파일을 그대로 두고 `LOCK_OUT_OF_DATE`로 실패하므로 `avocet pkg update <NAME>`으로 버전을 고릅니다. v3는 이전 버전의 Avocet이 읽지 못합니다.

## 의존 트리 보기: `pkg tree`

```text
$ avocet pkg tree --manifest-path checkout
checkout v0.1.0 (path:.)
└── pricing v0.1.0 (path:../pricing)
```

작업 공간 구성원마다 트리 하나를 출력합니다. 출처는 `path:<경로>` 또는 Git URL, 태그, 커밋 앞 8자리로 표시합니다. 트리를 만들려면 의존성을 해석해야 하므로 Git 의존성의 소스가 아직 없으면 받습니다.

## 로컬 레지스트리에 등록하기: `pkg publish`

```sh
avocet pkg publish --registry ../registry
avocet pkg publish --manifest-path pricing --registry target/registry
```

```text
Published pricing 0.1.0 (sha256:6956dbbd...) to ../registry
```

- 패키지 디렉터리를 `packages/<이름>/<버전>/`에 복사하고 `index/<이름>/<버전>.toml` 레코드를 씁니다. `.git`, `.avocet`, `target`은 복사하지 않고, 심볼릭 링크가 있으면 실패합니다.
- 같은 이름과 버전은 다시 등록할 수 없습니다. `[package] version`을 올린 뒤 등록합니다.
- 레지스트리를 패키지 소스 트리 안에 두면 실패합니다. 패키지 밖이나 `target/registry`처럼 복사에서 빠지는 디렉터리를 씁니다.
- `[package]`가 없는 가상 작업 공간은 등록할 수 없습니다.
- 이름과 버전에는 ASCII 영숫자와 `-`, `_`, `.`, `+`만 쓸 수 있습니다.

레지스트리는 로컬 디렉터리만 지원합니다. 원격 전송, 인증, 동시 쓰기는 정의되어 있지 않습니다.

## 예: 라이브러리와 실행 패키지 연결

```sh
avocet pkg init pricing --lib
avocet pkg init checkout
avocet pkg add pricing --path ../pricing --manifest-path checkout/Avocet.toml
avocet pkg tree --manifest-path checkout
avocet test checkout
avocet run checkout
avocet pkg lock --check --manifest-path checkout
```

`checkout/src/main.avo`에서 `use pricing`으로 라이브러리를 가져옵니다. 모듈 이름은 패키지 이름의 `-`를 `_`로 바꾼 이름입니다. 단계별 실습은 [튜토리얼 9장](tutorials/09-modules-and-packages.md)에 있습니다.

## 종료 코드

| 코드 | 뜻 |
| --- | --- |
| 0 | 성공 |
| 1 | `pkg lock --check`에서 잠금 파일이 최신이 아니거나 읽을 수 없음 |
| 2 | 매니페스트를 찾지 못함, 매니페스트 오류, 의존성 해석·Git·레지스트리·파일 쓰기 실패 |

## 문제 해결

| 증상 | 확인할 것 |
| --- | --- |
| `could not find Avocet.toml` | 현재 디렉터리 또는 `--manifest-path`가 패키지 안을 가리키는지 확인한다. |
| `must specify either --path <dir> or --git <url>` | `pkg add`에 출처 옵션을 준다. |
| `is a virtual workspace manifest` | 구성원 패키지의 `Avocet.toml`을 `--manifest-path`로 지정한다. |
| `GIT_REF_UNSUPPORTED`, `TAG_...`, `SOURCE_...`, `SNAPSHOT_IN_USE` | [잠금 파일이 바뀌는 시점](#잠금-파일이-바뀌는-시점)의 진단 표를 본다. |
| `failed to read registry index` | `--registry`가 현재 디렉터리 기준 경로인지, `--version`이 등록된 버전인지 확인한다. |
| `checksum mismatch` | 레지스트리의 패키지 스냅숏이 등록 후 바뀌었다. 새 버전으로 다시 등록한다. |
| `is already published` | 버전을 올려 등록한다. |

매니페스트 키와 값에 관한 오류는 [표준의 오류 절](../spec/package-manifest.ko.md#7-오류)을 봅니다.

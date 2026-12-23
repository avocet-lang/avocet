# `avocet check` 사용 안내

`avocet check`는 프로그램을 실행하거나 실행 파일을 만들지 않고 컴파일 단계의 검사만 수행합니다. 편집 중 빠르게 오류를 확인하거나, CI와 AI 에이전트가 진단을 받아 수정하는 데 씁니다. 옵션 목록은 [CLI 레퍼런스](../reference/cli.md)에 있습니다.

## 기본 사용법

```sh
avocet check                          # 현재 위치의 패키지 또는 작업 공간
avocet check src/main.avo             # 단일 파일
avocet check checkout                 # 패키지 디렉터리
avocet check --manifest-path app      # 매니페스트 지정
avocet check --error-format ai-json   # 기계가 읽는 JSON 진단
```

문제가 없으면 요약 한 줄을 출력합니다.

```text
$ avocet check
ok: 0 errors, 0 warnings
```

## 검사하는 내용

`check`는 `build`가 코드 생성 전에 거치는 검사를 같은 순서로 수행합니다. 그래서 `check`가 통과한 프로그램에서는 `build`도 같은 진단을 보고하지 않습니다.

| 단계 | 찾는 문제의 예 |
| --- | --- |
| 구문 분석 | 문법 오류, 금지된 연산자(`&&` 대신 `and`) |
| 이름과 타입 검사(HIR) | 정의되지 않은 이름, 타입 불일치, 암시적 숫자 변환 |
| 값 의미론 검사(MIR) | 가변 값 의미론(MVS)의 별칭·가변성 위반 |
| 네이티브 코드 생성 가능성 | 현재 네이티브 실행 경로가 지원하지 않는 연산(`E4017` 등) |

구문 오류가 있으면 그 뒤 단계는 실행하지 않습니다. 진단 코드의 뜻은 [진단 코드 레퍼런스](../reference/diagnostics.md)에서 찾습니다.

`check`는 인라인 `test` 블록도 컴파일 검사하지만 실행하지 않습니다. 실행은 [`avocet test`](avocet-test.md)가 합니다. WASM 타깃에서만 생기는 제약은 `avocet build --target wasm32-wasip2`가 보고합니다.

## 입력 선택

| 입력 | 검사 대상 |
| --- | --- |
| 인자 없음 | 현재 디렉터리에서 상위로 찾은 `Avocet.toml`의 작업 공간 |
| `.avo` 파일 | 그 파일. 그 파일이 `use`로 가져오는 형제 모듈 파일(`use util` → 같은 디렉터리의 `util.avo`, `use geo.shapes` → `geo/shapes.avo`)이 있으면 함께 검사한다. |
| 디렉터리 또는 `Avocet.toml` | 그 위치에서 찾은 매니페스트의 작업 공간 |
| `--manifest-path <PATH>` | 지정한 매니페스트의 작업 공간. 위치 인자보다 우선한다. |

작업 공간을 검사하면 모든 구성원과 의존 패키지의 모듈을 검사합니다. 특정 패키지만 고르는 `--package` 옵션은 없으므로, 한 패키지만 검사하려면 그 패키지의 디렉터리를 인자로 줍니다. 작업 공간 검사는 의존성을 해석하므로 `Avocet.lock`을 갱신하고 Git 의존성을 체크아웃할 수 있습니다. [잠금 파일이 바뀌는 시점](avocet-pkg.md#잠금-파일이-바뀌는-시점)

`use c`로 C 헤더를 가져오는 소스는 헤더를 찾을 수 있어야 검사가 됩니다. 패키지는 매니페스트의 [`[native] include-dirs`](../spec/package-manifest.ko.md#5-native)에, 단일 파일은 `-I <DIR>` 옵션이나 `AVOCET_C_INCLUDE_PATH`에 헤더 디렉터리를 지정합니다.

## 사람이 읽는 출력

```text
$ avocet check diagnostic.avo
error[E4001]: Type mismatch in variable initializer: expected 'f64', found 'i64'. Avocet forbids implicit numeric casts; convert explicitly with 'f64(...)'.
  --> diagnostic.avo:2:23
   | let factor: f64 = points
   = expected 'f64', found 'i64'
  help (p1, auto=true): Convert 'i64' to 'f64' using 'f64(...)'
summary: 1 error(s), 0 warning(s), 1 auto-fixable
```

| 줄 | 뜻 |
| --- | --- |
| `error[E4001]: ...` | 심각도, 진단 코드, 메시지 |
| `--> 파일:줄:열` | 주 위치 |
| `\| ...` | 해당 소스 줄 |
| `= ...` | 위치에 붙은 설명 |
| `help (p1, auto=true): ...` | 수정 제안. `p1`은 패치 ID, `auto=true`는 자동 적용해도 안전하다는 뜻 |
| `summary: ...` | 오류, 경고, 자동 수정 가능 진단의 수 |

## AI-JSON 출력

`--error-format ai-json`은 같은 진단을 [AI-JSON v1.0 스키마](../spec/ai-json-v1.0.schema.json)의 JSON으로 표준 출력에 씁니다. 출력은 성공할 때도 JSON 하나이므로 그대로 파싱할 수 있습니다.

```json
{
  "schema_version": "1.0",
  "status": "error",
  "summary": { "errors": 1, "warnings": 0, "auto_fixable": 1 },
  "diagnostics": [
    {
      "id": "diag_01",
      "code": "E4001",
      "severity": "error",
      "category": "type_mismatch",
      "message": "Type mismatch in variable initializer: ...",
      "spans": [
        { "role": "primary", "file": "diagnostic.avo", "line": 2,
          "col_start": 23, "col_end": 29,
          "snippet": "let factor: f64 = points",
          "label": "expected 'f64', found 'i64'" }
      ],
      "patches": [
        {
          "patch_id": "p1",
          "title": "Convert 'i64' to 'f64' using 'f64(...)'",
          "strategy": "explicit_numeric_cast",
          "confidence": 0.96,
          "safe_auto_apply": true,
          "edits": [
            { "file": "diagnostic.avo", "line_start": 2, "col_start": 23,
              "line_end": 2, "col_end": 29, "replacement": "f64(points)" }
          ]
        }
      ]
    }
  ]
}
```

- `status`는 오류가 있으면 `error`, 없으면 `ok`입니다. 경고만 있으면 `ok`입니다.
- `build`, `run`, `test`도 같은 보고서를 씁니다. `run`이 프로그램을 실행할 때만 보고서가 표준 오류로 갑니다. [CLI 레퍼런스](../reference/cli.md#진단-출력)
- `patches[].edits`는 줄과 열(1부터 시작)로 바꿀 범위와 새 텍스트를 지정합니다.
- 도구가 자동으로 고칠 때는 `safe_auto_apply`가 `true`인 패치만 적용하고 다시 `check`를 실행합니다. `false`인 패치와 패치가 없는 진단은 사람이나 에이전트가 의도를 확인한 뒤 고칩니다.

에이전트가 파일을 쓰지 않고 메모리의 소스를 검사하려면 [`avocet mcp`](avocet-mcp.md)의 `avocet_check` 도구를 씁니다. 결과 형식은 같습니다.

## MIR 덤프

```sh
avocet check src/main.avo --dump-mir
```

검사를 통과한 프로그램의 제어 흐름 그래프 MIR을 표준 출력에 씁니다. 작업 공간이면 `=== module <이름> ===` 머리글로 모듈을 나눕니다. 컴파일러를 디버깅할 때 쓰는 출력이며 형식은 호환성 보장 대상이 아닙니다.

진단이 하나라도 있으면 **경고만 있어도** MIR 대신 진단 보고서를 출력합니다.

## 종료 코드

| 코드 | 뜻 |
| --- | --- |
| 0 | 오류 없음(경고는 있을 수 있음) |
| 1 | 오류 진단이 하나 이상 있음 |
| 2 | 파일을 읽지 못함, 매니페스트를 찾지 못함, 의존성 해석 실패 |

종료 코드 2인 경우의 메시지는 `--error-format ai-json`이어도 JSON이 아니라 표준 오류의 `error: ...` 한 줄입니다. 스크립트는 종료 코드 2를 진단이 아닌 실행 오류로 처리합니다.

## 활용 예

### 저장 전 빠른 검사

```sh
avocet fmt --check src
avocet check
```

### CI

```sh
avocet pkg lock --check
avocet check --error-format ai-json > check-report.json
avocet test
```

`check`가 1을 반환하면 `check-report.json`에서 오류를 읽어 리뷰 코멘트로 남길 수 있습니다.

### 메모리 회수 감사

`AVOCET_STRICT_ALLOC_AUDIT=1`은 회수하지 못한 런타임 객체를 오류로 다루는 엄격 모드입니다. 이 값을 설정하면 `check`의 네이티브 코드 생성 검사도 같은 엄격 조건으로 수행합니다. [환경 변수](../reference/environment-variables.md)

## 함께 보기

- [튜토리얼 10장: 진단과 네이티브 빌드](tutorials/10-diagnostics-and-builds.md)
- [`avocet test`](avocet-test.md) · [`avocet build`](avocet-build.md)

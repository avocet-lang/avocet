# `avocet mcp` 사용 안내

`avocet mcp`는 AI 코딩 에이전트가 Avocet 컴파일러를 도구로 쓰도록 [Model Context Protocol](https://modelcontextprotocol.io/)(MCP) 서버를 시작합니다. 에이전트는 이 서버로 파일을 디스크에 쓰지 않고 소스를 검사하고, 컴파일러가 만든 수정 패치를 적용하고, 심볼의 시그니처와 계약을 조회하고, 인라인 테스트를 실행합니다. 옵션 목록은 [CLI 레퍼런스](../reference/cli.md#mcp와-lsp), 프로토콜 설계는 [RFC-0002](../rfcs/0002-ai-json-and-mcp.md)에 있습니다.

## 서버 시작

```sh
avocet mcp --workspace .                                  # stdio(기본)
avocet mcp --transport http --workspace .                 # HTTP, 127.0.0.1:8765
avocet mcp --transport http --bind 127.0.0.1:9000 --workspace /path/to/project
```

| 옵션 | 뜻 |
| --- | --- |
| `--transport stdio` | 표준 입력과 표준 출력으로 메시지를 주고받는다. 에이전트가 서버를 자식 프로세스로 실행할 때 쓴다. |
| `--transport http` | Streamable HTTP 서버를 연다. 엔드포인트는 `http://<bind>/mcp` |
| `--bind <ADDR>` | HTTP 주소. 기본값은 `127.0.0.1:8765` |
| `--workspace <DIR>` | 시작할 때 읽어 들일 프로젝트 디렉터리 |

터미널에서 직접 실행하면 서버는 요청을 기다리며 아무것도 출력하지 않습니다. 보통은 MCP 클라이언트가 서버를 실행합니다.

## 클라이언트에 연결하기

### VS Code와 Cursor

저장소의 [Avocet 확장](../../tools/vscode-avocet/README.md)을 설치하고 프로젝트 폴더를 연 뒤 명령 팔레트에서 **Avocet: Configure MCP Server for VS Code / Cursor**를 실행합니다. 기존 MCP 서버 설정은 그대로 두고 Avocet 항목만 추가하거나 갱신합니다.

### 그 밖의 stdio 클라이언트

클라이언트 설정에 다음 값을 넣습니다.

| 항목 | 값 |
| --- | --- |
| 명령 | `avocet` (`PATH`에 없으면 절대 경로) |
| 인자 | `mcp`, `--transport`, `stdio`, `--workspace`, `.` |
| 작업 디렉터리 | 프로젝트 루트 |

많은 클라이언트가 쓰는 JSON 설정 형식으로는 다음과 같습니다. 파일 이름과 위치는 클라이언트마다 다릅니다.

```json
{
  "mcpServers": {
    "avocet": {
      "command": "avocet",
      "args": ["mcp", "--transport", "stdio", "--workspace", "."]
    }
  }
}
```

`--workspace .`은 서버 프로세스의 작업 디렉터리를 기준으로 합니다. 클라이언트가 작업 디렉터리를 정하지 못하면 절대 경로를 줍니다.

### HTTP 클라이언트

`--transport http`로 띄운 서버의 엔드포인트 `http://127.0.0.1:8765/mcp`를 클라이언트에 등록합니다. 시작하면 표준 오류에 주소를 출력합니다.

```text
avocet mcp (Streamable HTTP) listening on http://127.0.0.1:8765/mcp
```

## 작업 공간 색인

`--workspace <DIR>`을 주면 서버는 시작할 때 그 아래의 모든 `.avo` 파일을 메모리 버퍼로 읽습니다. `.`으로 시작하는 디렉터리, `target`, `node_modules`는 건너뜁니다. 디렉터리를 읽지 못하면 종료 코드 2로 끝납니다.

- 파일은 `--workspace` 기준 상대 경로(`src/main.avo`)로 식별합니다. 도구에 경로를 넘길 때도 같은 형식을 씁니다.
- 모듈 이름은 파일 이름에서 정합니다. `src/main.avo`의 `answer` 함수는 `main.answer`입니다.
- 시작할 때 읽은 `requires`, `ensures`, `invariant`는 계약 약화 감시의 기준선이 됩니다. [가드레일](#가드레일)

### 버퍼와 디스크

서버는 **디스크에 쓰지 않고, 시작한 뒤 디스크의 변경을 다시 읽지 않습니다.** 에이전트나 사용자가 파일을 디스크에서 고쳤다면 `avocet_check`에 새 내용을 넘겨 버퍼를 갱신해야 합니다. 그러지 않으면 `avocet_run_tests` 등이 이전 내용으로 실행됩니다. 반대로 `avocet_apply_patch`로 버퍼를 고친 결과는 응답의 `content`나 `diff`를 받아 에이전트가 파일에 써야 디스크에 남습니다.

권장하는 순서는 다음과 같습니다.

1. 파일을 고친다.
2. 고친 파일 전체를 `avocet_check`로 보내 검사한다.
3. 필요하면 `avocet_apply_patch`로 제안을 적용하고, 결과 `content`를 파일에 쓴다.
4. `avocet_run_tests`로 테스트를 실행한다.

## 도구

도구는 `tools/call`로 호출하고, 결과 JSON은 응답의 `result.content[0].text`에 문자열로 들어 있습니다. 아래 예는 `arguments`와 그 문자열을 풀어 쓴 것입니다.

| 도구 | 하는 일 |
| --- | --- |
| `avocet_check` | 메모리 버퍼를 갱신하고 구문·타입·값 의미론을 검사해 AI-JSON 진단을 돌려준다. |
| `avocet_apply_patch` | 직전 검사에서 나온 패치를 버퍼에 적용하고 다시 검사한다. |
| `avocet_query_symbol` | 프로젝트, 표준 라이브러리, C 헤더, Python 스텁의 심볼을 조회한다. |
| `avocet_run_tests` | 파일의 인라인 테스트를 JIT로 실행한다. |
| `avocet_slice_context` | 심볼을 고치는 데 필요한 최소 문맥을 토큰 예산 안에서 뽑는다. |
| `avocet_profile_hal` | GPU 실행 추적 로그를 요약한다. |

### `avocet_check`

```json
{
  "files": [
    { "path": "src/main.avo", "content": "pub fn main() {\n    println(\"hi\")\n}\n" }
  ],
  "include_patches": true,
  "approve_contract_changes": false
}
```

| 인자 | 기본값 | 뜻 |
| --- | --- | --- |
| `files` | 필수 | 검사할 파일의 경로와 **전체 내용**. 여러 파일을 한 번에 보내면 서로의 `use`를 순서와 관계없이 해석한다. |
| `include_patches` | `true` | `false`이면 진단에서 수정 패치를 뺀다. |
| `approve_contract_changes` | `false` | 사용자가 계약 삭제·약화를 승인했을 때만 `true`로 보낸다. |

결과는 [`avocet check --error-format ai-json`](avocet-check.md#ai-json-출력)과 같은 보고서에 `latency_ms`가 더해진 것입니다. 보낸 파일의 진단만 들어 있으므로, 가져온 모듈의 오류까지 보려면 그 파일도 `files`에 넣습니다. 다만 보낸 파일이 다른 모듈의 제네릭 함수에 넘긴 타입 때문에 그 모듈에서 생긴 오류는 함께 보고합니다. 같은 오류가 반복되면 `escalation_recommended: true`가 붙습니다.

### `avocet_apply_patch`

```json
{ "file": "src/main.avo", "patch_id": "diag_01:p1", "run_tests": true }
```

- `patch_id`는 직전 `avocet_check` 결과의 패치 ID입니다. 진단마다 `p1`이 있을 수 있으므로 `diag_01:p1`처럼 진단 ID를 붙여 씁니다. `p1`만 쓰면 그 파일에서 `p1`을 가진 첫 진단의 패치를 적용합니다.
- 그 파일을 먼저 `avocet_check`로 검사해야 합니다. 그렇지 않으면 `Virtual buffer not found` 또는 `No cached diagnostics` 오류를 돌려줍니다.
- 응답(아래는 일부)에는 `diff`, 적용 후 전체 `content`, 재검사 보고서 `check`, 그리고 `run_tests`가 `true`이고 오류가 없을 때 테스트 결과 `tests`가 들어 있습니다.
- 패치가 다른 모듈의 파일을 고치면 응답의 `other_files`에 그 파일의 경로(`file`)와 적용 후 전체 내용(`content`)이 들어 있습니다. 이 파일들도 디스크에 써야 합니다.

```json
{
  "applied": true,
  "patch_id": "diag_01:p1",
  "diff": "--- a/bad.avo\n+++ b/bad.avo\n@@ line 2 @@\n-    let x: f64 = 1\n+    let x: f64 = f64(1)\n",
  "check": { "status": "ok", "diagnostics": [] },
  "tests": null
}
```

자동으로 적용할 패치는 `safe_auto_apply`가 `true`인 것으로 제한하고, 나머지는 사용자에게 확인합니다.

### `avocet_query_symbol`

```json
{ "query": "std.http.get_json", "depth": 1 }
```

- `query`는 심볼 이름(`answer`), 모듈을 붙인 이름(`main.answer`), 타입 이름(`Temperature`), 모듈 접두어(`std.par`)를 받습니다.
- C 헤더 심볼은 `c:<헤더>:<이름>`(`c:sqlite3.h:sqlite3_open`), Python 스텁 심볼은 `py:<모듈>:<이름>`(`py:math:sqrt`)으로 조회하며 Avocet 타입으로 바꾼 시그니처를 돌려줍니다. C 헤더는 매니페스트의 [`[native] include-dirs`](../spec/package-manifest.ko.md#5-native)와 `AVOCET_C_INCLUDE_PATH`에서 찾습니다.
- `depth`(1~4)를 올리면 관련 심볼을 그 깊이까지 함께 돌려줍니다.
- 결과에는 시그니처, 계약, 불변식, 멤버, 사용 예, 파일과 줄이 들어 있습니다. 찾지 못하면 `status: "not_found"`와 `hint`를 돌려줍니다.

### `avocet_run_tests`

```json
{ "target_files": ["src/main.avo"], "filter": "parser" }
```

- 각 파일의 인라인 테스트를 실행합니다. 버퍼에 없는 파일은 디스크에서 읽습니다.
- 대상 파일이 다른 모듈을 가져오면 함께 컴파일하지만 테스트는 대상 파일의 것만 실행합니다.
- 결과에는 전체 `status`, `summary`(통과·실패 수), 파일별 테스트 결과(`outcomes`: 이름, 통과 여부, 시간)와 진단이 들어 있습니다.
- 컴파일 오류가 있는 파일은 테스트를 실행하지 않고 오류 수를 실패로 셉니다.

### `avocet_slice_context`

```json
{ "file": "src/bank.avo", "symbol_name": "withdraw", "max_tokens": 2000 }
```

대상 심볼을 고치는 데 필요한 호출 관계, 타입 의존성, 시그니처, 계약을 `max_tokens`(최소 64, 기본 2000) 안에서 압축해 돌려줍니다. 큰 파일 전체 대신 이 결과를 프롬프트에 넣으면 문맥 사용량을 줄일 수 있습니다.

### `avocet_profile_hal`

```json
{ "trace": "<AVOCET_HAL_TRACE=1로 실행해 표준 오류에 기록된 JSON 줄>" }
```

GPU 전송 바이트, 경과 시간, CPU 대체 이유를 요약하고, 같은 리스트를 GPU에서 읽어 왔다가 다시 올리는 반복을 찾아냅니다. 추적은 `AVOCET_HAL_TRACE=1`로 프로그램을 실행해 얻습니다. [환경 변수](../reference/environment-variables.md)

## 리소스

| URI | 내용 |
| --- | --- |
| `avocet://spec/compact` | CLI에 내장된 압축 언어 명세(Markdown). `avocet spec`의 출력과 같다. |
| `avocet://project/api-index` | 작업 공간의 공개 구조체, 열거형, 트레이트, 함수, 메서드, 계약, 불변식 색인 |
| `avocet://diagnostics/live` | 추적 중인 모든 파일의 AI-JSON 진단과 가드레일 경고 모음 |

에이전트가 세션을 시작할 때 `avocet://spec/compact`를 읽게 하면 언어 규칙을 추측하지 않고 코드를 쓸 수 있습니다.

## 가드레일

서버는 에이전트가 오류를 덮으려고 코드를 잘못 고치는 것을 막는 두 장치를 둡니다.

- **계약 약화 금지(`W9001`).** 기준선에 있던 `requires`, `ensures`, `invariant`를 지우거나 약하게 바꾸면 `W9001 contract_weakened` 진단을 냅니다. 계약을 강화하는 변경은 허용합니다. 사용자가 변경을 승인한 경우에만 `approve_contract_changes: true`로 다시 검사합니다.
- **반복 오류 확대.** 같은 파일, 같은 코드, 같은 줄의 진단이 연속된 검사에서 반복되거나 `W9001`이 나오면 보고서에 `escalation_recommended: true`를 붙입니다. 이 값을 받으면 에이전트는 추측을 멈추고 사용자에게 방향을 묻습니다.

에이전트 지침 파일에 다음과 같이 적어 둘 수 있습니다.

```text
언어 명세는 MCP 리소스 avocet://spec/compact에서 읽는다.
파일을 고친 뒤 전체 내용을 avocet_check로 검사하고 avocet_run_tests로 테스트한다.
safe_auto_apply가 true인 패치만 자동 적용한다.
W9001이 나오거나 escalation_recommended가 true이면 멈추고 사용자에게 묻는다.
approve_contract_changes는 사용자가 승인했을 때만 true로 보낸다.
```

## 전송 방식 세부

### stdio

요청과 응답은 JSON-RPC 2.0 메시지입니다. 서버는 한 줄에 메시지 하나를 받는 형식과 `Content-Length:` 머리글 형식을 모두 읽고, 응답은 한 줄에 하나씩 씁니다. 표준 입력이 닫히면 종료합니다. 서버가 시작하는 프로그램은 표준 입력을 읽지 않습니다.

```sh
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' | avocet mcp
```

```json
{"id":1,"jsonrpc":"2.0","result":{"capabilities":{"resources":{},"tools":{}},"protocolVersion":"2024-11-05","serverInfo":{"name":"avocet-mcp","version":"0.1.1"}}}
```

서버가 지원하는 메서드는 `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`입니다. 프로토콜 버전은 `2024-11-05`입니다.

### HTTP

| 요청 | 동작 |
| --- | --- |
| `POST /mcp` | JSON-RPC 메시지 하나 또는 배치. `Accept`에 따라 `application/json`이나 SSE로 응답한다. 알림에는 `202 Accepted` |
| `GET /mcp` | `Accept: text/event-stream`이면 실시간 진단을 SSE로 보낸다. |
| `DELETE /mcp` | `Mcp-Session-Id` 세션을 끝낸다. |
| `GET /health` | 준비 상태 확인. `{"status":"ok", ...}` |

첫 `initialize` 응답의 `Mcp-Session-Id` 머리글 값을 이후 요청에 붙입니다.

```sh
curl -s http://127.0.0.1:8765/health
curl -s -i -X POST http://127.0.0.1:8765/mcp \
  -H 'Content-Type: application/json' -H 'Accept: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}'
```

**보안 주의.** HTTP 서버에는 인증이 없고 모든 출처의 브라우저 요청을 허용합니다(`Access-Control-Allow-Origin: *`). 서버는 작업 공간의 소스를 읽고 테스트 코드를 실행하므로 기본값인 `127.0.0.1`에만 바인딩합니다. 다른 컴퓨터에서 접근해야 하면 인증이 있는 프록시나 SSH 터널 뒤에 둡니다.

## 종료 코드

| 코드 | 뜻 |
| --- | --- |
| 0 | stdio 입력이 끝나 정상 종료 |
| 2 | 작업 공간을 읽지 못함, HTTP 주소에 바인딩하지 못함, 입출력 오류 |

## 문제 해결

| 증상 | 확인할 것 |
| --- | --- |
| 에이전트가 이전 코드로 테스트함 | 고친 파일 전체를 `avocet_check`로 다시 보낸다. [버퍼와 디스크](#버퍼와-디스크) |
| `Virtual buffer not found` / `No cached diagnostics` | `avocet_apply_patch` 전에 그 파일을 `avocet_check`로 검사한다. |
| `avocet_query_symbol`이 `not_found` | 모듈 이름이 패키지 이름이 아니라 파일 이름이다(`main.answer`). 접두어 없는 이름으로도 조회해 본다. |
| 서버가 시작되자마자 종료됨 | `--workspace` 경로와 HTTP 포트 충돌을 확인한다. 오류는 표준 오류에 나온다. |
| 클라이언트가 서버를 찾지 못함 | 명령에 `avocet`의 절대 경로를 쓴다. |

## 함께 보기

- [튜토리얼 10장: 에디터와 AI 도구에 연결하기](tutorials/10-diagnostics-and-builds.md#에디터와-ai-도구에-연결하기)
- [`avocet check`](avocet-check.md) · [`avocet test`](avocet-test.md) · [`avocet doc`](avocet-doc.md)

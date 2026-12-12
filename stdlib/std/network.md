# `std.net`과 `std.http`

네트워크 작업은 네이티브 타깃에서 실행한다. Rust 런타임의 Tokio 작업이 소켓 I/O를 처리하고, Avocet의 `task.scope`와 `task.timeout`은 요청을 병렬로 실행하고 취소를 전달한다. 대기 중인 작업은 30초 제한을 적용받는다. 작업이 취소되면 I/O 대기를 중단하며, 이미 전송된 TCP 바이트는 상대에게 전달됐을 수 있다. 소켓·리스너·서버는 마지막 Avocet 핸들이 해제되면 닫힌다.

## TCP와 TLS

| 함수 | 반환값과 동작 |
| ------------------------------------------------ | ---------------------------------------------------------------------------------------------------------- |
| `net.connect(address)` | `Result<net.Stream, str>` |
| `net.listen(address)` | `Result<net.Listener, str>`. `127.0.0.1:0`은 임시 포트를 할당한다. |
| `net.connect_tls(address, server_name, ca_file)` | `Result<net.Stream, str>`. 서버 이름과 인증서 체인을 검증한다. |
| `net.listen_tls(address, cert_file, key_file)` | `Result<net.Listener, str>`. PEM 인증서 체인과 비공개 키를 읽는다. |
| `net.accept(listener)` | `Result<net.Stream, str>`. TLS 리스너는 핸드셰이크를 완료한 소켓을 반환한다. |
| `net.address(listener)` | `Result<str, str>`. 리스너에 할당된 주소와 포트를 반환한다. |
| `net.read(stream, max_bytes)` | `Result<[i64], str>`. 최대 요청 길이까지 읽는다. 스트림이 닫혔거나 읽기 길이가 0이면 빈 리스트를 반환한다. |
| `net.write(stream, bytes)` | `Result<(), str>`. 각 원소는 0–255이고, 성공 시 리스트의 모든 바이트를 쓴다. |

주소는 `host:port` 형식이다. IPv6 주소는 `[::1]:443`처럼 대괄호로 감싼다. TLS는 x86-64·ARM64 호스트에서 사용할 수 있다. 클라이언트는 기본 공개 루트 인증서를 신뢰하며, `ca_file`로 PEM 루트 인증서를 추가할 수 있다. 빈 경로는 기본 루트만 사용한다.

## HTTP 클라이언트

| 함수 | 반환값과 동작 |
| ------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------- |
| `http.get_text(url)` | `Result<str, str>`. 성공 상태인 2xx에서 UTF-8 본문을 반환한다. |
| `http.get_json<T>(url)` | `Result<T, str>`. 성공 본문을 `std.json`과 같은 타입 및 불변식 규칙으로 디코딩한다. |
| `http.request(method, url, body)` | `Result<(i64, str), str>`. HTTP 상태와 UTF-8 응답 본문을 반환한다. |
| `http.request_with_options(method, url, body, ca_file, http2_prior_knowledge)` | `request`에 PEM 루트 추가 또는 평문 HTTP/2 연결 옵션을 제공한다. |
| `http.request_bytes(method, url, headers, body)` | `[(str, str)]` 헤더와 `[u8]` 본문을 보낸다. `Result<(i64, [(str, str)], [u8]), str>`로 상태, 응답 헤더, 원본 응답 바이트를 반환한다. |
| `http.request_bytes_with_options(method, url, headers, body, ca_file, http2_prior_knowledge)` | `request_bytes`에 같은 연결 옵션을 추가한다. |

절대 `http://` 또는 `https://` URL을 사용한다. 평문 기본 연결은 HTTP/1.1이고, `http2_prior_knowledge=true`로 평문 HTTP/2를 선택한다. HTTPS는 ALPN으로 HTTP/2 또는 HTTP/1.1을 협상한다. 클라이언트는 요청마다 연결하며 리디렉션을 자동으로 따라가지 않는다.

## HTTP 서버

`http.listen(address)`와 `http.listen_tls(address, cert_file, key_file)`는 `Result<http.Server, str>`을 반환한다. 리스너는 양쪽 HTTP 버전을 처리하며 TLS를 사용할 때 ALPN도 제공한다. `http.address(server)`는 실제 리스너 주소를 반환한다. `http.accept(server)`는 다음 `http.Request`를 기다린다. 요청의 메서드, 쿼리를 포함한 경로, 프로토콜은 `http.method`, `http.target`, `http.protocol`로 읽는다. `http.body_bytes(request)`는 원본 `[u8]` 본문을 반환한다. `http.body(request)`는 `Result<str, str>`를 반환하며 잘못된 UTF-8은 `InvalidData` 오류다. 기존에 `str`을 사용하던 호출은 `?` 또는 `match`로 결과를 처리한다. `http.headers(request)`는 `Result<[(str, str)], str>`를 반환한다.

### HTTP 응답

| 함수 | 반환값과 동작 |
| --- | --- |
| `http.respond(request, status, body)` | `Result<(), str>`. `Content-Type`을 `text/plain; charset=utf-8`로 설정하여 UTF-8 본문을 전송한다. |
| `http.respond_with_content_type(request, status, content_type, body)` | `Result<(), str>`. 지정한 `Content-Type`으로 UTF-8 본문을 전송한다. |
| `http.respond_bytes(request, status, headers, body)` | `Result<(), str>`. `[(str, str)]` 헤더와 `[u8]` 본문을 보낸다. `Content-Type`을 생략하면 `application/octet-stream`을 사용한다. |

요청 하나에 200–599 범위의 최종 응답을 한 번만 보낼 수 있다. 204, 205, 304 상태의 응답 본문은 비어 있어야 한다. 응답 없이 요청을 해제하면 서버는 503을 반환한다.

`respond_with_content_type`의 `content_type`은 비어 있거나 공백만으로 구성된 문자열일 수 없으며, CR/LF 등 허용되지 않는 HTTP 헤더 값을 포함하면 오류를 반환한다. 이 검사는 헤더 값의 유효성을 확인하는 것이며, MIME 타입의 문법이나 본문과의 일치 여부까지 검증하지는 않는다. 상태 코드, 본문 길이 또는 헤더 검증에 실패한 뒤에는 요청이 여전히 유효하면 올바른 값으로 다시 응답할 수 있다.

HTML, CSS, JavaScript, JSON 등 일반 텍스트 이외의 형식으로 해석해야 하는 UTF-8 본문에는 `respond_with_content_type`을 사용한다.

| 본문 형식 | Content-Type 예시 |
| --- | --- |
| 일반 텍스트 | `text/plain; charset=utf-8` |
| HTML | `text/html; charset=utf-8` |
| CSS | `text/css; charset=utf-8` |
| JavaScript | `text/javascript; charset=utf-8` |
| JSON | `application/json` |
| SVG | `image/svg+xml` |

예를 들어 HTML 파일을 제공하는 요청 처리 함수는 다음과 같이 작성할 수 있다.

```avocet
use std.http
use std.fs

fn serve_html(request: http.Request, path: str) -> Result<(), str> {
    let content = fs.read_text(path)?
    return http.respond_with_content_type(
        request,
        200,
        "text/html; charset=utf-8",
        content
    )
}
```

헤더 이름은 소문자로 정규화한다. 목록은 같은 이름의 여러 값을 순서대로 보존한다. 받은 헤더 값이 UTF-8로 해석되지 않으면 헤더를 반환하는 함수는 `InvalidData`로 실패한다. 전송 시에는 잘못된 헤더 이름과 값, `Host`, `Content-Length`, `Transfer-Encoding` 같은 전송 계층 관리 헤더를 거부한다. `body`에는 실제 본문을 전달한다.

### 제한 사항

HTTP 본문과 개별 TCP 읽기·쓰기에는 8 MiB 한도를 적용한다. HTTP 요청과 응답 본문은 버퍼링하며 `Content-Type`은 보낸 바이트의 형식을 나타낸다. `std.net`과 `std.http`는 네이티브 타깃에서 지원한다.

[이미지 왕복 예제](../../docs/examples/recipes/16-image-roundtrip.avo)는 `std.fs`에서 읽은 바이트를 HTTP로 전송하고 `std.mime`으로 조회한 형식을 헤더에 담는다.

[`fetch_dashboard` 예제](../../docs/examples/recipes/13-fetch-dashboard.avo)는 루프백 서버와 `task.scope`를 사용해 두 HTTP 요청을 병렬 실행한다.

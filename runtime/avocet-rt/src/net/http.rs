use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::{Method, Response, StatusCode, Uri, Version};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinSet};

use super::{
    DEADLINE, LIMIT, Network, Socket, entry, handle, invalid, protocol_error, resource, wait,
};
use crate::sys::{arg, byte_vec, new_bytes, new_str, result};
use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};

type Body = Full<Bytes>;
type Reply = Response<Body>;
type Received = (i64, HeaderMap, Bytes);

const DEFAULT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";

struct AbortOnDrop(AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct Server {
    pub(super) address: SocketAddr,
    requests: tokio::sync::Mutex<mpsc::Receiver<Arc<Request>>>,
    _listener: AbortOnDrop,
}

pub(crate) struct Request {
    method: String,
    target: String,
    body: Bytes,
    headers: HeaderMap,
    protocol: &'static str,
    respond: Mutex<Option<oneshot::Sender<Reply>>>,
}

async fn read_body(body: Incoming) -> io::Result<Bytes> {
    Limited::new(body, LIMIT)
        .collect()
        .await
        .map(|body| body.to_bytes())
        .map_err(protocol_error)
}

fn text_body(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// The caller supplies a valid Avocet list of pairs of strings.
unsafe fn outbound_headers(items: *const u8) -> io::Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for item in unsafe { crate::collections::list_elems_raw(items) } {
        let pair = *item as *const i64;
        let (name, value) = unsafe {
            (
                arg(pair.read() as *const u8),
                arg(pair.add(1).read() as *const u8),
            )
        };
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid("invalid HTTP header name"))?;
        if matches!(
            name.as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "upgrade"
                | "keep-alive"
                | "proxy-connection"
                | "te"
                | "trailer"
        ) {
            return Err(invalid("header is managed by the HTTP transport"));
        }
        let value =
            HeaderValue::from_str(value).map_err(|_| invalid("invalid HTTP header value"))?;
        headers.try_append(name, value).map_err(protocol_error)?;
    }
    Ok(headers)
}

fn incoming_headers(headers: &HeaderMap) -> io::Result<i64> {
    let entries = headers
        .iter()
        .map(|(name, value)| Ok((name.as_str(), text_body(value.as_bytes())?)))
        .collect::<io::Result<Vec<_>>>()?;
    let items: Vec<_> = entries
        .into_iter()
        .map(|(name, value)| {
            let pair = crate::alloc::avocet_alloc(16, 8).cast::<i64>();
            unsafe {
                pair.write(new_str(name));
                pair.add(1).write(new_str(value));
            }
            pair as i64
        })
        .collect();
    Ok(crate::core::new_list(&items) as i64)
}

async fn request(
    method: String,
    url: String,
    body: Bytes,
    headers: HeaderMap,
    ca_file: String,
    prior_h2: bool,
) -> io::Result<Received> {
    let uri = url.parse::<Uri>().map_err(protocol_error)?;
    let scheme = uri
        .scheme_str()
        .filter(|s| matches!(*s, "http" | "https"))
        .ok_or_else(|| invalid("expected an absolute http:// or https:// URL"))?;
    let host = uri.host().ok_or_else(|| invalid("missing URL hostname"))?;
    let authority = uri
        .authority()
        .ok_or_else(|| invalid("missing URL authority"))?;
    if authority.as_str().contains('@') || prior_h2 && scheme != "http" {
        return Err(invalid(
            "invalid URL authority or HTTP/2 prior knowledge scheme",
        ));
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = match uri.port_u16() {
        Some(port) => port,
        // The parsed host still includes IPv6 brackets. Any remaining suffix
        // in the authority is an explicit port that failed to parse.
        None if authority.as_str() != host => return Err(invalid("invalid URL port")),
        None => default_port,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let method = method.parse::<Method>().map_err(protocol_error)?;
    if body.len() > LIMIT {
        return Err(invalid("request body exceeds 8388608 bytes"));
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    if scheme == "https" {
        return Err(super::unsupported_tls());
    }
    let tcp = TcpStream::connect((host, port)).await?;
    let (socket, h2): (Socket, bool) = if scheme == "https" {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        {
            let config = super::tls::client(&ca_file, &[b"h2", b"http/1.1"]).await?;
            let tls = super::tls::connect(config, tcp, host.to_owned()).await?;
            let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
            (Box::new(tls), h2)
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            let _ = ca_file;
            return Err(super::unsupported_tls());
        }
    } else {
        (Box::new(tcp), prior_h2)
    };
    let mut builder = hyper::Request::builder().method(method);
    *builder.headers_mut().expect("valid request builder") = headers;
    if h2 {
        builder = builder.uri(uri).version(Version::HTTP_2);
    } else {
        builder = builder
            .header(hyper::header::HOST, authority.as_str())
            .uri(uri.path_and_query().map_or("/", |pq| pq.as_str()))
            .version(Version::HTTP_11);
    }
    let request = builder.body(Full::new(body)).map_err(protocol_error)?;
    let io = TokioIo::new(socket);
    let (response, _connection) = if h2 {
        let (mut sender, connection) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), io)
                .await
                .map_err(protocol_error)?;
        let driver = AbortOnDrop(tokio::spawn(connection).abort_handle());
        (
            sender.send_request(request).await.map_err(protocol_error)?,
            driver,
        )
    } else {
        let (mut sender, connection) = hyper::client::conn::http1::handshake(io)
            .await
            .map_err(protocol_error)?;
        let driver = AbortOnDrop(tokio::spawn(connection).abort_handle());
        (
            sender.send_request(request).await.map_err(protocol_error)?,
            driver,
        )
    };
    let (parts, body) = response.into_parts();
    Ok((
        i64::from(parts.status.as_u16()),
        parts.headers,
        read_body(body).await?,
    ))
}

pub(crate) fn get(url: String) -> io::Result<String> {
    wait(async move {
        let (status, _, body) = request(
            "GET".into(),
            url,
            Bytes::new(),
            HeaderMap::new(),
            String::new(),
            false,
        )
        .await?;
        let body = text_body(&body)?;
        if (200..300).contains(&status) {
            Ok(body.to_owned())
        } else {
            Err(protocol_error(format_args!("HTTP status {status}")))
        }
    })
}

fn reply_with_content_type(
    status: StatusCode,
    text: impl Into<Bytes>,
    content_type: HeaderValue,
) -> Reply {
    let mut reply = Response::new(Full::new(text.into()));

    *reply.status_mut() = status;

    reply.headers_mut().insert(CONTENT_TYPE, content_type);

    reply
}

fn reply(status: StatusCode, text: impl Into<Bytes>) -> Reply {
    reply_with_content_type(status, text, HeaderValue::from_static(DEFAULT_CONTENT_TYPE))
}

async fn dispatch(
    input: hyper::Request<Incoming>,
    send: mpsc::Sender<Arc<Request>>,
) -> Result<Reply, Infallible> {
    let (parts, incoming) = input.into_parts();
    let response = async move {
        let body = match read_body(incoming).await {
            Ok(body) => body,
            Err(_) => {
                return reply(StatusCode::BAD_REQUEST, "invalid or oversized request body");
            }
        };
        let (respond, receive) = oneshot::channel();
        let request = Request {
            method: parts.method.to_string(),
            target: parts
                .uri
                .path_and_query()
                .map_or("/", |uri| uri.as_str())
                .to_owned(),
            protocol: if parts.version == Version::HTTP_2 {
                "HTTP/2"
            } else {
                "HTTP/1.1"
            },
            body,
            headers: parts.headers,
            respond: Mutex::new(Some(respond)),
        };
        if send.send(Arc::new(request)).await.is_err() {
            return reply(StatusCode::SERVICE_UNAVAILABLE, "server closed");
        }
        receive
            .await
            .unwrap_or_else(|_| reply(StatusCode::SERVICE_UNAVAILABLE, "request dropped"))
    };
    Ok(tokio::time::timeout(DEADLINE, response)
        .await
        .unwrap_or_else(|_| reply(StatusCode::GATEWAY_TIMEOUT, "request timed out")))
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
type TlsListener = Option<tokio_rustls::TlsAcceptor>;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
#[derive(Clone, Default)]
struct TlsListener;

async fn listen(address: String, tls: TlsListener) -> io::Result<Network> {
    let listener = TcpListener::bind(address).await?;
    let address = listener.local_addr()?;
    let (send, requests) = mpsc::channel(32);
    let driver = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept(), if connections.len() < 128 => {
                    let Ok((socket, _)) = accepted else { break };
                    let send = send.clone();
                    let tls = tls.clone();
                    connections.spawn(async move {
                        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
                        let socket: Socket = if let Some(tls) = tls {
                            match tokio::time::timeout(DEADLINE, tls.accept(socket)).await {
                                Ok(Ok(socket)) => Box::new(socket),
                                _ => return,
                            }
                        } else {
                            Box::new(socket)
                        };
                        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
                        let socket: Socket = { let _ = tls; Box::new(socket) };
                        let service = hyper::service::service_fn(move |input| dispatch(input, send.clone()));
                        let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                            .serve_connection(TokioIo::new(socket), service).await;
                    });
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });
    Ok(Network::HttpServer(Arc::new(Server {
        address,
        requests: tokio::sync::Mutex::new(requests),
        _listener: AbortOnDrop(driver.abort_handle()),
    })))
}

entry!(avocet_http_get_text(url: *const u8) {
    result("GET", get(unsafe { arg(url) }.to_owned()), |body| new_str(&body)) as i64
});

entry!(avocet_http_get_json(url: *const u8, layout: *const u8) {
    let body = get(unsafe { arg(url) }.to_owned());
    let value = body.and_then(|text| {
        unsafe { crate::json::decode(text.as_bytes(), layout) }.map_err(protocol_error)
    });
    result("GET JSON", value, |word| word) as i64
});

entry!(avocet_http_request(method: *const u8, url: *const u8, body: *const u8) {
    unsafe { avocet_http_request_with_options(method, url, body, std::ptr::null(), 0) }
});

entry!(avocet_http_request_with_options(method: *const u8, url: *const u8, body: *const u8, ca: *const u8, h2: i64) {
    let (method, url, body, ca) = unsafe { (arg(method).to_owned(), arg(url).to_owned(), arg(body).to_owned(), arg(ca).to_owned()) };
    let value = wait(request(method, url, Bytes::from(body), HeaderMap::new(), ca, h2 != 0))
        .and_then(|(status, _, body)| Ok((status, text_body(&body)?.to_owned())));
    result("HTTP request", value, |(status, body)| {
        let tuple = crate::alloc::avocet_alloc(16, 8).cast::<i64>();
        unsafe {
            tuple.write(status);
            tuple.add(1).write(new_str(&body));
        }
        tuple as i64
    }) as i64
});

entry!(avocet_http_request_bytes(method: *const u8, url: *const u8, headers: *const u8, body: *const u8) {
    unsafe { avocet_http_request_bytes_with_options(method, url, headers, body, std::ptr::null(), 0) }
});

entry!(avocet_http_request_bytes_with_options(method: *const u8, url: *const u8, headers: *const u8, body: *const u8, ca: *const u8, h2: i64) {
    let value = (|| {
        let (method, url, ca) = unsafe { (arg(method).to_owned(), arg(url).to_owned(), arg(ca).to_owned()) };
        let headers = unsafe { outbound_headers(headers) }?;
        let body = unsafe { body_arg(body) }?;
        let (status, headers, body) = wait(request(method, url, body, headers, ca, h2 != 0))?;
        Ok((status, incoming_headers(&headers)?, body))
    })();
    result("HTTP request", value, |(status, headers, body)| {
        let fields = [status, headers, new_bytes(&body)];
        let tuple = crate::alloc::avocet_alloc(size_of_val(&fields), align_of::<i64>()).cast::<i64>();
        unsafe { tuple.copy_from_nonoverlapping(fields.as_ptr(), fields.len()) };
        tuple as i64
    }) as i64
});

unsafe fn body_arg(body: *const u8) -> io::Result<Bytes> {
    if unsafe { crate::collections::list_elems_raw(body) }.len() > LIMIT {
        return Err(invalid("HTTP body exceeds 8388608 bytes"));
    }
    Ok(Bytes::from(unsafe { byte_vec(body) }))
}

entry!(avocet_http_listen(address: *const u8) {
    let address = unsafe { arg(address) }.to_owned();
    result("HTTP listen", wait(listen(address, TlsListener::default())), handle) as i64
});

entry!(avocet_http_address(server: i64) {
    unsafe { super::avocet_net_address(server) }
});

entry!(avocet_http_listen_tls(address: *const u8, cert: *const u8, key: *const u8) {
    let (address, cert, key) = unsafe { (arg(address).to_owned(), arg(cert).to_owned(), arg(key).to_owned()) };
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    let value = wait(async move {
        let tls = super::tls::server(&cert, &key, &[b"h2", b"http/1.1"]).await?;
        listen(address, Some(tls)).await
    });
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let value = { let _ = (address, cert, key); Err(super::unsupported_tls()) };
    result("HTTPS listen", value, handle) as i64
});

entry!(avocet_http_accept(server: i64) {
    let Network::HttpServer(server) = (unsafe { resource(server) }) else {
        return result("HTTP accept", Err(invalid("expected HTTP server")), handle) as i64;
    };
    let server = Arc::clone(server);
    result("HTTP accept", wait(async move {
        loop {
            let request = server.requests.lock().await.recv().await
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "server closed"))?;
            if request.respond.lock().unwrap().as_ref().is_some_and(|reply| !reply.is_closed()) {
                return Ok(Network::Request(request));
            }
        }
    }), handle) as i64
});

entry!(avocet_http_method(request: i64) {
    let Network::Request(request) = (unsafe { resource(request) }) else { unreachable!() };
    new_str(&request.method)
});

entry!(avocet_http_target(request: i64) {
    let Network::Request(request) = (unsafe { resource(request) }) else { unreachable!() };
    new_str(&request.target)
});

entry!(avocet_http_body(request: i64) {
    let Network::Request(request) = (unsafe { resource(request) }) else { unreachable!() };
    result("HTTP request body", text_body(&request.body), new_str) as i64
});

entry!(avocet_http_body_bytes(request: i64) {
    let Network::Request(request) = (unsafe { resource(request) }) else { unreachable!() };
    new_bytes(&request.body)
});

entry!(avocet_http_headers(request: i64) {
    let Network::Request(request) = (unsafe { resource(request) }) else { unreachable!() };
    result("HTTP request headers", incoming_headers(&request.headers), |headers| headers) as i64
});

entry!(avocet_http_protocol(request: i64) {
    let Network::Request(request) = (unsafe { resource(request) }) else { unreachable!() };
    new_str(request.protocol)
});

entry!(avocet_http_respond(
    request: i64,
    status: i64,
    body: *const u8
) {
    let value = (|| {
        let Network::Request(request) =
            (unsafe { resource(request) })
        else {
            return Err(invalid("expected HTTP request"));
        };

        let body = unsafe { arg(body) };

        send_text_response(request, status, body, DEFAULT_CONTENT_TYPE)
    })();

    result("HTTP response", value, |()| 0) as i64
});

entry!(avocet_http_respond_with_content_type(
    request: i64,
    status: i64,
    content_type: *const u8,
    body: *const u8
) {
    let value = (|| {
        let Network::Request(request) =
            (unsafe { resource(request) })
        else {
            return Err(invalid("expected HTTP request"));
        };

        let (content_type, body) = unsafe {
            (arg(content_type), arg(body))
        };

        send_text_response(request, status, body, content_type)
    })();

    result("HTTP response", value, |()| 0) as i64
});

entry!(avocet_http_respond_bytes(request: i64, status: i64, headers: *const u8, body: *const u8) {
    let value = (|| {
        let Network::Request(request) = (unsafe { resource(request) }) else {
            return Err(invalid("expected HTTP request"));
        };
        let mut headers = unsafe { outbound_headers(headers) }?;
        if !headers.contains_key(CONTENT_TYPE) {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
        }
        send_response(request, status, unsafe { body_arg(body) }?, headers)
    })();
    result("HTTP response", value, |()| 0) as i64
});

fn send_text_response(
    request: &Request,
    status: i64,
    body: &str,
    content_type: &str,
) -> io::Result<()> {
    if body.len() > LIMIT {
        return Err(invalid("response exceeds 8388608 bytes"));
    }
    send_response(
        request,
        status,
        Bytes::copy_from_slice(body.as_bytes()),
        content_type_headers(content_type)?,
    )
}

fn content_type_headers(content_type: &str) -> io::Result<HeaderMap> {
    if content_type.trim().is_empty() {
        return Err(invalid("Content-Type must not be empty"));
    }
    let content_type = HeaderValue::from_str(content_type)
        .map_err(|_| invalid("invalid Content-Type header value"))?;
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, content_type);
    Ok(headers)
}

fn send_response(
    request: &Request,
    status: i64,
    body: Bytes,
    headers: HeaderMap,
) -> io::Result<()> {
    let status = u16::try_from(status)
        .ok()
        .and_then(|s| StatusCode::from_u16(s).ok())
        .filter(|s| (200..600).contains(&s.as_u16()))
        .ok_or_else(|| invalid("expected final HTTP status in 200 through 599"))?;

    if body.len() > LIMIT {
        return Err(invalid("response exceeds 8388608 bytes"));
    }

    if !body.is_empty() && matches!(status.as_u16(), 204 | 205 | 304) {
        return Err(invalid("this status requires an empty response body"));
    }

    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    *response.headers_mut() = headers;

    let sender = request
        .respond
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| invalid("request already answered"))?;

    sender
        .send(response)
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "request no longer active"))
}

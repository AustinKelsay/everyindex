use super::{
    check_token,
    protocol::{Health, Listing, Peek, Search, Status},
    safe_ip,
};
use crate::catalog::Catalog;
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const MAX_REQUEST: usize = 256 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
const WORKERS: usize = 8;

struct Node {
    path: PathBuf,
    name: String,
    token: Option<String>,
}

/// Owns the listener. Shutdown stops admission and joins all outstanding requests.
pub struct PeerServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl PeerServer {
    /// Check the resolved address before installing a service or opening a listener.
    pub fn validate_bind(addr: SocketAddr, allow_non_tailnet: bool) -> io::Result<()> {
        if !allow_non_tailnet && !safe_ip(addr.ip()) {
            return Err(io::Error::other(
                "bind must be Tailnet or loopback (override with --allow-non-tailnet)",
            ));
        }
        Ok(())
    }

    pub fn start(
        path: PathBuf,
        addr: SocketAddr,
        name: String,
        token: Option<String>,
        no_auth: bool,
        allow_non_tailnet: bool,
    ) -> io::Result<Self> {
        Self::validate_bind(addr, allow_non_tailnet)?;
        if !addr.ip().is_loopback() && token.is_none() && !no_auth {
            return Err(io::Error::other(
                "non-loopback bind requires a token (--token-file, EIDX_PEER_TOKEN, --token or explicit --no-auth)",
            ));
        }
        if let Some(t) = &token {
            check_token(t).map_err(io::Error::other)?;
            if no_auth {
                return Err(io::Error::other("cannot combine --no-auth with a token"));
            }
        }
        Catalog::open_readonly(&path)
            .map_err(|_| io::Error::other("cannot open existing Catalog read-only"))?;
        let socket = TcpListener::bind(addr)?;
        socket.set_nonblocking(true)?;
        let addr = socket.local_addr()?;
        let node = Arc::new(Node { path, name, token });
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let listener = thread::Builder::new().spawn(move || {
            let mut workers: Vec<JoinHandle<()>> = Vec::new();
            while !done.load(Ordering::Acquire) {
                workers.retain(|w| !w.is_finished());
                if workers.len() < WORKERS
                    && let Ok((stream, _)) = socket.accept()
                {
                    let node = node.clone();
                    if let Ok(worker) = thread::Builder::new().spawn(move || {
                        let _ = serve(stream, &node);
                    }) {
                        workers.push(worker);
                    }
                } else {
                    thread::park_timeout(Duration::from_millis(10));
                }
            }
            drop(socket);
            for worker in workers {
                let _ = worker.join();
            }
        })?;
        Ok(Self {
            addr,
            stop,
            listener: Some(listener),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn shutdown(self) {
        drop(self);
    }
}

impl Drop for PeerServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.listener.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

fn serve(mut stream: TcpStream, node: &Node) -> io::Result<()> {
    // macOS accepts sockets with the listener's nonblocking flag, unlike Linux.
    stream.set_nonblocking(false)?;
    let (status, body) = match handle(&mut stream, node) {
        Ok(body) if body.len() <= super::protocol::MAX_RESPONSE => ("200 OK", body),
        Ok(_) => (FAILED, b"{\"ok\":false}".to_vec()),
        Err(status) => (status, b"{\"ok\":false}".to_vec()),
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    for mut bytes in [header.as_bytes(), body.as_slice()] {
        while !bytes.is_empty() {
            stream.set_write_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
            let n = stream.write(bytes)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            bytes = &bytes[n..];
        }
    }
    Ok(())
}

const BAD: &str = "400 Bad Request";
const LARGE: &str = "413 Payload Too Large";
const FAILED: &str = "500 Internal Server Error";
const UNAUTHORIZED: &str = "401 Unauthorized";
type Response = Result<Vec<u8>, &'static str>;

fn handle(stream: &mut TcpStream, node: &Node) -> Response {
    // One request per socket. Bound total bytes and wall time, even for a trickling sender.
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    let mut bytes = vec![0; MAX_REQUEST];
    let mut used: usize = 0;
    let mut read_more = |buf: &mut [u8]| {
        if buf.is_empty() {
            return Err(LARGE);
        }
        let timeout = "408 Request Timeout";
        stream
            .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))
            .map_err(|_| timeout)?;
        match stream.read(buf) {
            Ok(0) => Err(BAD),
            Ok(n) => Ok(n),
            Err(_) => Err(timeout),
        }
    };
    let end = loop {
        let start = used.saturating_sub(3);
        used += read_more(&mut bytes[used..])?;
        if let Some(pos) = bytes[start..used].windows(4).position(|w| w == b"\r\n\r\n") {
            break start + pos + 4;
        }
    };
    let (head, body) = bytes.split_at_mut(end);
    // The request byte budget also bounds the number of lines.
    let mut headers = vec![httparse::EMPTY_HEADER; head.iter().filter(|&&b| b == b'\n').count()];
    let mut req = httparse::Request::new(&mut headers);
    if !req.parse(head).map_err(|_| BAD)?.is_complete() {
        return Err(BAD);
    }
    let mut auth = None;
    let mut length = None;
    for h in req.headers.iter() {
        match h.name.to_ascii_lowercase().as_str() {
            "authorization" => {
                if auth.replace(h.value).is_some() {
                    return Err(BAD);
                }
            }
            "content-length" => {
                if length.is_some() || !h.value.iter().all(u8::is_ascii_digit) {
                    return Err(BAD);
                }
                length = Some(
                    std::str::from_utf8(h.value)
                        .map_err(|_| BAD)?
                        .parse::<usize>()
                        .map_err(|_| BAD)?,
                );
            }
            "transfer-encoding" | "origin" => return Err(BAD),
            _ => {}
        }
    }
    if let Some(token) = &node.token {
        let supplied = auth
            .and_then(|a| a.strip_prefix(b"Bearer "))
            .ok_or(UNAUTHORIZED)?;
        if !bool::from(token.as_bytes().ct_eq(supplied)) {
            return Err(UNAUTHORIZED);
        }
    }
    let path = req.path.ok_or(BAD)?;
    let method = match path {
        "/v1/health" | "/v1/status" => "GET",
        "/v1/search" | "/v1/peek" => "POST",
        _ => return Err("404 Not Found"),
    };
    if req.method != Some(method) {
        return Err("405 Method Not Allowed");
    }
    let len = length.unwrap_or(0);
    // Only typed JSON searches need the larger budget for two vectors.
    let json_search = path == "/v1/search"
        && req.headers.iter().any(|h| {
            h.name.eq_ignore_ascii_case("content-type")
                && h.value
                    .split(|&b| b == b';')
                    .next()
                    .is_some_and(|v| v.eq_ignore_ascii_case(b"application/json"))
        });
    if len > body.len() || (!json_search && end + len > 64 * 1024) {
        return Err(LARGE);
    }
    let mut received = used - end;
    while received < len {
        received += read_more(&mut body[received..len])?;
    }
    dispatch(node, path, &body[..len])
}

fn dispatch(node: &Node, path: &str, body: &[u8]) -> Response {
    if path == "/v1/health" {
        return serde_json::to_vec(&Health {
            ok: true,
            version: env!("CARGO_PKG_VERSION").into(),
            node_name: node.name.clone(),
            read_only: true,
        })
        .map_err(|_| FAILED);
    }
    let catalog = Catalog::open_readonly(&node.path).map_err(|_| FAILED)?;
    match path {
        "/v1/status" => {
            let s = catalog.stats().map_err(|_| FAILED)?;
            serde_json::to_vec(&Status {
                sources: s.sources,
                active_items: s.active_items,
                stale_items: s.stale_items,
                segments: s.segments,
                interpretations: s.interpretations,
                embeddings: s.embeddings,
                decisions: s.decisions,
            })
        }
        "/v1/search" => {
            let request = serde_json::from_slice::<Search>(body).map_err(|_| BAD)?;
            let context = request.include_rerank_context;
            let chronological = request.chronological;
            let (query, vectors) = request.into_query().ok_or(BAD)?;
            let plan = catalog.plan_peer_search(&query);
            catalog.check_people_scope(&plan.query).map_err(|_| BAD)?;
            if chronological {
                if vectors.visual_only || context || !query.decision_filters.is_empty() {
                    return Err(BAD);
                }
                let (matches, confident) = if plan.chronological() {
                    (catalog.search_by_media(&plan.query).map_err(|_| BAD)?, true)
                } else {
                    catalog
                        .timed_text_matches(&plan, &vectors)
                        .map_err(|_| BAD)?
                };
                serde_json::to_vec(&Listing { matches, confident })
            } else if context && !plan.metadata_only {
                serde_json::to_vec(&catalog.peer_candidates(&plan, &vectors).map_err(|_| BAD)?)
            } else {
                serde_json::to_vec(
                    &catalog
                        .search_plan(
                            &plan,
                            crate::catalog::search::Embeddings::Provided(&vectors),
                        )
                        .map_err(|_| BAD)?,
                )
            }
        }
        "/v1/peek" => {
            let peek = serde_json::from_slice::<Peek>(body).map_err(|_| BAD)?;
            let rerank_preview = peek.rerank_preview;
            let request = peek.into_request().ok_or(BAD)?;
            serde_json::to_vec(
                &catalog
                    .peek_inner(&request, rerank_preview)
                    .map_err(|_| BAD)?,
            )
        }
        _ => return Err("404 Not Found"),
    }
    .map_err(|_| FAILED)
}

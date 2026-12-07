// SPDX-License-Identifier: GPL-3.0-only

//! A tiny non-blocking HTTP/1.1 server.
//!
//! Plugins run on the server's tick thread, so this server never blocks.
//! The scheduled task calls [`HttpServer::tick`] once per tick: it accepts
//! pending connections, advances each connection state machine and returns.
//! Prometheus scrapes are small, so a simple read-header/write-response
//! lifecycle with `Connection: close` is enough.

use std::{
    io::{ErrorKind, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_plugin_api::Server;
use tracing::{info, warn};

use crate::{config::Config, metrics, stats::Stats};

const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_ACCEPTS_PER_TICK: usize = 16;
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
const METRICS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Shared HTTP listener and its live connections.
pub struct HttpServer {
    listen_addr: SocketAddr,
    listener: Mutex<Option<TcpListener>>,
    connections: Mutex<Vec<Connection>>,
    stats: Arc<Stats>,
    config: Config,
    stopped: AtomicBool,
}

impl HttpServer {
    /// Binds the configured address and prepares the listener.
    pub fn bind(config: Config, stats: Arc<Stats>) -> Result<Self, String> {
        let addr: SocketAddr = config
            .address
            .parse()
            .map_err(|e| format!("invalid listen address {:?}: {e}", config.address))?;

        let listener =
            TcpListener::bind(addr).map_err(|e| format!("could not bind {addr}: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("could not set listener non-blocking: {e}"))?;

        let listen_addr = listener.local_addr().unwrap_or(addr);

        Ok(Self {
            listen_addr,
            listener: Mutex::new(Some(listener)),
            connections: Mutex::new(Vec::new()),
            stats,
            config,
            stopped: AtomicBool::new(false),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    /// Stops accepting and drops all connections.
    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(listener) = self
            .listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            drop(listener);
        }
        if let Ok(mut connections) = self.connections.lock() {
            connections.clear();
        }
        self.stats.connections.store(0, Ordering::Relaxed);
        info!("Prometheus exporter stopped listening");
    }

    /// Advances the HTTP server by one step. Must never block.
    pub fn tick(&self, server: &Server) {
        if self.stopped.load(Ordering::Relaxed) {
            return;
        }

        if self.config.collect_system {
            self.stats.maybe_refresh_sys_info(server);
        }

        let mut connections = {
            let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };

        connections.retain(|connection| !connection.is_done());
        self.accept(&mut connections);

        for connection in &mut connections {
            connection.drive(server, &self.config, &self.stats);
        }

        connections.retain(|connection| !connection.is_done());

        let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        guard.extend(connections);
        self.stats
            .connections
            .store(guard.len() as u64, Ordering::Relaxed);
    }

    fn accept(&self, connections: &mut Vec<Connection>) {
        let guard = self.listener.lock().unwrap_or_else(|e| e.into_inner());
        let Some(listener) = guard.as_ref() else {
            return;
        };

        let max_connections = self.config.max_connections.max(1);
        for _ in 0..MAX_ACCEPTS_PER_TICK {
            if connections.len() >= max_connections {
                break;
            }
            match listener.accept() {
                Ok((stream, _peer)) => {
                    let _ = stream.set_nonblocking(true);
                    let _ = stream.set_nodelay(true);
                    connections.push(Connection::new(stream));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    warn!("HTTP accept failed: {e}");
                    self.stats.errors.fetch_add(1, Ordering::Relaxed);
                    break;
                }
            }
        }
    }
}

struct Connection {
    stream: TcpStream,
    input: Vec<u8>,
    output: Vec<u8>,
    written: usize,
    state: State,
    created: Instant,
}

enum State {
    Reading,
    Writing,
    Done,
}

impl Connection {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            input: Vec::with_capacity(1024),
            output: Vec::new(),
            written: 0,
            state: State::Reading,
            created: Instant::now(),
        }
    }

    fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    fn drive(&mut self, server: &Server, config: &Config, stats: &Stats) {
        if self.created.elapsed() > CONNECTION_TIMEOUT {
            self.state = State::Done;
            return;
        }

        match self.state {
            State::Reading => self.read_request(server, config, stats),
            State::Writing => self.write_response(),
            State::Done => {}
        }
    }

    fn read_request(&mut self, server: &Server, config: &Config, stats: &Stats) {
        let mut chunk = [0u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.state = State::Done;
                    return;
                }
                Ok(n) => {
                    self.input.extend_from_slice(&chunk[..n]);
                    if self.input.len() > MAX_REQUEST_BYTES {
                        stats.errors.fetch_add(1, Ordering::Relaxed);
                        self.queue_response(
                            Response::text(
                                431,
                                "Request Header Fields Too Large",
                                "request too large\n",
                            ),
                            false,
                        );
                        return;
                    }
                    if let Some(end) = find_header_end(&self.input) {
                        let head = self.input[..end].to_vec();
                        self.handle_request(&head, server, config, stats);
                        return;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.state = State::Done;
                    return;
                }
            }
        }
    }

    fn handle_request(&mut self, head: &[u8], server: &Server, config: &Config, stats: &Stats) {
        let Ok(text) = std::str::from_utf8(head) else {
            stats.requests.fetch_add(1, Ordering::Relaxed);
            stats.errors.fetch_add(1, Ordering::Relaxed);
            self.queue_response(Response::text(400, "Bad Request", "bad request\n"), false);
            return;
        };

        let request_line = text.lines().next().unwrap_or("").trim_end_matches('\r');
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let version = parts.next().unwrap_or("");

        stats.requests.fetch_add(1, Ordering::Relaxed);

        if target.is_empty() || !version.starts_with("HTTP/1.") {
            stats.errors.fetch_add(1, Ordering::Relaxed);
            self.queue_response(Response::text(400, "Bad Request", "bad request\n"), false);
            return;
        }

        let is_head = method.eq_ignore_ascii_case("HEAD");
        if !is_head && !method.eq_ignore_ascii_case("GET") {
            stats.errors.fetch_add(1, Ordering::Relaxed);
            self.queue_response(
                Response::text(405, "Method Not Allowed", "method not allowed\n"),
                false,
            );
            return;
        }

        let path = target.split(['?', '#']).next().unwrap_or("/");

        let response = match path {
            "/metrics" => Response {
                status: 200,
                reason: "OK",
                content_type: METRICS_CONTENT_TYPE,
                body: metrics::render(server, config, stats).into_bytes(),
            },
            "/health" | "/healthz" | "/-/healthy" => Response::text(200, "OK", "ok\n"),
            "/" => Response::text(200, "OK", "ppk-prometheus-exporter\n\n/metrics\n/health\n"),
            _ => {
                stats.errors.fetch_add(1, Ordering::Relaxed);
                Response::text(404, "Not Found", "not found\n")
            }
        };

        self.queue_response(response, is_head);
    }

    fn queue_response(&mut self, response: Response, head_only: bool) {
        let header = format!(
            "HTTP/1.1 {} {}\r\n\
             Content-Type: {}\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             Cache-Control: no-store\r\n\
             Access-Control-Allow-Origin: *\r\n\
             Server: ppk-prometheus-exporter/{}\r\n\
             \r\n",
            response.status,
            response.reason,
            response.content_type,
            response.body.len(),
            env!("CARGO_PKG_VERSION"),
        );

        self.output.clear();
        self.output.extend_from_slice(header.as_bytes());
        if !head_only {
            self.output.extend_from_slice(&response.body);
        }
        self.written = 0;
        self.state = State::Writing;
        self.write_response();
    }

    fn write_response(&mut self) {
        loop {
            if self.written >= self.output.len() {
                let _ = self.stream.shutdown(Shutdown::Write);
                self.state = State::Done;
                return;
            }
            match self.stream.write(&self.output[self.written..]) {
                Ok(0) => {
                    self.state = State::Done;
                    return;
                }
                Ok(n) => {
                    self.written += n;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.state = State::Done;
                    return;
                }
            }
        }
    }
}

struct Response {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Response {
    fn text(status: u16, reason: &'static str, body: &str) -> Self {
        Self {
            status,
            reason,
            content_type: "text/plain; charset=utf-8",
            body: body.as_bytes().to_vec(),
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .or_else(|| buf.windows(2).position(|window| window == b"\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_crlf_header_end() {
        assert_eq!(find_header_end(b"GET / HTTP/1.1\r\n\r\n"), Some(14));
        assert_eq!(
            find_header_end(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n"),
            Some(38)
        );
    }

    #[test]
    fn finds_lf_header_end() {
        assert_eq!(find_header_end(b"GET / HTTP/1.1\n\n"), Some(14));
    }

    #[test]
    fn incomplete_header_is_not_found() {
        assert_eq!(
            find_header_end(b"GET /metrics HTTP/1.1\r\nHost: local"),
            None
        );
    }
}

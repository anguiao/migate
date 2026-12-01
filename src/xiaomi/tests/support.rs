use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType, IsCa, Issuer,
    KeyPair,
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use time::OffsetDateTime;

const MAX_REQUEST_BYTES: usize = 1024 * 1024;

pub(in crate::xiaomi) fn disable_nagle(stream: &TcpStream) {
    // Let the MQTT fixtures control frame timing independently of TCP's delayed ACKs.
    stream.set_nodelay(true).unwrap();
}

pub(crate) struct ReceivedRequest {
    pub target: String,
    pub headers: String,
    pub body: String,
}

pub(crate) struct MockResponse {
    wire: String,
    delay: Duration,
    body_prefix: Option<(usize, flume::Sender<()>)>,
    gate: Option<flume::Receiver<()>>,
    finished: Option<Box<dyn FnOnce() + Send>>,
}

impl MockResponse {
    pub fn json(status: u16, body: &str) -> Self {
        Self {
            wire: format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
            delay: Duration::ZERO,
            body_prefix: None,
            gate: None,
            finished: None,
        }
    }

    pub fn raw(wire: impl Into<String>) -> Self {
        Self {
            wire: wire.into(),
            delay: Duration::ZERO,
            body_prefix: None,
            gate: None,
            finished: None,
        }
    }

    pub fn gated(mut self, gate: flume::Receiver<()>) -> Self {
        self.gate = Some(gate);
        self
    }

    pub fn on_sent(mut self, finished: impl FnOnce() + Send + 'static) -> Self {
        self.finished = Some(Box::new(finished));
        self
    }

    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn hold_body_after(
        mut self,
        bytes: usize,
        sent: flume::Sender<()>,
        gate: flume::Receiver<()>,
    ) -> Self {
        let header_end = self.wire.find("\r\n\r\n").unwrap() + 4;
        self.body_prefix = Some((header_end + bytes, sent));
        self.gated(gate)
    }
}

pub(crate) fn mock_server(responses: Vec<MockResponse>) -> (String, Receiver<ReceivedRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for response in responses {
            let Some(mut stream) = accept_with_idle_timeout(&listener) else {
                return;
            };
            let Some(request) = read_request(&mut stream) else {
                continue;
            };
            let _ = sender.send(request);
            write_response(stream, response);
        }
    });
    (format!("http://{address}"), receiver)
}

pub(crate) fn dynamic_mock_server(
    request_limit: usize,
    respond: impl FnMut(&ReceivedRequest) -> MockResponse + Send + 'static,
) -> (String, Receiver<ReceivedRequest>) {
    start_dynamic_mock_server(request_limit, respond, accept_with_idle_timeout)
}

/// Keep the listener alive until the caller drops the returned sender.
pub(in crate::xiaomi) fn scoped_dynamic_mock_server(
    request_limit: usize,
    respond: impl FnMut(&ReceivedRequest) -> MockResponse + Send + 'static,
) -> (String, flume::Sender<()>) {
    let (lifetime, expired) = flume::bounded(0);
    let (base, _) = start_dynamic_mock_server(request_limit, respond, move |listener| {
        accept_until(listener, || expired.is_disconnected())
    });
    (base, lifetime)
}

fn start_dynamic_mock_server(
    request_limit: usize,
    mut respond: impl FnMut(&ReceivedRequest) -> MockResponse + Send + 'static,
    accept: impl Fn(&TcpListener) -> Option<Box<dyn HttpStream>> + Send + 'static,
) -> (String, Receiver<ReceivedRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for _ in 0..request_limit {
            let Some(mut stream) = accept(&listener) else {
                return;
            };
            let Some(request) = read_request(&mut stream) else {
                continue;
            };
            let response = respond(&request);
            let _ = sender.send(request);
            // Generate responses in request order, but allow each connection to finish independently.
            thread::spawn(move || write_response(stream, response));
        }
    });
    (format!("http://{address}"), receiver)
}

fn write_response(mut stream: Box<dyn HttpStream>, response: MockResponse) {
    let mut bytes = response.wire.as_bytes();
    if let Some((split_at, sent)) = response.body_prefix {
        let (prefix, rest) = bytes.split_at(split_at);
        if stream
            .write_all(prefix)
            .and_then(|()| stream.flush())
            .is_err()
        {
            return;
        }
        let _ = sent.try_send(());
        bytes = rest;
    }
    if let Some(gate) = response.gate
        && gate.recv().is_err()
    {
        return;
    }
    thread::sleep(response.delay);
    let _ = stream.write_all(bytes);
    let _ = stream.finish();
    if let Some(finished) = response.finished {
        finished();
    }
}

fn accept_with_idle_timeout(listener: &TcpListener) -> Option<Box<dyn HttpStream>> {
    let deadline = Instant::now() + Duration::from_secs(2);
    accept_until(listener, || Instant::now() >= deadline)
}

fn accept_until(listener: &TcpListener, expired: impl Fn() -> bool) -> Option<Box<dyn HttpStream>> {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(stream) = http_stream(stream) {
                    return Some(stream);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if expired() {
                    return None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

fn read_request(stream: &mut impl Read) -> Option<ReceivedRequest> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    let (header_end, content_length) = loop {
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 || bytes.len().checked_add(read)? > MAX_REQUEST_BYTES {
            return None;
        }
        bytes.extend_from_slice(&buffer[..read]);
        if let Some(header_end) = bytes.windows(4).position(|value| value == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&bytes[..header_end + 4]).ok()?;
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(str::trim)
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .unwrap_or(0);
            if header_end + 4 + content_length > MAX_REQUEST_BYTES {
                return None;
            }
            break (header_end, content_length);
        }
    };
    while bytes.len() < header_end + 4 + content_length {
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 || bytes.len().checked_add(read)? > MAX_REQUEST_BYTES {
            return None;
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    let headers = String::from_utf8(bytes[..header_end].to_vec()).ok()?;
    let target = headers
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .to_owned();
    let body =
        String::from_utf8(bytes[header_end + 4..header_end + 4 + content_length].to_vec()).ok()?;
    Some(ReceivedRequest {
        target,
        headers,
        body,
    })
}

pub(crate) fn sign_csr(
    csr_pem: &str,
    not_before: i64,
    not_after: i64,
) -> Result<String, rcgen::Error> {
    let request = CertificateSigningRequestParams::from_pem(csr_pem)?;
    let issuer_key = KeyPair::generate()?;
    let mut issuer_params = CertificateParams::new(Vec::<String>::new())?;
    issuer_params
        .distinguished_name
        .push(DnType::CommonName, "MiGate test CA");
    issuer_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = Issuer::new(issuer_params, issuer_key);
    let mut request = request;
    request.params.not_before = OffsetDateTime::from_unix_timestamp(not_before)
        .map_err(|_| rcgen::Error::InvalidNameType)?;
    request.params.not_after = OffsetDateTime::from_unix_timestamp(not_after)
        .map_err(|_| rcgen::Error::InvalidNameType)?;
    request
        .signed_by(&issuer)
        .map(|certificate| certificate.pem())
}

trait HttpStream: Read + Write + Send {
    fn finish(&mut self) -> std::io::Result<()> {
        self.flush()
    }
}

impl HttpStream for TcpStream {}

impl HttpStream for rustls::StreamOwned<rustls::ServerConnection, TcpStream> {
    fn finish(&mut self) -> std::io::Result<()> {
        self.conn.send_close_notify();
        self.flush()
    }
}

fn http_stream(stream: TcpStream) -> Option<Box<dyn HttpStream>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut header = [0];
    if stream.peek(&mut header).ok()? == 0 {
        return None;
    }
    if header[0] == 0x16 {
        Some(Box::new(super::account_tls::accept(stream)))
    } else {
        Some(Box::new(stream))
    }
}

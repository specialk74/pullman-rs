//! Client HTTPS minimale verso `plan.muoversiatorino.it` (TLS 1.2 via mbedtls).

use alloc::{format, vec::Vec};
use core::ffi::CStr;

use embassy_net::{Stack, dns::DnsQueryType, tcp::TcpSocket};
use embassy_time::Duration;
use embedded_io_async::Write;
use mbedtls_rs::{Certificate, ClientSessionConfig, Session, SessionConfig, SessionError, TlsReference, X509};

use crate::timeutil;

pub const HOST: &str = "plan.muoversiatorino.it";
const HOST_C: &CStr = c"plan.muoversiatorino.it";
pub const GRAPHQL_PATH: &str = "/otp/routers/mato/index/graphql";
const MAX_RESPONSE: usize = 48 * 1024;

/// Radice della catena del server (Amazon Root CA 1, scade nel 2038).
const CA_PEM: &CStr = match CStr::from_bytes_with_nul(
    concat!(include_str!("certs/amazon_root_ca1.pem"), "\0").as_bytes(),
) {
    Ok(c) => c,
    Err(_) => panic!("certificato CA non valido"),
};

#[derive(Debug)]
pub enum HttpsError {
    Dns,
    Connect,
    Certificate,
    Tls(SessionError),
    TooLarge,
    BadResponse,
    Status(u16),
}

impl HttpsError {
    /// Messaggio breve per il display.
    pub fn short(&self) -> &'static str {
        match self {
            Self::Dns => "DNS non risponde",
            Self::Connect => "server non raggiungibile",
            Self::Certificate => "certificato non valido",
            // Connessione caduta o troppo lenta durante lo scambio (Wi-Fi debole): non è
            // un problema di TLS vero e proprio.
            Self::Tls(SessionError::Io(_)) => "rete instabile (timeout)",
            Self::Tls(_) => "errore TLS",
            Self::TooLarge => "risposta troppo grande",
            Self::BadResponse => "risposta non valida",
            Self::Status(_) => "errore del server",
        }
    }
}

impl From<SessionError> for HttpsError {
    fn from(e: SessionError) -> Self {
        Self::Tls(e)
    }
}

pub struct Response {
    pub status: u16,
    /// Ora del server (intestazione `Date`), Unix UTC.
    pub date: Option<i64>,
    pub body: Vec<u8>,
}

/// Esegue `POST GRAPHQL_PATH` con un corpo JSON.
pub async fn post_graphql(stack: Stack<'_>, tls: TlsReference<'_>, body: &str) -> Result<Response, HttpsError> {
    let ip = *stack
        .dns_query(HOST, DnsQueryType::A)
        .await
        .map_err(|_| HttpsError::Dns)?
        .first()
        .ok_or(HttpsError::Dns)?;

    let mut rx = alloc::vec![0u8; 4096];
    let mut tx = alloc::vec![0u8; 2048];
    let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
    socket.set_timeout(Some(Duration::from_secs(20)));
    socket.connect((ip, 443)).await.map_err(|_| HttpsError::Connect)?;

    let result = exchange(tls, &mut socket, body).await;
    socket.abort();
    let _ = socket.flush().await;
    let raw = result?;
    parse_response(raw)
}

async fn exchange(tls: TlsReference<'_>, socket: &mut TcpSocket<'_>, body: &str) -> Result<Vec<u8>, HttpsError> {
    let ca = Certificate::new(X509::PEM(CA_PEM)).map_err(|_| HttpsError::Certificate)?;
    let config = SessionConfig::Client(ClientSessionConfig {
        ca_chain: Some(ca),
        server_name: Some(HOST_C),
        ..ClientSessionConfig::new()
    });
    let mut session = Session::new(tls, socket, &config)?;

    // HTTP/1.0: niente "chunked", il server chiude la connessione a fine risposta.
    let head = format!(
        "POST {GRAPHQL_PATH} HTTP/1.0\r\nHost: {HOST}\r\nUser-Agent: pullman-rs/0.1\r\n\
         Accept: application/json\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    session.write_all(head.as_bytes()).await?;
    session.write_all(body.as_bytes()).await?;
    session.flush().await?;

    let mut data = Vec::with_capacity(8 * 1024);
    let mut chunk = [0u8; 1024];
    loop {
        match session.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                data.extend_from_slice(&chunk[..n]);
                if data.len() > MAX_RESPONSE {
                    return Err(HttpsError::TooLarge);
                }
                if is_complete(&data) {
                    break;
                }
            }
            // Alcuni server chiudono senza "close_notify": va bene se abbiamo tutto.
            Err(_) if is_complete(&data) => break,
            Err(e) => return Err(e.into()),
        }
    }
    let _ = session.close().await;
    Ok(data)
}

fn header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn is_complete(data: &[u8]) -> bool {
    let Some(end) = header_end(data) else { return false };
    let head = core::str::from_utf8(&data[..end]).unwrap_or("");
    match header_value(head, "content-length").and_then(|v| v.parse::<usize>().ok()) {
        Some(len) => data.len() >= end + len,
        None => false,
    }
}

fn parse_response(mut data: Vec<u8>) -> Result<Response, HttpsError> {
    let end = header_end(&data).ok_or(HttpsError::BadResponse)?;
    let head = core::str::from_utf8(&data[..end]).map_err(|_| HttpsError::BadResponse)?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(HttpsError::BadResponse)?;
    let date = header_value(head, "date").and_then(timeutil::parse_http_date);
    let content_length = header_value(head, "content-length").and_then(|v| v.parse::<usize>().ok());

    if status != 200 {
        return Err(HttpsError::Status(status));
    }
    let mut body = data.split_off(end);
    if let Some(len) = content_length {
        if body.len() < len {
            return Err(HttpsError::BadResponse);
        }
        body.truncate(len);
    }
    Ok(Response { status, date, body })
}

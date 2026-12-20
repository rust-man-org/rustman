//! WebSocket connections: frames in as [`WsEvent`]s, text out via [`WsHandle`].

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use reqwest::Url;
use reqwest::header::{CONNECTION, HeaderMap, HeaderName, HeaderValue, UPGRADE};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::{
    Error as WsError, Message as WsMessage, handshake::derive_accept_key,
};

use crate::client::{TlsOptions, try_build_client};

const EVENT_BUFFER: usize = 256;
const OUTGOING_BUFFER: usize = 64;
/// Text a received frame keeps in the event sent to the UI. The UI shows no
/// more than this, so a fast server can't pile megabytes of frames up in the
/// event channel.
const TEXT_PREVIEW_BYTES: usize = 4 * 1024;
/// Leading bytes a binary frame keeps for the UI's hex preview.
const BINARY_PREVIEW_BYTES: usize = 16;

/// Something that happened on an open socket.
#[derive(Debug, Clone)]
pub enum WsEvent {
    Connected,
    /// A text frame, cut to [`TEXT_PREVIEW_BYTES`] when `truncated` is true.
    Text {
        text: String,
        truncated: bool,
    },
    /// A binary frame: its full length and the leading bytes for the preview.
    Binary {
        len: usize,
        head: Vec<u8>,
    },
    Disconnected,
}

/// The sending half of an open socket. Dropping it closes the socket.
pub struct WsHandle {
    sender: mpsc::Sender<String>,
}

impl WsHandle {
    /// Queues a text frame. After the socket closes this is a no-op: the
    /// close itself already arrives as [`WsEvent::Disconnected`].
    pub async fn send_text(&self, msg: String) {
        let _ = self.sender.send(msg).await;
    }
}

/// Opens a socket to `url`, returning its sender and its event stream. Uses
/// the same TLS settings, environment proxies and timeout as HTTP requests;
/// WebSocket always runs over HTTP/1.1 for the upgrade handshake.
pub async fn connect(
    url: String,
    tls: TlsOptions,
    timeout: Duration,
) -> Result<(WsHandle, mpsc::Receiver<WsEvent>), String> {
    ensure_crypto_provider();

    let (http_url, key) = handshake_request(&url)?;
    let ws_tls = TlsOptions {
        http1_only: true,
        ..tls
    };
    let client = tokio::task::spawn_blocking(move || try_build_client(ws_tls))
        .await
        .map_err(|e| format!("Couldn't set up the WebSocket client: {e}"))?
        .map_err(|e| format!("Couldn't set up the WebSocket client: {e}"))?;
    let upgraded = match tokio::time::timeout(timeout, async {
        let response = client
            .get(http_url)
            .headers(handshake_headers(&key)?)
            .send()
            .await
            .map_err(|e| format!("Couldn't connect: {e}"))?;
        check_handshake(&response, &key)?;
        response
            .upgrade()
            .await
            .map_err(|e| format!("Couldn't take over the connection: {e}"))
    })
    .await
    {
        Ok(result) => result?,
        Err(_) => {
            return Err(format!(
                "Timed out after {:.1}s connecting to {url}",
                timeout.as_secs_f32()
            ));
        }
    };

    let stream = WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await;
    let (write, read) = stream.split();
    let (events, event_rx) = mpsc::channel(EVENT_BUFFER);
    let (sender, outgoing) = mpsc::channel::<String>(OUTGOING_BUFFER);

    let reader = tokio::spawn(forward_frames(read, events.clone()));
    tokio::spawn(send_frames(write, outgoing, events, reader));

    Ok((WsHandle { sender }, event_rx))
}

/// The HTTP URL for the upgrade request and the random key the server must
/// echo back.
fn handshake_request(url: &str) -> Result<(Url, String), String> {
    let mut http_url = Url::parse(url).map_err(|e| format!("Invalid WebSocket URL: {e}"))?;
    match http_url.scheme() {
        "ws" => {
            http_url
                .set_scheme("http")
                .map_err(|()| "invalid WebSocket URL".to_owned())?;
        }
        "wss" => {
            http_url
                .set_scheme("https")
                .map_err(|()| "invalid WebSocket URL".to_owned())?;
        }
        scheme => {
            return Err(format!(
                "WebSocket URLs must start with ws:// or wss://, not {scheme}://"
            ));
        }
    }
    http_url.set_fragment(None);
    let key = general_purpose::STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
    Ok((http_url, key))
}

fn handshake_headers(key: &str) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(
        HeaderName::from_static("sec-websocket-version"),
        HeaderValue::from_static("13"),
    );
    headers.insert(
        HeaderName::from_static("sec-websocket-key"),
        HeaderValue::from_str(key).map_err(|e| format!("Invalid WebSocket key: {e}"))?,
    );
    Ok(headers)
}

/// Checks the 101 response the way RFC 6455 asks a client to before taking
/// over the connection.
fn check_handshake(response: &reqwest::Response, key: &str) -> Result<(), String> {
    if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS {
        return Err(format!(
            "Server answered {} instead of 101 Switching Protocols",
            response.status()
        ));
    }
    let headers = response.headers();
    let upgrade_ok = headers
        .get("upgrade")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if !upgrade_ok {
        return Err("Server's handshake has no `Upgrade: websocket` header".to_owned());
    }
    let connection_ok = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        });
    if !connection_ok {
        return Err("Server's handshake has no `Connection: Upgrade` header".to_owned());
    }
    let expected = derive_accept_key(key.as_bytes());
    let accept_ok = headers
        .get("sec-websocket-accept")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == expected);
    if !accept_ok {
        return Err("Server's handshake answered with the wrong Sec-WebSocket-Accept".to_owned());
    }
    if headers.contains_key("sec-websocket-extensions") {
        return Err("Server sent a WebSocket extension that wasn't requested".to_owned());
    }
    if headers.contains_key("sec-websocket-protocol") {
        return Err("Server sent a WebSocket subprotocol that wasn't requested".to_owned());
    }
    Ok(())
}

/// Sends the queued text until the handle is dropped, then closes the
/// socket with a Close frame and stops reading it, so the connection doesn't
/// linger until the server next speaks.
async fn send_frames(
    mut write: impl Sink<WsMessage, Error = WsError> + Unpin,
    mut outgoing: mpsc::Receiver<String>,
    events: mpsc::Sender<WsEvent>,
    reader: JoinHandle<()>,
) {
    while let Some(text) = outgoing.recv().await {
        if write.send(WsMessage::Text(text.into())).await.is_err() {
            report_closed(&events).await;
            reader.abort();
            return;
        }
    }
    // A socket the server already dropped has nothing left to close.
    let _ = write.close().await;
    reader.abort();
}

/// Turns incoming frames into events until the socket closes or the
/// listener goes away.
async fn forward_frames(
    mut read: impl Stream<Item = Result<WsMessage, WsError>> + Unpin,
    events: mpsc::Sender<WsEvent>,
) {
    if events.send(WsEvent::Connected).await.is_err() {
        return;
    }
    while let Some(frame) = read.next().await {
        let event = match frame {
            Ok(WsMessage::Text(text)) => {
                let raw = text.as_str();
                if raw.len() <= TEXT_PREVIEW_BYTES {
                    WsEvent::Text {
                        text: raw.to_owned(),
                        truncated: false,
                    }
                } else {
                    WsEvent::Text {
                        text: rustman_core::text::head_capped(raw, TEXT_PREVIEW_BYTES).to_owned(),
                        truncated: true,
                    }
                }
            }
            Ok(WsMessage::Binary(data)) => WsEvent::Binary {
                len: data.len(),
                head: data[..data.len().min(BINARY_PREVIEW_BYTES)].to_vec(),
            },
            Ok(WsMessage::Close(_)) | Err(_) => break,
            Ok(_) => continue,
        };
        if events.send(event).await.is_err() {
            return;
        }
    }
    report_closed(&events).await;
}

/// A listener that already hung up has nothing left to be told.
async fn report_closed(events: &mpsc::Sender<WsEvent>) {
    let _ = events.send(WsEvent::Disconnected).await;
}

/// rustls needs a process-wide crypto provider before the first handshake.
/// aws-lc is the only one linked in; installing fails only when one is
/// already in place, which is just as good.
fn ensure_crypto_provider() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

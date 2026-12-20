//! WebSocket sessions against a local server.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustman_http::TlsOptions;
use rustman_http::websocket::{WsEvent, connect};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

const PATIENCE: Duration = Duration::from_secs(10);

async fn server() -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    (url, listener)
}

/// A server that answers any request with `response` and closes.
async fn raw_server(response: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    let (url, listener) = server().await;
    let handle = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        let _ = stream.write_all(response.as_bytes()).await;
    });
    (url, handle)
}

#[tokio::test]
async fn binary_frames_arrive_with_their_bytes() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        socket
            .send(Message::Binary(vec![0, 159, 146, 150].into()))
            .await
            .unwrap();
        socket.send(Message::Text("after".into())).await.unwrap();
        socket
    });

    let (_handle, mut events) = connect(url, TlsOptions::default(), PATIENCE).await.unwrap();

    let mut received = Vec::new();
    while received.len() < 3 {
        received.push(timeout(PATIENCE, events.recv()).await.unwrap().unwrap());
    }
    assert!(matches!(received[0], WsEvent::Connected));
    assert!(
        matches!(&received[1], WsEvent::Binary { len: 4, head } if head == &[0, 159, 146, 150])
    );
    assert!(matches!(
        &received[2],
        WsEvent::Text { text, truncated: false } if text == "after"
    ));
    drop(server.await.unwrap());
}

#[tokio::test]
async fn long_frames_are_cut_to_their_preview() {
    let (url, listener) = server().await;
    let long_text = "é".repeat(5_000);
    let long_text_for_server = long_text.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        socket
            .send(Message::Text(long_text_for_server.into()))
            .await
            .unwrap();
        socket
            .send(Message::Binary(vec![7; 100].into()))
            .await
            .unwrap();
        socket
    });

    let (_handle, mut events) = connect(url, TlsOptions::default(), PATIENCE).await.unwrap();

    let mut received = Vec::new();
    while received.len() < 3 {
        received.push(timeout(PATIENCE, events.recv()).await.unwrap().unwrap());
    }
    match &received[1] {
        WsEvent::Text { text, truncated } => {
            assert!(*truncated);
            assert!(text.len() <= 4 * 1024);
            assert!(text.len() > 4 * 1022, "{}", text.len());
            assert!(text.starts_with('é'));
            assert!(!text.contains('\u{fffd}'));
        }
        other => panic!("expected text, got {other:?}"),
    }
    match &received[2] {
        WsEvent::Binary { len, head } => {
            assert_eq!(*len, 100);
            assert_eq!(head, &vec![7; 16][..]);
        }
        other => panic!("expected binary, got {other:?}"),
    }
    drop(server.await.unwrap());
}

#[tokio::test]
async fn a_bad_handshake_is_refused() {
    let (url, server) = raw_server(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: wrong\r\n\r\n",
    )
    .await;
    let err = connect(url, TlsOptions::default(), PATIENCE)
        .await
        .err()
        .unwrap();
    assert!(err.contains("Sec-WebSocket-Accept"), "{err}");
    server.await.unwrap();

    let (url, server) =
        raw_server("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    let err = connect(url, TlsOptions::default(), PATIENCE)
        .await
        .err()
        .unwrap();
    assert!(err.contains("101"), "{err}");
    server.await.unwrap();
}

#[tokio::test]
async fn connecting_times_out_when_the_server_never_answers() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    let started = std::time::Instant::now();
    let err = timeout(
        PATIENCE,
        connect(url, TlsOptions::default(), Duration::from_millis(100)),
    )
    .await
    .unwrap()
    .err()
    .unwrap();
    assert!(err.contains("Timed out"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
    server.abort();
}

#[tokio::test]
async fn non_websocket_schemes_are_refused() {
    let err = connect(
        "http://127.0.0.1:1/".into(),
        TlsOptions::default(),
        PATIENCE,
    )
    .await
    .err()
    .unwrap();
    assert!(err.contains("ws:// or wss://"), "{err}");
}

#[tokio::test]
async fn dropping_the_handle_sends_a_close_frame_and_ends_the_connection() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let first = timeout(PATIENCE, socket.next()).await.unwrap();
        let after = timeout(PATIENCE, socket.next()).await.unwrap();
        (first, after)
    });

    let (handle, events) = connect(url, TlsOptions::default(), PATIENCE).await.unwrap();
    drop((handle, events));

    let (first, after) = server.await.unwrap();
    assert!(matches!(first, Some(Ok(Message::Close(_)))), "{first:?}");
    assert!(
        !matches!(after, Some(Ok(Message::Text(_) | Message::Binary(_)))),
        "{after:?}"
    );
}

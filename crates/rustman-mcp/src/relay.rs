//! The stdio end of a session: what an MCP client launches. It relays between
//! its standard streams and the running app, and never starts, owns or ends
//! the app.

use crate::Pair;
use std::io::{self, BufRead, Read, Write};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

/// Relays until either side disconnects.
pub fn relay() -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> io::Result<()> {
    let pair = std::env::var("RUSTMAN_MCP_PAIR")
        .ok()
        .as_deref()
        .and_then(Pair::parse)
        .ok_or_else(|| io::Error::other("Start pairing in Rustman and set RUSTMAN_MCP_PAIR"))?;
    // A detached reader lets a disconnected desktop end the helper even if
    // its host is still holding stdin open.
    let (send, mut frames) = tokio::sync::mpsc::channel(2);
    std::thread::Builder::new()
        .name("stdio".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            loop {
                let mut line = Vec::new();
                let Ok(1..=65536) = input.by_ref().take(65537).read_until(b'\n', &mut line) else {
                    break;
                };
                if !line.ends_with(b"\n") || send.blocking_send(line).is_err() {
                    break;
                }
            }
        })?;
    let first = timeout(Duration::from_secs(30), frames.recv())
        .await?
        .ok_or(io::ErrorKind::UnexpectedEof)?;
    let init: serde_json::Value = serde_json::from_slice(&first)?;
    if init["jsonrpc"] != "2.0" || init["method"] != "initialize" || init["id"].is_null() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let stream = pair.connect().await?;
    let (mut reader, mut writer) = tokio::io::split(stream);
    writer.write_all(&first).await?;
    let mut buf = [0; 8192];
    let mut stdout = io::stdout().lock();
    loop {
        tokio::select! {
            line = frames.recv() => match line {
                Some(line) => writer.write_all(&line).await?,
                None => return Ok(()),
            },
            read = reader.read(&mut buf) => {
                let n = read?;
                if n == 0 { return Ok(()); }
                stdout.write_all(&buf[..n])?;
                stdout.flush()?;
            }
        }
    }
}

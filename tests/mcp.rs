//! `rustman mcp`, the process an MCP client launches.
use rustman_mcp::Pair;
use std::io::{BufRead, Write};
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
async fn relay_requires_initialize_and_exits_when_desktop_disconnects() {
    let pair = Pair::fresh();
    let listener = pair.listen().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rustman"))
        .arg("mcp")
        .env("RUSTMAN_MCP_PAIR", pair.code())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let init = r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#;
    writeln!(stdin, "{init}").unwrap();
    let mut socket = BufReader::new(
        tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap(),
    );
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim(), init);
    socket.write_all(b"{}\n").await.unwrap();
    let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    line.clear();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line, "{}\n");
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string(format!("/proc/{}/status", child.id())) {
        eprintln!("{:?}", status.lines().find(|s| s.starts_with("VmRSS")));
    }
    drop(socket);
    assert!(child.wait().unwrap().success());
}

#[test]
fn without_a_pairing_code_it_says_what_to_do_and_opens_no_window() {
    let output = Command::new(env!("CARGO_BIN_EXE_rustman"))
        .arg("mcp")
        .env_remove("RUSTMAN_MCP_PAIR")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty(), "stdout carries only the protocol");
    assert!(String::from_utf8_lossy(&output.stderr).contains("RUSTMAN_MCP_PAIR"));
}

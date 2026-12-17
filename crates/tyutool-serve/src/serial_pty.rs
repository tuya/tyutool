//! Linux kernel PTY + real loopback WebSocket. Missing /dev/pts is a test failure.
use anyhow::{ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use nix::fcntl::{fcntl, FcntlArg, OFlag};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{Read, Write};
use std::time::Duration;
use tokio::io::{unix::AsyncFd, Interest};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send(ws: &mut Client, value: Value) -> Result<()> {
    ws.send(value.to_string().into()).await?;
    Ok(())
}

async fn receive(ws: &mut Client, kind: &str) -> Result<Value> {
    let msg = ws.next().await.context("WebSocket closed")??;
    let value: Value = serde_json::from_str(msg.to_text()?)?;
    ensure!(value["type"] == kind, "expected {kind}, got {value}");
    Ok(value)
}

async fn open(ws: &mut Client, port: &std::path::Path) -> Result<()> {
    send(
        ws,
        json!({"type":"serial_debug_open","cfg":{
            "port":port,"baudRate":115200,"dataBits":"eight","parity":"none","stopBits":"one"
        }}),
    )
    .await?;
    receive(ws, "serial_debug_opened").await?;
    Ok(())
}

// A serial read can split a write across several chunks and WebSocket batches.
async fn device_output(ws: &mut Client, master: &AsyncFd<File>, bytes: &[u8]) -> Result<()> {
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let n = master
            .async_io(Interest::WRITABLE, |mut file| file.write(remaining))
            .await?;
        ensure!(n > 0, "short PTY write");
        remaining = &remaining[n..];
    }
    let mut received = Vec::new();
    while received.len() < bytes.len() {
        let batch = receive(ws, "serial_debug_chunk_batch").await?;
        for chunk in batch["chunks"].as_array().context("missing chunks")? {
            ensure!(chunk["direction"] == "rx");
            received.extend(serde_json::from_value::<Vec<u8>>(chunk["bytes"].clone())?);
        }
    }
    ensure!(received == bytes, "device output mismatch");
    Ok(())
}

async fn round_trip() -> Result<()> {
    let pair = nix::pty::openpty(None, None)?;
    let port = nix::unistd::ttyname(&pair.slave)?;
    drop(pair.slave);
    fcntl(&pair.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
    // SAFETY: File takes sole ownership of the open master and is never
    // replaced or closed while registered. I/O only borrows it.
    let master = unsafe { AsyncFd::register(File::from(pair.master)) }?;
    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (_events, receiver) = tokio::sync::broadcast::channel(1);
    let handler = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        super::handle_connection_in(stream, receiver, dir.path()).await;
        Ok::<_, std::io::Error>(())
    });
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{address}")).await?;
    open(&mut ws, &port).await?;

    let tx = [0x55_u8, 0xaa, 0, 255, 13, 10];
    send(
        &mut ws,
        json!({"type":"serial_debug_send","request_id":"write","bytes":tx}),
    )
    .await?;
    let echo = receive(&mut ws, "serial_debug_chunk").await?;
    ensure!(echo["chunk"]["direction"] == "tx" && echo["chunk"]["bytes"] == json!(tx));
    ensure!(receive(&mut ws, "serial_debug_sent").await?["request_id"] == "write");
    let mut wire = [0; 64];
    let mut len = 0;
    while len < tx.len() {
        let n = master
            .async_io(Interest::READABLE, |mut file| file.read(&mut wire[len..]))
            .await?;
        ensure!(n > 0, "PTY closed during send");
        len += n;
    }
    ensure!(wire[..len] == tx, "PTY did not receive the exact command");

    device_output(&mut ws, &master, b"ready\r\npartial").await?;
    send(&mut ws, json!({"type":"serial_debug_close"})).await?;
    receive(&mut ws, "serial_debug_closed").await?;
    send(
        &mut ws,
        json!({"type":"serial_debug_session_read_page","start":0,"limit":10,"request_id":"page"}),
    )
    .await?;
    let page = receive(&mut ws, "serial_debug_session_page").await?;
    ensure!(page["request_id"] == "page");
    let lines = page["page"]["items"]
        .as_array()
        .context("missing history")?;
    ensure!(
        lines.len() == 3 && lines[1]["text"] == "ready" && lines[2]["text"] == "partial",
        "unexpected history: {page}"
    );

    send(
        &mut ws,
        json!({"type":"serial_debug_send","request_id":"late","bytes":[1]}),
    )
    .await?;
    ensure!(receive(&mut ws, "error").await?["request_id"] == "late");
    open(&mut ws, &port).await?;
    device_output(&mut ws, &master, b"reopened\n").await?;
    ws.close(None).await?;
    handler.await??;
    Ok(())
}

#[tokio::test]
async fn websocket_serial_round_trip() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), round_trip()).await?
}

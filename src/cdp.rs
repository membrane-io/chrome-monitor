//! A minimal client for the Chrome DevTools Protocol (CDP) of a local Chrome.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// A page target, as `/json/list` returns it.
#[derive(Clone, Debug, Deserialize)]
pub struct Page {
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub url: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub ws_url: Option<String>,
}

/// Return the page targets of the Chrome on `port`. Workers and service workers are not pages.
pub fn pages(port: u16) -> Result<Vec<Page>, String> {
    let body = http_get(port, "/json/list")?;
    let targets: Vec<Page> = serde_json::from_slice(&body).map_err(|error| format!("Bad /json/list: {error}"))?;
    Ok(targets.into_iter().filter(|target| target.kind == "page").collect())
}

/// Send one GET request to the local CDP HTTP server. The server keeps the connection open after
/// the response, so the function reads the number of bytes in `Content-Length`.
fn http_get(port: u16, path: &str) -> Result<Vec<u8>, String> {
    let timeout = Duration::from_secs(1);
    let address = ([127, 0, 0, 1], port).into();
    let fail = |error: std::io::Error| format!("CDP port {port}: {error}");
    let mut stream = TcpStream::connect_timeout(&address, timeout).map_err(fail)?;
    stream.set_read_timeout(Some(timeout)).map_err(fail)?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").map_err(fail)?;

    let mut response = Vec::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        if let Some(split) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&response[..split]).into_owned();
            if !head.starts_with("HTTP/1.1 200") {
                return Err(format!("CDP port {port}: {}", head.lines().next().unwrap_or_default()));
            }
            let length: usize = head
                .lines()
                .find_map(|line| line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("content-length")))
                .and_then(|(_, value)| value.trim().parse().ok())
                .ok_or_else(|| format!("CDP port {port}: the response has no Content-Length"))?;
            let body_start = split + 4;
            if response.len() >= body_start + length {
                return Ok(response[body_start..body_start + length].to_vec());
            }
        }
        let count = stream.read(&mut buffer).map_err(fail)?;
        if count == 0 {
            return Err(format!("CDP port {port}: the connection closed before the end of the response"));
        }
        response.extend_from_slice(&buffer[..count]);
    }
}

const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(100);

/// Settings for [`screencast`].
pub struct ScreencastSize {
    pub max_width: u32,
    pub max_height: u32,
}

/// Connect to the page, send one screenshot, and then send each screencast frame to `on_frame`,
/// until `stop` is true or the connection fails. Chrome sends a screencast frame only when the page
/// changes, so the screenshot gives the first image of a page that does not change.
pub fn screencast(
    ws_url: &str,
    size: ScreencastSize,
    stop: &Arc<AtomicBool>,
    mut on_frame: impl FnMut(egui::ColorImage),
) -> Result<(), String> {
    let mut socket = connect(ws_url)?;
    let socket = &mut socket;

    const SCREENSHOT_ID: u64 = 1;
    send(socket, SCREENSHOT_ID, "Page.captureScreenshot", json!({ "format": "jpeg", "quality": 70 }))?;
    send(
        socket,
        2,
        "Page.startScreencast",
        json!({ "format": "jpeg", "quality": 60, "maxWidth": size.max_width, "maxHeight": size.max_height }),
    )?;
    let mut next_id = 3;
    let mut last_ack = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        let Some(message) = read(socket)? else { continue };
        let data = if message["id"] == SCREENSHOT_ID {
            message["result"]["data"].as_str()
        } else if message["method"] == "Page.screencastFrame" {
            // Chrome sends the next frame only after the client acknowledges this one. The wait
            // before the acknowledgment limits the decode work to 10 frames each second.
            std::thread::sleep(MIN_FRAME_INTERVAL.saturating_sub(last_ack.elapsed()));
            last_ack = Instant::now();
            let session_id = message["params"]["sessionId"].clone();
            send(socket, next_id, "Page.screencastFrameAck", json!({ "sessionId": session_id }))?;
            next_id += 1;
            message["params"]["data"].as_str()
        } else {
            None
        };
        if let Some(data) = data {
            on_frame(decode_jpeg(data)?);
        }
    }

    // Chrome stops the screencast when the connection closes. The explicit stop is for a clean log.
    let _ = send(socket, next_id, "Page.stopScreencast", json!({}));
    let _ = socket.close(None);
    Ok(())
}

/// Connect to a CDP WebSocket. The read timeout of 200 ms lets the caller read its stop flag
/// while Chrome sends no message.
fn connect(ws_url: &str) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, String> {
    let (socket, _) = tungstenite::connect(ws_url).map_err(|error| format!("Could not connect to {ws_url}: {error}"))?;
    let MaybeTlsStream::Plain(stream) = socket.get_ref() else {
        return Err(format!("{ws_url} is not a plain WebSocket URL"));
    };
    stream.set_read_timeout(Some(Duration::from_millis(200))).map_err(|error| error.to_string())?;
    Ok(socket)
}

/// Read the next message. `Ok(None)` means that no message arrived before the read timeout.
fn read(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>) -> Result<Option<Value>, String> {
    let text = match socket.read() {
        Ok(Message::Text(text)) => text,
        Ok(Message::Close(_)) => return Err("Chrome closed the CDP connection".to_owned()),
        Ok(_) => return Ok(None),
        Err(tungstenite::Error::Io(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
        Err(error) => return Err(format!("CDP connection failed: {error}")),
    };
    let message: Value = serde_json::from_str(&text).map_err(|error| format!("Bad CDP message: {error}"))?;
    if let Some(error) = message.get("error") {
        return Err(format!("CDP error: {error}"));
    }
    Ok(Some(message))
}

#[derive(Deserialize)]
struct Version {
    #[serde(rename = "webSocketDebuggerUrl")]
    ws_url: String,
}

/// Connect to the browser on `port`, and call `on_attach` each time a client attaches to a page
/// that had no client, until `stop` is true or the connection fails. This connection does not
/// attach to a page.
pub fn watch_attaches(port: u16, stop: &Arc<AtomicBool>, mut on_attach: impl FnMut()) -> Result<(), String> {
    let body = http_get(port, "/json/version")?;
    let version: Version = serde_json::from_slice(&body).map_err(|error| format!("Bad /json/version: {error}"))?;
    let mut socket = connect(&version.ws_url)?;
    // Chrome sends `Target.targetCreated` for each target that exists, and then
    // `Target.targetInfoChanged` when a value changes, for example `attached`.
    send(&mut socket, 1, "Target.setDiscoverTargets", json!({ "discover": true }))?;
    let mut attached: HashMap<String, bool> = HashMap::new();
    while !stop.load(Ordering::Relaxed) {
        let Some(message) = read(&mut socket)? else { continue };
        let info = &message["params"]["targetInfo"];
        let (Some(id), Some(now)) = (info["targetId"].as_str(), info["attached"].as_bool()) else { continue };
        if info["type"] != "page" {
            continue;
        }
        match message["method"].as_str() {
            Some("Target.targetCreated") => {
                attached.insert(id.to_owned(), now);
            }
            Some("Target.targetInfoChanged") => {
                let before = attached.insert(id.to_owned(), now).unwrap_or(false);
                if now && !before {
                    on_attach();
                }
            }
            _ => {}
        }
    }
    let _ = socket.close(None);
    Ok(())
}

fn send(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, id: u64, method: &str, params: Value) -> Result<(), String> {
    let text = json!({ "id": id, "method": method, "params": params }).to_string();
    socket.send(Message::text(text)).map_err(|error| format!("Could not send {method}: {error}"))
}

fn decode_jpeg(data: &str) -> Result<egui::ColorImage, String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|error| format!("Bad frame data: {error}"))?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .map_err(|error| format!("Bad JPEG frame: {error}"))?
        .to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()))
}

//! `win81dm-nmh.exe` — Chrome Native Messaging Host bridge for Win81DM (Windows 8.1).
//!
//! Uses console subsystem (`SUBSYSTEM:CONSOLE,6.03`) so Chrome's length-prefixed JSON
//! stdio pipes operate reliably on Windows 8.1, then forwards requests to the running
//! `Win81DM.exe` over a token-authenticated localhost TCP socket.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use win81dm_core::ipc::{
    BrowserRequest, IpcEndpoint, IpcEnvelope, IpcResponse, MAX_NATIVE_MESSAGE_BYTES,
};
use win81dm_core::os_guard;

fn read_native_message<R: Read>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let msg_len = u32::from_le_bytes(len_buf) as usize;
    if msg_len == 0 || msg_len > MAX_NATIVE_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid native message size: {}", msg_len),
        ));
    }
    let mut buf = vec![0u8; msg_len];
    reader.read_exact(&mut buf)?;
    Ok(Some(buf))
}

fn write_native_message<W: Write>(writer: &mut W, resp: &IpcResponse) -> io::Result<()> {
    let bytes = serde_json::to_vec(resp)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let len = (bytes.len() as u32).to_le_bytes();
    writer.write_all(&len)?;
    writer.write_all(&bytes)?;
    writer.flush()
}

fn forward_to_app(req: BrowserRequest) -> IpcResponse {
    let ep = match IpcEndpoint::load() {
        Ok(e) => e,
        Err(msg) => return IpcResponse::err(msg),
    };
    let addr = format!("127.0.0.1:{}", ep.port);
    let sock_addr = match addr.parse() {
        Ok(a) => a,
        Err(e) => return IpcResponse::err(format!("Bad IPC address: {}", e)),
    };
    let mut stream = match TcpStream::connect_timeout(&sock_addr, Duration::from_secs(2)) {
        Ok(s) => s,
        Err(_) => return IpcResponse::err("Win81DM is not running. Please start Win81DM.exe."),
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let env = IpcEnvelope {
        token: ep.token,
        request: req,
    };
    let mut payload = match serde_json::to_string(&env) {
        Ok(s) => s,
        Err(e) => return IpcResponse::err(format!("Serialize error: {}", e)),
    };
    payload.push('\n');
    if stream.write_all(payload.as_bytes()).is_err() || stream.flush().is_err() {
        return IpcResponse::err("Failed to send message to Win81DM.");
    }

    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return IpcResponse::err("Win81DM closed connection without responding.");
    }
    serde_json::from_str::<IpcResponse>(&line)
        .unwrap_or_else(|e| IpcResponse::err(format!("Invalid response from Win81DM: {}", e)))
}

fn main() {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();

    // Enforce Windows 8.1-only policy over Native Messaging protocol
    #[cfg(windows)]
    match os_guard::detect_os_version() {
        Ok(ver) if ver.is_windows_8_1() => {}
        Ok(ver) => {
            let _ = write_native_message(
                &mut stdout,
                &IpcResponse::err(format!(
                    "Win81DM runs exclusively on Windows 8.1 (detected {}).",
                    ver.friendly_name()
                )),
            );
            std::process::exit(1);
        }
        Err(err) => {
            let _ = write_native_message(&mut stdout, &IpcResponse::err(err));
            std::process::exit(1);
        }
    }

    let _ = os_guard::REQUIRED_MAJOR;

    while let Ok(Some(raw)) = read_native_message(&mut stdin) {
        let resp = match serde_json::from_slice::<BrowserRequest>(&raw) {
            Ok(req) => forward_to_app(req),
            Err(e) => IpcResponse::err(format!("Malformed browser message: {}", e)),
        };
        if write_native_message(&mut stdout, &resp).is_err() {
            break;
        }
    }
}

//! Asks GlazeWM for the order of its windows: workspace by workspace, as they
//! are tiled. YASB lists the icons on its workspace buttons the same way.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// lParam: a leaked `Box<Vec<isize>>` of windows that the receiver must reclaim.
pub const WM_ORDER: u32 = WM_APP + 21;

const PORT: u16 = 6123;
const TIMEOUT: Duration = Duration::from_millis(500);

/// Sends `WM_ORDER` to `ui` if GlazeWM is running. Uses its own thread, so
/// that the switcher never waits for the answer.
pub fn request_order(ui: HWND) {
    let ui = ui.0 as isize;
    std::thread::spawn(move || {
        let Ok(reply) = query("query monitors") else { return };
        let order = Box::into_raw(Box::new(handles(&reply)));
        unsafe {
            if PostMessageW(Some(HWND(ui as _)), WM_ORDER, WPARAM(0), LPARAM(order as isize)).is_err() {
                drop(Box::from_raw(order));
            }
        }
    });
}

/// Every window handle in the reply, in order. Quotes inside a title are
/// escaped, so a title can never look like a handle.
fn handles(json: &str) -> Vec<isize> {
    let number = |rest: &str| {
        let rest = rest.trim_start();
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        rest[..end].parse().ok()
    };
    json.split("\"handle\":").skip(1).filter_map(number).collect()
}

/// Sends one message over a WebSocket and returns the first text reply.
fn query(message: &str) -> Result<String> {
    let mut stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], PORT)), TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    // The key only guards against confused proxies, so it can be constant.
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: localhost:{PORT}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: d2ludGFid2ludGFid2ludA==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
        if head.len() > 4096 {
            return Err(ErrorKind::InvalidData.into());
        }
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        return Err(Error::new(ErrorKind::ConnectionRefused, "not a WebSocket"));
    }

    // One final text frame. Clients must mask theirs, but zeros are allowed.
    let mut frame = vec![0x81, 0x80 | message.len() as u8, 0, 0, 0, 0];
    frame.extend(message.as_bytes());
    stream.write_all(&frame)?;

    let mut text = Vec::new();
    loop {
        let (last, opcode, payload) = read_frame(&mut stream)?;
        match opcode {
            0 | 1 => text.extend(payload),
            8 => return Err(ErrorKind::ConnectionAborted.into()),
            _ => continue, // A ping or pong.
        }
        if last {
            return String::from_utf8(text).map_err(|_| ErrorKind::InvalidData.into());
        }
    }
}

fn read_frame(stream: &mut impl Read) -> Result<(bool, u8, Vec<u8>)> {
    let mut head = [0; 2];
    stream.read_exact(&mut head)?;
    let length = match head[1] & 0x7f {
        126 => {
            let mut long = [0; 2];
            stream.read_exact(&mut long)?;
            u16::from_be_bytes(long) as u64
        }
        127 => {
            let mut long = [0; 8];
            stream.read_exact(&mut long)?;
            u64::from_be_bytes(long)
        }
        short => short as u64,
    };
    if length > 16 << 20 {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut payload = vec![0; length as usize];
    stream.read_exact(&mut payload)?;
    Ok((head[0] & 0x80 != 0, head[0] & 0x0f, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_keep_their_order_and_ignore_titles() {
        let json = r#"{"children":[{"handle":30,"title":"\"handle\":99"},{"children":[{"handle": 10}]},{"handle":20}]}"#;
        assert_eq!(handles(json), [30, 10, 20]);
    }

    #[test]
    fn reads_short_and_long_frames() {
        assert_eq!(read_frame(&mut &b"\x81\x02hi"[..]).unwrap(), (true, 1, b"hi".to_vec()));
        let mut long = vec![0x01, 126, 1, 0];
        long.extend([7; 256]);
        assert_eq!(read_frame(&mut &long[..]).unwrap(), (false, 1, vec![7; 256]));
    }
}

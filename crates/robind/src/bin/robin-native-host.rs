//! robin-native-host: Chrome native messaging host for Robin's browser extension.
//!
//! Chrome starts one copy per extension connection (`chrome.runtime.connectNative("com.robin.native")`) and talks to
//! it over stdin/stdout: a 4-byte little-endian length followed by that many bytes of UTF-8 JSON.
//! This host relays every message, unchanged, to Robin.app over a Unix socket as one JSON object per line, and
//! relays each line from the app back to Chrome as a frame. It keeps no state and logs nothing about the content.
//!
//! Socket: `~/Library/Application Support/Robin/browser.sock` (the app creates it, mode 0600). `ROBIN_BROWSER_SOCK`
//! overrides the path. While the app is not running the host retries every second and drops what it cannot deliver.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Chrome refuses a message from a host larger than 1 MiB.
const MAX_TO_CHROME: usize = 1024 * 1024;
/// Largest message accepted from Chrome. Chrome allows more. Robin's requests and answers are small.
const MAX_FROM_CHROME: usize = 8 * 1024 * 1024;
/// Largest line accepted from the app.
const MAX_LINE: usize = MAX_TO_CHROME;

/// Reads one native-messaging frame. `Ok(None)` on a clean end of input before a frame starts.
fn read_frame<R: Read>(r: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut head = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut head[got..])?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated length"))
            };
        }
        got += n;
    }
    let len = u32::from_le_bytes(head) as usize;
    if len > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

/// Writes one native-messaging frame (4-byte little-endian length, then the bytes).
fn write_frame<W: Write>(w: &mut W, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_TO_CHROME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large for Chrome"));
    }
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// A frame from Chrome becomes one line for the app: it must be a JSON object, and is re-serialised compactly so it
/// holds no raw newline.
fn frame_to_line(payload: &[u8]) -> Result<Vec<u8>, String> {
    let v: serde_json::Value = serde_json::from_slice(payload).map_err(|_| "not JSON".to_string())?;
    if !v.is_object() {
        return Err("not a JSON object".into());
    }
    let mut out = serde_json::to_vec(&v).map_err(|_| "cannot encode".to_string())?;
    out.push(b'\n');
    Ok(out)
}

/// A line from the app becomes a frame for Chrome: it must be a JSON object.
fn line_to_frame(line: &[u8]) -> Result<Vec<u8>, String> {
    let trimmed = line.strip_suffix(b"\n").unwrap_or(line);
    let v: serde_json::Value = serde_json::from_slice(trimmed).map_err(|_| "not JSON".to_string())?;
    if !v.is_object() {
        return Err("not a JSON object".into());
    }
    serde_json::to_vec(&v).map_err(|_| "cannot encode".to_string())
}

fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("ROBIN_BROWSER_SOCK") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("Library/Application Support/Robin/browser.sock")
}

type Writer = Arc<Mutex<Option<UnixStream>>>;

/// Keeps a connection to the app. Each line the app sends goes to Chrome on `stdout`.
fn app_link(writer: Writer, stdout: Arc<Mutex<io::Stdout>>) {
    let path = socket_path();
    loop {
        if let Ok(s) = UnixStream::connect(&path) {
            if let Ok(w) = s.try_clone() {
                *writer.lock().unwrap() = Some(w);
            }
            read_app_lines(s, &stdout);
            *writer.lock().unwrap() = None;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn read_app_lines(s: UnixStream, stdout: &Arc<Mutex<io::Stdout>>) {
    let mut rd = BufReader::new(s);
    loop {
        match read_line_bounded(&mut rd, MAX_LINE) {
            Ok(Some(line)) => {
                if let Ok(frame) = line_to_frame(&line) {
                    let mut out = stdout.lock().unwrap();
                    if write_frame(&mut *out, &frame).is_err() {
                        std::process::exit(0); // Chrome went away
                    }
                }
            }
            _ => return,
        }
    }
}

/// Reads up to and including the next newline, failing if the line is longer than `max`. `Ok(None)` on end of input.
fn read_line_bounded<R: BufRead>(r: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "partial line"))
            };
        }
        match buf.iter().position(|b| *b == b'\n') {
            Some(i) => {
                if line.len() + i > max {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
                }
                line.extend_from_slice(&buf[..=i]);
                r.consume(i + 1);
                return Ok(Some(line));
            }
            None => {
                if line.len() + buf.len() > max {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
                }
                let n = buf.len();
                line.extend_from_slice(buf);
                r.consume(n);
            }
        }
    }
}

fn main() {
    let writer: Writer = Arc::new(Mutex::new(None));
    let stdout = Arc::new(Mutex::new(io::stdout()));
    {
        let w = writer.clone();
        let o = stdout.clone();
        thread::spawn(move || app_link(w, o));
    }
    let mut stdin = io::stdin().lock();
    // Ends when Chrome closes the pipe or sends garbage.
    while let Ok(Some(payload)) = read_frame(&mut stdin, MAX_FROM_CHROME) {
        let Ok(line) = frame_to_line(&payload) else { continue };
        let mut g = writer.lock().unwrap();
        if let Some(s) = g.as_mut() {
            if s.write_all(&line).is_err() {
                *g = None; // dropped: the app is gone, the link thread reconnects
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut v = (payload.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn frame_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, br#"{"id":"1","cmd":"tabs"}"#).unwrap();
        assert_eq!(&buf[..4], &[23, 0, 0, 0]);
        let got = read_frame(&mut Cursor::new(buf), MAX_FROM_CHROME).unwrap().unwrap();
        assert_eq!(got, br#"{"id":"1","cmd":"tabs"}"#);
    }

    #[test]
    fn length_is_little_endian() {
        let mut data = vec![0x01, 0x01, 0x00, 0x00];
        data.extend(std::iter::repeat_n(b'x', 257));
        let got = read_frame(&mut Cursor::new(data), 1024).unwrap().unwrap();
        assert_eq!(got.len(), 257);
    }

    #[test]
    fn clean_eof_is_none() {
        assert!(read_frame(&mut Cursor::new(Vec::new()), 100).unwrap().is_none());
    }

    #[test]
    fn truncated_header_or_body_is_an_error() {
        assert!(read_frame(&mut Cursor::new(vec![5, 0]), 100).is_err());
        let mut d = frame(b"{}");
        d.pop();
        assert!(read_frame(&mut Cursor::new(d), 100).is_err());
    }

    #[test]
    fn oversize_frame_is_refused_before_allocating() {
        let d = (u32::MAX).to_le_bytes().to_vec();
        assert!(read_frame(&mut Cursor::new(d), MAX_FROM_CHROME).is_err());
    }

    #[test]
    fn two_frames_in_a_row() {
        let mut d = frame(b"{\"a\":1}");
        d.extend(frame(b"{\"b\":2}"));
        let mut c = Cursor::new(d);
        assert_eq!(read_frame(&mut c, 100).unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(read_frame(&mut c, 100).unwrap().unwrap(), b"{\"b\":2}");
        assert!(read_frame(&mut c, 100).unwrap().is_none());
    }

    #[test]
    fn writing_more_than_chrome_accepts_fails() {
        let big = vec![b'a'; MAX_TO_CHROME + 1];
        let mut out = Vec::new();
        assert!(write_frame(&mut out, &big).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn frame_to_line_makes_one_compact_line() {
        let line = frame_to_line(b"{ \"id\": \"a\",\n \"text\": \"x\\ny\" }").unwrap();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(line.last(), Some(&b'\n'));
        let back: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(back["text"], "x\ny");
    }

    #[test]
    fn non_objects_and_garbage_are_refused() {
        assert!(frame_to_line(b"[1]").is_err());
        assert!(frame_to_line(b"nope").is_err());
        assert!(line_to_frame(b"\"s\"\n").is_err());
        assert!(line_to_frame(b"{").is_err());
    }

    #[test]
    fn line_to_frame_strips_newline() {
        assert_eq!(line_to_frame(b"{\"ok\":true}\n").unwrap(), b"{\"ok\":true}");
    }

    #[test]
    fn bounded_line_reader() {
        let mut c = Cursor::new(b"{\"a\":1}\n{\"b\":2}\n".to_vec());
        assert_eq!(read_line_bounded(&mut c, 64).unwrap().unwrap(), b"{\"a\":1}\n");
        assert_eq!(read_line_bounded(&mut c, 64).unwrap().unwrap(), b"{\"b\":2}\n");
        assert!(read_line_bounded(&mut c, 64).unwrap().is_none());
        let mut long = Cursor::new(vec![b'x'; 100]);
        assert!(read_line_bounded(&mut long, 10).is_err());
        let mut partial = Cursor::new(b"{\"a\"".to_vec());
        assert!(read_line_bounded(&mut partial, 64).is_err());
    }
}

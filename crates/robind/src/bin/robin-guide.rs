//! robin-guide: hands a demo guide to Robin (docs/GUIDES.md).
//!
//!   robin-guide run <file>    load the guide and ask "Run demo: <title>?" on a card (it runs only on the user's yes)
//!   robin-guide load <file>   load it as the latest guide ("Robin, run the demo guide" starts it)
//!
//! Talks to robind over `~/Library/Application Support/Robin/guide.sock` (mode 0600, same user only; robind checks
//! the peer's uid). `ROBIN_GUIDE_SOCK` overrides the path. Prints robind's answer: the guide id, title and step count,
//! or why it was refused. The guide text is checked by robind; nothing here runs it.
use robind::eprintln;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

const MAX_BYTES: u64 = 64 * 1024;

fn sock() -> PathBuf {
    if let Some(p) = std::env::var_os("ROBIN_GUIDE_SOCK").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Application Support/Robin/guide.sock")
}

fn run() -> Result<String, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (run, file) = match args.as_slice() {
        [c, f] if c == "run" => (true, f),
        [c, f] if c == "load" => (false, f),
        _ => return Err("usage: robin-guide run|load <guide.md|guide.json>".into()),
    };
    let meta = std::fs::metadata(file).map_err(|e| format!("{file}: {e}"))?;
    if meta.len() > MAX_BYTES {
        return Err(format!("{file}: larger than 64 KB"));
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let body = serde_json::to_vec(&serde_json::json!({"type": "guide", "text": text, "run": run})).map_err(|e| e.to_string())?;
    let path = sock();
    let mut s = UnixStream::connect(&path).map_err(|e| format!("Robin is not running ({}: {e})", path.display()))?;
    s.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    s.write_all(&(body.len() as u32).to_be_bytes()).and_then(|_| s.write_all(&body)).map_err(|e| e.to_string())?;
    let mut len = [0u8; 4];
    s.read_exact(&mut len).map_err(|e| format!("no answer from Robin: {e}"))?;
    let n = u32::from_be_bytes(len) as usize;
    if n > 1 << 20 {
        return Err("answer too large".into());
    }
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf).map_err(|e| format!("no answer from Robin: {e}"))?;
    let v: serde_json::Value = serde_json::from_slice(&buf).map_err(|e| e.to_string())?;
    match v["type"].as_str() {
        Some("guide_ok") => Ok(format!(
            "{} guide {} \u{201C}{}\u{201D}, {} steps",
            if run { "loaded, Robin asks to run" } else { "loaded" },
            v["id"].as_str().unwrap_or(""),
            v["title"].as_str().unwrap_or(""),
            v["steps"].as_u64().unwrap_or(0)
        )),
        _ => Err(format!("refused: {}", v["error"].as_str().unwrap_or("unknown error"))),
    }
}

fn main() {
    match run() {
        Ok(m) => println!("{m}"),
        Err(e) => {
            eprintln!("robin-guide: {e}");
            std::process::exit(1);
        }
    }
}

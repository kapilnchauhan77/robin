//! Length-prefixed JSON framing and typed messages (docs/PROTOCOL.md).
use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME: usize = 1 << 20;

pub fn encode_frame(payload: &[u8]) -> io::Result<Vec<u8>> {
    if payload.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
    }
    let mut v = Vec::with_capacity(4 + payload.len());
    v.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    v.extend_from_slice(payload);
    Ok(v)
}

/// Reads one frame. `Ok(None)` on clean EOF at a frame boundary.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, payload: &[u8]) -> io::Result<()> {
    let f = encode_frame(payload)?;
    w.write_all(&f).await?;
    w.flush().await
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Transcript {
    pub utterance: i64,
    pub text: String,
    #[serde(rename = "final", default)]
    pub is_final: bool,
    #[serde(default)]
    pub t_speech_end: Option<f64>,
    #[serde(default)]
    pub t_heard: f64,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Incoming {
    Hello {
        #[serde(default)]
        version: String,
        #[serde(default)]
        pid: i64,
    },
    Transcript(Transcript),
    FrontApp {
        #[serde(default)]
        name: String,
        #[serde(default)]
        bundle_id: Option<String>,
    },
    ActionResult {
        id: String,
        ok: bool,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        t_done: f64,
    },
    /// The screen for a `capture_screen` request (or the reason there is none).
    Screen(crate::look::Screen),
    /// The speaker started talking again (from audio energy), before any words are recognised. Lets the drawing
    /// wait for the rest of a sentence instead of sending half of it.
    Voice {
        #[serde(default)]
        t: f64,
    },
    /// The overlay drew the marks of `ink{id}`.
    InkShown {
        id: String,
        #[serde(default)]
        t_shown: f64,
        #[serde(default)]
        snapped: usize,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Idle,
    Listening,
    Heard,
    Acting,
    Done,
    Error,
    /// Diagram mode is on: a calm mark with the label "Drawing… (say “stop drawing” to end)".
    Drawing,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    OpenApp { path: String },
    QuitApp { bundle_id: String },
    OpenUrl { url: String },
    /// Relaunch Robin.app (and with it robind): "Robin, restart", after granting Screen Recording.
    RestartApp,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outgoing {
    Presence {
        state: PresenceState,
        label: Option<String>,
    },
    Action {
        id: String,
        #[serde(flatten)]
        action: Action,
    },
    /// Capture the display the pointer is on and answer with `screen{id}`.
    CaptureScreen {
        id: String,
    },
    /// Draw these marks (global screen points, top-left origin) on top of the screen.
    Ink {
        id: String,
        marks: Vec<crate::look::Mark>,
        ttl_ms: u64,
    },
    /// Show this text under the presence mark.
    Card {
        text: String,
        ttl_ms: u64,
        error: bool,
    },
    /// Remove all ink and the card.
    ClearInk,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, b"{\"type\":\"hello\"}").await.unwrap();
        let got = read_frame(&mut b).await.unwrap().unwrap();
        assert_eq!(got, b"{\"type\":\"hello\"}");
    }

    #[test]
    fn length_is_big_endian() {
        let f = encode_frame(b"abc").unwrap();
        assert_eq!(&f[..4], &[0, 0, 0, 3]);
        assert_eq!(&f[4..], b"abc");
    }

    #[tokio::test]
    async fn clean_eof_is_none() {
        let (a, mut b) = tokio::io::duplex(64);
        drop(a);
        assert!(read_frame(&mut b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn oversize_rejected() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&((MAX_FRAME as u32 + 1).to_be_bytes())).await.unwrap();
        assert!(read_frame(&mut b).await.is_err());
        assert!(encode_frame(&vec![0u8; MAX_FRAME + 1]).is_err());
        assert!(encode_frame(&vec![0u8; MAX_FRAME]).is_ok());
    }

    #[tokio::test]
    async fn truncated_body_is_error() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&[0, 0, 0, 10, 1, 2]).await.unwrap();
        drop(a);
        assert!(read_frame(&mut b).await.is_err());
    }

    #[test]
    fn parses_known_and_unknown() {
        let m: Incoming = serde_json::from_str(
            r#"{"type":"transcript","utterance":3,"text":"hi","final":true,"t_speech_end":null,"t_heard":1.5,"extra":1}"#,
        )
        .unwrap();
        match m {
            Incoming::Transcript(t) => {
                assert_eq!(t.utterance, 3);
                assert!(t.is_final);
                assert_eq!(t.t_speech_end, None);
            }
            _ => panic!(),
        }
        let u: Incoming = serde_json::from_str(r#"{"type":"future_thing","x":1}"#).unwrap();
        assert_eq!(u, Incoming::Unknown);
    }

    #[test]
    fn action_serializes_flat() {
        let m = Outgoing::Action {
            id: "a1".into(),
            action: Action::OpenApp { path: "/x.app".into() },
        };
        let v: serde_json::Value = serde_json::to_value(&m).unwrap();
        assert_eq!(v["type"], "action");
        assert_eq!(v["kind"], "open_app");
        assert_eq!(v["path"], "/x.app");
        let p = serde_json::to_value(Outgoing::Presence {
            state: PresenceState::Heard,
            label: Some("Open X".into()),
        })
        .unwrap();
        assert_eq!(p["state"], "heard");
    }
}

//! robind: the Robin background daemon.

/// A log line on stderr, in place of std's: std's panics when the write fails (full disk, closed file), and robind
/// aborts on a panic. A line that cannot be written is lost, nothing more.
#[macro_export]
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::log_line(format!($($arg)*))
    };
}

pub fn log_line(mut line: String) {
    line.push('\n');
    let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
}

pub mod ambient;
pub mod app_notes;
pub mod apps;
pub mod attention;
pub mod audit;
pub mod diagram;
pub mod dot;
pub mod engine;
pub mod grammar;
pub mod hands;
pub mod hands_bench;
pub mod hands_eval;
pub mod ipc;
pub mod lang;
pub mod listing;
pub mod look;
pub mod origin;
pub mod brain;
pub mod codex;
pub mod risk_words;
pub mod safety;
pub mod sites;
pub mod mcp;
pub mod memory;
pub mod proactive;
pub mod http;
pub mod http_model;
pub mod opencode;
pub mod providers;
pub mod usage;
pub mod reach;
pub mod route;
pub mod rules;
pub mod settings;
pub mod dropped;
pub mod offers;
pub mod notify;
pub mod monitor;
pub mod guide;
pub mod teach;
pub mod tongues;
#[cfg(test)]
mod tongues_flow;
pub mod contacts;
pub mod history;
pub mod history_build;
pub mod agents;
pub mod jobs;
pub mod codemap;
pub mod agent_hooks;
pub mod relaunch;
pub mod remote;
pub mod watchdog;
pub mod sign_in;

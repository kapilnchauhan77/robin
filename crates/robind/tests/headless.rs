#![cfg(all(target_os = "macos", debug_assertions))]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn robind(home: &Path, args: &[&str]) -> Output {
    let support = home.join("Library/Application Support/Robin");
    let socket = support.join("robind.sock");
    std::fs::create_dir_all(&support).unwrap();
    std::fs::write(&socket, b"socket fixture").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_robind"))
        .env_clear()
        .env("HOME", home)
        .env("ROBIN_SECURITY", home.join("security"))
        .args(args)
        .output()
        .unwrap();
    assert_eq!(std::fs::read(&socket).unwrap(), b"socket fixture");
    assert_eq!(std::fs::read_dir(support).unwrap().count(), 1);
    out
}

fn security(home: &Path, script: &str) {
    let file = home.join("security");
    std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn configure(home: &Path, port: u16) {
    let path = home.join("Robin");
    std::fs::create_dir_all(&path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    let settings = serde_json::json!({
        "providers": {
            "ollama": {"base_url": url},
            "lmstudio": {"base_url": format!("{url}/v1")}
        }
    });
    std::fs::write(path.join("settings.json"), settings.to_string()).unwrap();
}

#[test]
fn built_in_choices_and_refused_arguments_do_not_read_settings_or_credentials() {
    let home = tempfile::tempdir().unwrap();
    security(home.path(), "/usr/bin/touch \"$HOME/key-read\"; exit 44");
    // Opening this as settings would fail. The built-in list is independent of it.
    std::fs::create_dir_all(home.path().join("Robin/settings.json")).unwrap();

    let out = robind(home.path(), &["--list-models"]);
    assert!(out.status.success(), "built-in list must succeed");
    assert!(out.stderr.is_empty());
    let list = String::from_utf8(out.stdout).unwrap();
    assert!(list.lines().any(|line| line == "claude/haiku"));
    assert!(list.lines().any(|line| line.starts_with("codex/")));
    assert!(list.contains("--list-models <provider>"));

    for args in [
        &["--list-models", "fixture-secret"][..],
        &["--list-models", "ollama/"],
        &["--list-models", "ollama/bad model"],
        &["--list-models", "--socket", "fixture-secret"],
        &["--audit", "fixture-secret", "--list-models"],
        &["--list-models=fixture-secret"],
        &["--list-models", "opencode"],
    ] {
        let out = robind(home.path(), args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8(out.stderr).unwrap().contains("fixture-secret"));
    }
    assert!(!home.path().join("key-read").exists());
}

#[test]
fn an_explicit_preset_lists_ids_at_its_saved_address() {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    configure(home.path(), port);
    security(
        home.path(),
        &format!("case \"$*\" in *'ollama http://127.0.0.1:{port} -w'*) echo none;; *'lmstudio http://127.0.0.1:{port} -w'*) echo none;; *) exit 44;; esac"),
    );

    for (selector, path, status, body) in [
        ("ollama/fixture-model", "/api/tags", "200 OK", r#"{"models":[{"name":"fixture-model"},{"name":"fixture-model"},{"name":"bad\nline"}]}"#),
        ("lmstudio", "/v1/models", "200 OK", r#"{"data":[{"id":"models/fixture-model"},{"id":"bad\u001bline"}]}"#),
        ("ollama", "/api/tags", "503 Unavailable", "fixture-secret"),
    ] {
        let out = std::thread::scope(|scope| {
            let child = scope.spawn(|| robind(home.path(), &["--list-models", selector]));
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(peer) => break peer,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && !child.is_finished() && std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => panic!("catalog did not receive a request"),
                }
            };
            stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            drop(stream);
            child.join().unwrap()
        });
        if status == "200 OK" {
            assert!(out.status.success());
            assert_eq!(out.stdout, b"fixture-model\n");
            assert!(out.stderr.is_empty());
        } else {
            assert_eq!(out.status.code(), Some(1));
            assert!(out.stdout.is_empty());
            assert!(!out.stderr.is_empty());
            assert!(!String::from_utf8(out.stderr).unwrap().contains("fixture-secret"));
        }
    }
}

#[test]
fn a_denied_address_and_a_hosted_preset_without_a_key_fail_safely() {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    configure(home.path(), listener.local_addr().unwrap().port());
    security(home.path(), "exit 44");

    for (provider, error) in [
        ("ollama", "Approve this provider's address in Settings."),
        ("gemini", "Add the provider's credentials in Settings."),
    ] {
        let out = robind(home.path(), &["--list-models", provider]);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8(out.stderr).unwrap(), format!("Robin: {error}\n"));
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}

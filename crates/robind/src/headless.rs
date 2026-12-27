use robind::http_model::ProviderHub;
use robind::providers::{self, States};
use robind::rules::Live;
use robind::settings::{self, AiStatus};
use std::ffi::OsString;
use std::io::{self, Write};
use std::time::Duration;

const LIST: &str = "--list-models";

enum List {
    BuiltIn,
    Provider(&'static str),
}

fn parse(args: &[OsString]) -> Result<List, &'static str> {
    match args {
        [flag] if flag == LIST => Ok(List::BuiltIn),
        [flag, selector] if flag == LIST => {
            let selector = selector.to_str().filter(|s| !s.starts_with('-')).ok_or("Use --list-models [provider].")?;
            let id = if selector.contains('/') {
                settings::split_model(selector).ok_or("Use a provider ID or provider/model.")?.0
            } else {
                selector
            };
            providers::table(id).map(|row| List::Provider(row.id)).ok_or("No model catalog is available for that provider.")
        }
        _ => Err("Use --list-models [provider]."),
    }
}

/// Returns None for the daemon's existing launch arguments.
pub async fn run(args: &[OsString]) -> Option<i32> {
    if !args.iter().any(|arg| arg == LIST || arg.as_encoded_bytes().starts_with(b"--list-models=")) {
        return None;
    }
    let request = match parse(args) {
        Ok(request) => request,
        Err(message) => return Some(fail(message, 2)),
    };
    let result = match request {
        List::BuiltIn => Ok(built_in()),
        List::Provider(id) => provider_models(id).await.map(|models| models.into_iter().map(|model| format!("{model}\n")).collect()),
    };
    Some(match result {
        Ok(output) if io::stdout().lock().write_all(output.as_bytes()).is_ok() => 0,
        Ok(_) => fail("Could not write the model list.", 1),
        Err(message) => fail(message, 1),
    })
}

fn built_in() -> String {
    let settings = settings::parse("{}", &|_| None).expect("empty settings parse");
    let states = States { codex: AiStatus::NotInstalled, claude: AiStatus::NotInstalled };
    let mut output = String::from("Built-in model choices:\n");
    for id in providers::choices(&settings, &states, &[]).into_iter().filter_map(|choice| choice.value) {
        output.push_str(&id);
        output.push('\n');
    }
    output.push_str("For a configured provider's model catalog, use --list-models <provider>.\n");
    output
}

async fn provider_models(id: &str) -> Result<Vec<String>, &'static str> {
    if std::env::var_os("HOME").is_none_or(|home| home.is_empty()) {
        return Err("Could not locate Robin's provider settings.");
    }
    let saved = Live::open(&settings::robin_file(true, "settings.json"), settings::format());
    if saved.unread() {
        return Err("Could not read Robin's provider settings.");
    }
    let hub = ProviderHub::real();
    hub.set(&saved.get());
    // The same overall limit as a model list from Settings.
    let models = tokio::time::timeout(Duration::from_secs(45), hub.models(id)).await;
    match models {
        Ok(Ok(models)) => Ok(models),
        Ok(Err(code)) => Err(match code.split_once('_').map(|(_, kind)| kind) {
            Some("no_key") => "Add the provider's credentials in Settings.",
            Some("bad_key") => "The provider rejected its credentials.",
            Some("not_approved") => "Approve this provider's address in Settings.",
            Some("tls") => "Could not make a secure connection to the provider.",
            _ => "Could not list models from the provider.",
        }),
        Err(_) => Err("The provider model list timed out."),
    }
}

fn fail(message: &str, status: i32) -> i32 {
    robind::eprintln!("Robin: {message}");
    status
}

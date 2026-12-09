//! wtx — Rust entry point.
//!
//! Installed from npm, this binary is the command users run. A command runs
//! here once it has been ported and a parity test shows it behaves like the
//! TypeScript; until then it is handed back to the JavaScript the package
//! still ships, so nothing changes for users.

mod js_fallback;

/// The package's JavaScript entry, relative to the package root.
const JS_ENTRY: &str = "wtx.mjs";

/// `WTX_NO_NATIVE=1` hands every command back to the JavaScript: the way
/// out for a user if a ported command misbehaves.
fn native() -> bool {
    std::env::var_os("WTX_NO_NATIVE").is_none()
}

/// A Bun preload can run before the CLI and change its observable output.
/// Keep those invocations on Bun, even for an informational option.
fn package_version() -> Result<String, js_fallback::HandBack> {
    use js_fallback::HandBack;
    use std::{env, fs, path::PathBuf};

    if ["BUN_OPTIONS", "NODE_OPTIONS", "BUN_CONFIG_PRELOAD"]
        .iter()
        .any(|name| env::var_os(name).is_some())
    {
        return Err(HandBack);
    }
    let cwd = env::current_dir().map_err(|_| HandBack)?;
    let config_path = cwd.join("bunfig.toml");
    if config_path.try_exists().map_err(|_| HandBack)? {
        if !config_path.is_file() {
            return Err(HandBack);
        }
        let config = fs::read_to_string(config_path)
            .map_err(|_| HandBack)?
            .parse::<toml::Table>()
            .map_err(|_| HandBack)?;
        // The repository sets a preload for `bun test`; that section has no
        // effect when Bun runs wtx.mjs. A top-level preload still owns startup.
        if config.keys().any(|key| key != "test") {
            return Err(HandBack);
        }
    }
    let mut configs = Vec::new();
    for dir in ["HOME", "USERPROFILE", "XDG_CONFIG_HOME"] {
        if let Some(path) = env::var_os(dir) {
            configs.push(PathBuf::from(path).join(".bunfig.toml"));
        }
    }
    for config in configs {
        if config.try_exists().map_err(|_| HandBack)? {
            return Err(HandBack);
        }
    }
    let manifest = js_fallback::package_root()
        .ok_or(HandBack)?
        .join("package.json");
    if !manifest.is_file() {
        return Err(HandBack);
    }
    let bytes = fs::read(manifest).map_err(|_| HandBack)?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| HandBack)?;
    let version = json["version"].as_str().ok_or(HandBack)?;
    Ok(format!("{version}\n"))
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let version_only = matches!(
        args.next().as_deref().and_then(|a| a.to_str()),
        Some("--version" | "-v")
    ) && args.next().is_none();
    if version_only && native() {
        if let Some(text) = js_fallback::attempt(package_version) {
            use std::io::Write;
            if std::io::stdout().lock().write_all(text.as_bytes()).is_err() {
                std::process::exit(1);
            }
            return;
        }
    }
    js_fallback::run(JS_ENTRY)
}

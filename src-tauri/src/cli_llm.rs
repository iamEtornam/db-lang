//! Local AI CLI detection and headless execution.
//!
//! Lets Query Studio use an already-installed, already-authenticated AI CLI
//! (`agy`, `claude`, `gemini`, `codex`, `opencode`, or a user-configured custom
//! CLI) without requiring the user to manage API keys.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Default timeout for a single CLI LLM invocation.
const CLI_TIMEOUT: Duration = Duration::from_secs(120);
/// Short timeout when probing `<cli> --version` during detection.
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Metadata about a supported AI CLI and whether it is installed locally.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedCli {
    /// Provider ID stored in `llm_config.provider` (e.g. `"cli_agy"`).
    pub id: String,
    /// Human-readable display name (e.g. `"Antigravity CLI"`).
    pub name: String,
    /// Executable name searched on PATH (e.g. `"agy"`).
    pub binary: String,
    /// Whether the executable was found on the machine.
    pub installed: bool,
    /// Full resolved path to the executable when installed.
    pub path: Option<String>,
    /// Version string reported by `<binary> --version`, if available.
    pub version: Option<String>,
    /// Short description shown in the Settings UI.
    pub description: String,
}

struct CliSpec {
    id: &'static str,
    name: &'static str,
    binary: &'static str,
    description: &'static str,
}

/// Ordered by auto-detection preference when no explicit provider is saved.
const KNOWN_CLIS: &[CliSpec] = &[
    CliSpec {
        id: "cli_agy",
        name: "Antigravity CLI",
        binary: "agy",
        description: "Google Antigravity CLI (uses your existing agy login)",
    },
    CliSpec {
        id: "cli_claude",
        name: "Claude Code",
        binary: "claude",
        description: "Anthropic Claude Code CLI (uses your existing Claude login)",
    },
    CliSpec {
        id: "cli_gemini",
        name: "Gemini CLI",
        binary: "gemini",
        description: "Google Gemini CLI (uses your existing Gemini login)",
    },
    CliSpec {
        id: "cli_codex",
        name: "OpenAI Codex",
        binary: "codex",
        description: "OpenAI Codex CLI (uses your existing Codex login)",
    },
    CliSpec {
        id: "cli_opencode",
        name: "OpenCode",
        binary: "opencode",
        description: "OpenCode CLI (uses your configured OpenCode provider)",
    },
];

/// Returns true if `provider` identifies a local CLI provider.
pub fn is_cli_provider(provider: &str) -> bool {
    provider.starts_with("cli_")
}

/// Human-readable display name for a CLI provider ID.
pub fn cli_display_name(provider: &str) -> &str {
    if provider == "cli_custom" {
        return "Custom CLI";
    }
    KNOWN_CLIS
        .iter()
        .find(|s| s.id == provider)
        .map(|s| s.name)
        .unwrap_or(provider)
}

/// Build an augmented list of directories to search for CLI binaries.
///
/// Desktop GUI apps (especially macOS `.app` bundles launched from Finder or
/// Spotlight) inherit a minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`) that
/// omits Homebrew, npm/pnpm/yarn/bun, nvm/fnm/volta, Cargo, and `~/.local/bin`.
/// Merging well-known user bin directories ensures detection and subprocess
/// execution (including `#!/usr/bin/env node` shims) work in release bundles.
pub fn search_directories() -> Vec<PathBuf> {
    let mut dirs_list: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let mut push_dir = |p: PathBuf| {
        if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
            dirs_list.push(p);
        }
    };

    if let Ok(path_env) = std::env::var("PATH") {
        for p in std::env::split_paths(&path_env) {
            push_dir(p);
        }
    }

    let home = dirs::home_dir();

    #[cfg(unix)]
    {
        for sys in [
            "/opt/homebrew/bin",
            "/opt/homebrew/sbin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
        ] {
            push_dir(PathBuf::from(sys));
        }

        if let Some(ref h) = home {
            for rel in [
                ".local/bin",
                ".antigravity/bin",
                ".claude/local",
                ".cargo/bin",
                ".bun/bin",
                ".volta/bin",
                ".npm-global/bin",
                ".npm-packages/bin",
                ".pnpm",
                "Library/pnpm",
                "bin",
            ] {
                push_dir(h.join(rel));
            }

            // Probe nvm installed Node versions (newest first so node/npm CLIs resolve cleanly).
            let nvm_dir = h.join(".nvm/versions/node");
            if let Ok(entries) = std::fs::read_dir(&nvm_dir) {
                let mut versions: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path().join("bin")))
                    .filter(|p| p.is_dir())
                    .collect();
                versions.sort();
                versions.reverse();
                for v in versions {
                    push_dir(v);
                }
            }

            // Probe fnm installed Node versions.
            let fnm_dir = h.join(".fnm/node-versions");
            if let Ok(entries) = std::fs::read_dir(&fnm_dir) {
                let mut versions: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path().join("installation/bin")))
                    .filter(|p| p.is_dir())
                    .collect();
                versions.sort();
                versions.reverse();
                for v in versions {
                    push_dir(v);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(ref h) = home {
            for rel in [
                ".local\\bin",
                ".cargo\\bin",
                ".bun\\bin",
                ".volta\\bin",
                "AppData\\Roaming\\npm",
                "AppData\\Local\\pnpm",
                "AppData\\Local\\Programs",
            ] {
                push_dir(h.join(rel));
            }
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            push_dir(PathBuf::from(appdata).join("npm"));
        }
    }

    dirs_list
}

/// Join `search_directories()` into a single platform `PATH` string for child processes.
fn augmented_path_env(extra_dir: Option<&Path>) -> std::ffi::OsString {
    let mut dirs_list = search_directories();
    if let Some(dir) = extra_dir {
        if !dirs_list.iter().any(|d| d == dir) {
            dirs_list.insert(0, dir.to_path_buf());
        }
    }
    std::env::join_paths(dirs_list).unwrap_or_default()
}

/// Check whether `path` is an existing executable file.
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolve a binary name (or explicit path) to a concrete executable path.
pub fn resolve_binary(binary_or_path: &str) -> Option<PathBuf> {
    let trimmed = binary_or_path.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Explicit path (contains path separator or starts with ~).
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.starts_with('~') {
        let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
            dirs::home_dir()
                .map(|h| h.join(rest))
                .unwrap_or_else(|| PathBuf::from(trimmed))
        } else {
            PathBuf::from(trimmed)
        };
        if is_executable_file(&expanded) {
            return Some(expanded);
        }
        return None;
    }

    #[cfg(windows)]
    let candidates: Vec<String> = {
        let lower = trimmed.to_ascii_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat") {
            vec![trimmed.to_string()]
        } else {
            vec![
                format!("{trimmed}.exe"),
                format!("{trimmed}.cmd"),
                format!("{trimmed}.bat"),
                trimmed.to_string(),
            ]
        }
    };
    #[cfg(not(windows))]
    let candidates: Vec<String> = vec![trimmed.to_string()];

    for dir in search_directories() {
        for name in &candidates {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

/// Fast, synchronous check for the first installed known CLI (no version probing).
/// Used for zero-config auto-detection and `is_llm_configured()`.
pub fn detect_first_installed_cli_sync() -> Option<(String, PathBuf)> {
    for spec in KNOWN_CLIS {
        if let Some(path) = resolve_binary(spec.binary) {
            return Some((spec.id.to_string(), path));
        }
    }
    None
}

/// Check synchronously whether a specific CLI provider is usable right now.
pub fn is_cli_provider_available_sync(provider: &str, custom_path: Option<&str>) -> bool {
    if provider == "cli_custom" {
        let Some(cmd) = custom_path.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let Some(bin) = split_command_tokens(cmd).into_iter().next() else {
            return false;
        };
        return resolve_binary(&bin).is_some();
    }

    if let Some(override_path) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_binary(override_path).is_some();
    }

    KNOWN_CLIS
        .iter()
        .find(|s| s.id == provider)
        .and_then(|s| resolve_binary(s.binary))
        .is_some()
}

/// Probe `<binary> --version` with a short timeout, returning the first non-empty line.
async fn probe_version(path: &Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("--version")
        .env("PATH", augmented_path_env(path.parent()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = tokio::time::timeout(VERSION_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;

    let raw = if !output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };

    raw.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(80).collect())
}

/// Detect all supported AI CLIs on this machine (in parallel for version probing).
pub async fn detect_installed_clis() -> Vec<DetectedCli> {
    let mut handles = Vec::with_capacity(KNOWN_CLIS.len());

    for spec in KNOWN_CLIS {
        let resolved = resolve_binary(spec.binary);
        handles.push(async move {
            let (installed, path_str, version) = match resolved {
                Some(p) => {
                    let v = probe_version(&p).await;
                    (true, Some(p.to_string_lossy().into_owned()), v)
                }
                None => (false, None, None),
            };
            DetectedCli {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                binary: spec.binary.to_string(),
                installed,
                path: path_str,
                version,
                description: spec.description.to_string(),
            }
        });
    }

    futures::future::join_all(handles).await
}

/// Minimal POSIX-like command tokenizer supporting single and double quotes.
/// Used for `cli_custom` so we invoke the binary directly without a shell.
pub fn split_command_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Build `(binary_path, args, stdin_payload)` for a given CLI provider.
fn build_cli_invocation(
    provider: &str,
    model: &str,
    custom_path: Option<&str>,
    prompt: &str,
) -> Result<(PathBuf, Vec<String>, Option<String>), String> {
    let model = model.trim();
    let custom = custom_path.map(str::trim).filter(|s| !s.is_empty());

    if provider == "cli_custom" {
        let cmd_str = custom.ok_or_else(|| {
            "Custom CLI command is empty. Set the CLI command in Settings > AI Model.".to_string()
        })?;
        let tokens = split_command_tokens(cmd_str);
        if tokens.is_empty() {
            return Err("Custom CLI command is empty.".to_string());
        }
        let bin = resolve_binary(&tokens[0]).ok_or_else(|| {
            format!(
                "Custom CLI executable '{}' was not found. Check the path in Settings > AI Model.",
                tokens[0]
            )
        })?;

        let mut used_placeholder = false;
        let mut args: Vec<String> = Vec::new();
        for tok in tokens.into_iter().skip(1) {
            if tok.contains("{prompt}") {
                used_placeholder = true;
                args.push(tok.replace("{prompt}", prompt));
            } else if tok.contains("{model}") {
                if !model.is_empty() {
                    args.push(tok.replace("{model}", model));
                }
            } else {
                args.push(tok);
            }
        }
        let stdin_payload = if used_placeholder {
            None
        } else {
            Some(prompt.to_string())
        };
        return Ok((bin, args, stdin_payload));
    }

    let spec = KNOWN_CLIS
        .iter()
        .find(|s| s.id == provider)
        .ok_or_else(|| format!("Unknown CLI provider '{}'", provider))?;

    let bin_target = custom.unwrap_or(spec.binary);
    let bin = resolve_binary(bin_target).ok_or_else(|| {
        format!(
            "{} ('{}') was not found on this machine. Install it or choose another provider in Settings > AI Model.",
            spec.name, bin_target
        )
    })?;

    match provider {
        "cli_agy" => {
            // Antigravity CLI: `--print` takes the prompt as its value, so put
            // `--output-format` and other flags before `--print <prompt>`.
            let mut args = vec![
                "--output-format".to_string(),
                "text".to_string(),
                "--disable-slash-commands".to_string(),
            ];
            if !model.is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push("--print".to_string());
            args.push(prompt.to_string());
            Ok((bin, args, None))
        }
        "cli_claude" => {
            // Claude Code CLI: print mode, plain text output, prompt via stdin.
            let mut args = vec![
                "-p".to_string(),
                "--output-format".to_string(),
                "text".to_string(),
            ];
            if !model.is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            Ok((bin, args, Some(prompt.to_string())))
        }
        "cli_gemini" => {
            // Gemini CLI: headless mode with piped stdin context + plain text output.
            let mut args = vec![
                "-p".to_string(),
                "Follow the instructions provided on stdin and return only the requested output."
                    .to_string(),
                "--output-format".to_string(),
                "text".to_string(),
            ];
            if !model.is_empty() {
                args.push("-m".to_string());
                args.push(model.to_string());
            }
            Ok((bin, args, Some(prompt.to_string())))
        }
        "cli_codex" => {
            // OpenAI Codex CLI: `codex exec -` reads prompt from stdin and writes only
            // the final assistant message to stdout (progress goes to stderr).
            let mut args = vec![
                "exec".to_string(),
                "-".to_string(),
                "--skip-git-repo-check".to_string(),
                "--sandbox".to_string(),
                "read-only".to_string(),
            ];
            if !model.is_empty() {
                args.push("-m".to_string());
                args.push(model.to_string());
            }
            Ok((bin, args, Some(prompt.to_string())))
        }
        "cli_opencode" => {
            // OpenCode CLI: `opencode run --pure` with prompt passed as message argument.
            let mut args = vec!["run".to_string(), "--pure".to_string()];
            if !model.is_empty() {
                args.push("-m".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
            Ok((bin, args, None))
        }
        _ => Err(format!("Unsupported CLI provider '{}'", provider)),
    }
}

/// Execute a prompt using the configured local AI CLI and return its text output.
pub async fn call_cli_llm(
    provider: &str,
    model: &str,
    custom_path: Option<&str>,
    prompt: &str,
) -> Result<String, String> {
    let (bin, args, stdin_payload) = build_cli_invocation(provider, model, custom_path, prompt)?;

    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .env("PATH", augmented_path_env(bin.parent()))
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    if stdin_payload.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    // Run in the OS temp directory so agentic CLIs do not accidentally pick up
    // unrelated workspace files or project instructions.
    cmd.current_dir(std::env::temp_dir());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "Failed to launch {} ('{}'): {}",
            cli_display_name(provider),
            bin.display(),
            e
        )
    })?;

    if let Some(payload) = stdin_payload {
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload.as_bytes())
                .await
                .map_err(|e| format!("Failed to send prompt to {}: {}", cli_display_name(provider), e))?;
            // Dropping `stdin` closes the pipe so the CLI receives EOF.
        }
    }

    let output = tokio::time::timeout(CLI_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| {
            format!(
                "{} timed out after {} seconds. Verify it is logged in and responsive in your terminal.",
                cli_display_name(provider),
                CLI_TIMEOUT.as_secs()
            )
        })?
        .map_err(|e| format!("Failed waiting for {}: {}", cli_display_name(provider), e))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exited with status {}", output.status)
        };
        let clipped: String = detail.chars().take(500).collect();
        return Err(format!(
            "{} failed: {}",
            cli_display_name(provider),
            clipped
        ));
    }

    if stdout.is_empty() {
        return Err(format!(
            "{} returned an empty response. Make sure you are signed in to it in your terminal.",
            cli_display_name(provider)
        ));
    }

    Ok(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_cli_providers() {
        assert!(is_cli_provider("cli_agy"));
        assert!(is_cli_provider("cli_claude"));
        assert!(is_cli_provider("cli_gemini"));
        assert!(is_cli_provider("cli_codex"));
        assert!(is_cli_provider("cli_opencode"));
        assert!(is_cli_provider("cli_custom"));
        assert!(!is_cli_provider("gemini"));
        assert!(!is_cli_provider("openai"));
        assert!(!is_cli_provider("ollama"));
        assert!(!is_cli_provider("custom"));
    }

    #[test]
    fn splits_custom_command_tokens_with_quotes() {
        assert_eq!(
            split_command_tokens(r#"/usr/local/bin/my-cli --flag "hello world" '{prompt}'"#),
            vec!["/usr/local/bin/my-cli", "--flag", "hello world", "{prompt}"]
        );
        assert_eq!(
            split_command_tokens("  claude   -p  "),
            vec!["claude", "-p"]
        );
    }

    #[test]
    fn custom_cli_rejects_empty_command() {
        let err = build_cli_invocation("cli_custom", "", None, "SELECT 1").unwrap_err();
        assert!(err.contains("empty"));
    }

    #[test]
    fn search_directories_is_non_empty() {
        assert!(!search_directories().is_empty());
    }

    #[test]
    fn agy_passes_prompt_as_print_flag_value_after_output_format() {
        if resolve_binary("agy").is_none() {
            return;
        }
        let (_, args, stdin) = build_cli_invocation("cli_agy", "", None, "SELECT 1").unwrap();
        assert!(stdin.is_none());
        let print_idx = args.iter().position(|a| a == "--print").unwrap();
        assert_eq!(args.get(print_idx + 1).map(String::as_str), Some("SELECT 1"));
        let fmt_idx = args.iter().position(|a| a == "--output-format").unwrap();
        assert!(fmt_idx < print_idx);
    }
}

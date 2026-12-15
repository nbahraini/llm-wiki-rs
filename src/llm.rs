//! LLM access: an OpenAI-compatible chat client (works with llama.cpp's
//! llama-server, Ollama, LM Studio, or any compatible endpoint), a managed
//! llama-server process, and a GGUF model downloader.

use crate::applog;
use crate::store::Settings;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub const MODEL_URL: &str =
    "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf";
pub const MODEL_FILE: &str = "Qwen3.5-4B-Q4_K_M.gguf";
pub const MODEL_FALLBACK_URL: &str =
    "https://huggingface.co/unsloth/Qwen3-4B-Instruct-2507-GGUF/resolve/main/Qwen3-4B-Instruct-2507-Q4_K_M.gguf";
pub const LLAMA_RELEASES: &str = "https://github.com/ggml-org/llama.cpp/releases";

pub fn error_chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(&format!(" — {s}"));
        src = s.source();
    }
    out
}

fn client(timeout_secs: u64) -> reqwest::blocking::Client {
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs));
    // Honour the standard proxy environment (corporate networks); the local
    // llama-server endpoint must never go through a proxy.
    let proxy_url = std::env::var("HTTPS_PROXY")
        .or_else(|_| std::env::var("https_proxy"))
        .or_else(|_| std::env::var("HTTP_PROXY"))
        .or_else(|_| std::env::var("http_proxy"))
        .ok()
        .filter(|u| !u.trim().is_empty());
    if let Some(url) = proxy_url {
        if let Ok(proxy) = reqwest::Proxy::all(&url) {
            let no_proxy = reqwest::NoProxy::from_env()
                .or_else(|| reqwest::NoProxy::from_string("127.0.0.1,localhost,::1"));
            builder = builder.proxy(proxy.no_proxy(no_proxy));
        }
    }
    builder
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

/// One chat completion. Returns the assistant text.
pub fn chat(
    cfg: &Settings,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<String, String> {
    chat_multi(
        cfg,
        &[
            ("system".to_string(), system.to_string()),
            ("user".to_string(), user.to_string()),
        ],
        max_tokens,
    )
}

pub fn chat_multi(
    cfg: &Settings,
    messages: &[(String, String)],
    max_tokens: u32,
) -> Result<String, String> {
    let msgs: Vec<serde_json::Value> = messages
        .iter()
        .map(|(r, c)| serde_json::json!({"role": r, "content": c}))
        .collect();
    let body = serde_json::json!({
        "model": cfg.model_label,
        "messages": msgs,
        "max_tokens": max_tokens,
        "temperature": 0.3,
        "stream": false,
        // Qwen3.x hybrid-thinking models: answer directly instead of spending
        // the whole token budget on hidden reasoning (llama-server honors this;
        // other OpenAI-compatible servers ignore unknown fields).
        "chat_template_kwargs": {"enable_thinking": false},
    });
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    applog::info(
        "llm",
        &format!(
            "POST {url} model={} messages={} max_tokens={max_tokens}",
            cfg.model_label,
            messages.len()
        ),
    );
    let resp = client(1200)
        .post(&url)
        .json(&body)
        .send()
        .map_err(|e| {
            applog::error("llm", &format!("cannot reach LLM at {url}: {e}"));
            format!("cannot reach the LLM at {url}: {e}")
        })?;
    if !resp.status().is_success() {
        let st = resp.status();
        let text = resp.text().unwrap_or_default();
        let msg = format!("LLM returned {st}: {}", &text[..text.len().min(300)]);
        applog::error("llm", &msg);
        return Err(msg);
    }
    let v: serde_json::Value = resp
        .json()
        .map_err(|e| format!("bad LLM response: {e}"))?;
    let content = v["choices"][0]["message"]["content"]
        .as_str()
        .ok_or("LLM response has no message content")?;
    let answer = strip_thinking(content);
    applog::info(
        "llm",
        &format!("chat completion ok: {} characters", answer.chars().count()),
    );
    Ok(answer)
}

/// Qwen3.x models may emit <think>…</think>; drop it for wiki work.
pub fn strip_thinking(s: &str) -> String {
    let mut out = s.to_string();
    while let Some(start) = out.find("<think>") {
        if let Some(end) = out[start..].find("</think>") {
            out.replace_range(start..start + end + 8, "");
        } else {
            out.truncate(start);
            break;
        }
    }
    out.trim().to_string()
}

pub fn health(cfg: &Settings) -> bool {
    let root = cfg
        .base_url
        .trim_end_matches('/')
        .trim_end_matches("/v1")
        .to_string();
    client(3)
        .get(format!("{root}/health"))
        .send()
        .map(|r| r.status().is_success())
        .unwrap_or(false)
        || client(3)
            .get(format!("{}/models", cfg.base_url.trim_end_matches('/')))
            .send()
            .map(|r| r.status().is_success())
            .unwrap_or(false)
}

/// If the configured endpoint is local and not answering, launch the
/// managed llama-server and return its handle. The caller keeps the handle
/// alive for the job; dropping it stops the server. If a server is already
/// answering, returns None and leaves that server alone.
pub fn ensure_local_server(cfg: &Settings) -> Result<Option<ServerHandle>, String> {
    ensure_local_server_with_progress(cfg, &mut |_, _| {})
}

/// Same as `ensure_local_server`, with human-readable phase updates for the
/// status bar: checking endpoint → downloading llama-server → loading model.
/// The callback receives (phase, optional downloaded/total bytes).
pub fn ensure_local_server_with_progress(
    cfg: &Settings,
    progress: &mut dyn FnMut(&str, Option<(u64, u64)>),
) -> Result<Option<ServerHandle>, String> {
    progress("checking LLM endpoint…", None);
    if health(cfg) {
        applog::info("llm", &format!("endpoint {} is reachable", cfg.base_url));
        return Ok(None);
    }
    let lower = cfg.base_url.to_lowercase();
    let is_local = lower.contains("127.0.0.1")
        || lower.contains("localhost")
        || lower.contains("[::1]");
    if !is_local {
        let msg = format!(
            "LLM endpoint {} is not reachable. It is not a local endpoint, so the app will not auto-start llama-server for it. Check the endpoint in Settings.",
            cfg.base_url
        );
        applog::error("llm", &msg);
        return Err(msg);
    }
    applog::warn(
        "llm",
        &format!(
            "endpoint {} is not reachable; auto-starting llama-server on port {}",
            cfg.base_url, cfg.port
        ),
    );
    let mut cfg_owned;
    let cfg = if find_server_bin(cfg).is_none() {
        applog::warn(
            "llm",
            "llama-server binary not found; downloading the llama.cpp CPU build",
        );
        progress("downloading llama-server…", None);
        match download_server(&mut |done, total| {
            progress("downloading llama-server…", Some((done, total)));
            if total > 0 && done == total {
                applog::info("llm", "llama.cpp download complete; extracting");
            }
        }) {
            Ok(bin) => {
                cfg_owned = cfg.clone();
                cfg_owned.server_bin = bin.to_string_lossy().to_string();
                &cfg_owned
            }
            Err(e) => {
                let msg = format!(
                    "llama-server is not installed and its automatic download failed: {e}.                      Use Settings → Download llama-server, or download llama.cpp from {LLAMA_RELEASES}                      and put llama-server next to this app."
                );
                applog::error("llm", &msg);
                return Err(msg);
            }
        }
    } else {
        cfg
    };
    progress("starting llama-server and loading model into RAM…", None);
    match ServerHandle::launch(cfg) {
        Ok(handle) => {
            applog::info("llm", "llama-server auto-started and healthy");
            Ok(Some(handle))
        }
        Err(e) => {
            applog::error("llm", &format!("llama-server auto-start failed: {e}"));
            Err(e)
        }
    }
}

/// Find llama-server: configured path → beside this executable → PATH.
pub fn find_server_bin(cfg: &Settings) -> Option<PathBuf> {
    if !cfg.server_bin.is_empty() && Path::new(&cfg.server_bin).exists() {
        return Some(PathBuf::from(&cfg.server_bin));
    }
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
            }
            let p2 = dir.join("llama.cpp").join(name);
            if p2.exists() {
                return Some(p2);
            }
        }
    }
    if let Some(p) = downloaded_server_bin() {
        return Some(p);
    }
    let out = Command::new(if cfg!(windows) { "where" } else { "which" })
        .arg(name)
        .output()
        .ok()?;
    if out.status.success() {
        let s = String::from_utf8_lossy(&out.stdout).lines().next()?.trim().to_string();
        if !s.is_empty() {
            return Some(PathBuf::from(s));
        }
    }
    None
}

pub struct ServerHandle {
    child: Option<Child>,
    pub port: u16,
}

impl ServerHandle {
    /// Launch llama-server with the configured GGUF model and wait for health.
    pub fn launch(cfg: &Settings) -> Result<ServerHandle, String> {
        if health(cfg) {
            applog::info("llm", "llama-server already running; reusing it");
            return Ok(ServerHandle { child: None, port: cfg.port });
        }
        let bin = find_server_bin(cfg).ok_or_else(|| {
            format!(
                "llama-server not found. Download llama.cpp from {LLAMA_RELEASES} and put llama-server next to this app (or set its path in Settings), or start your own server / Ollama and point the endpoint at it."
            )
        })?;
        if cfg.model_path.is_empty() || !Path::new(&cfg.model_path).exists() {
            return Err("No GGUF model selected. Download the model in Settings first.".to_string());
        }
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        applog::info(
            "llm",
            &format!(
                "starting {} with model {} on port {} (ctx {})",
                bin.display(),
                cfg.model_path,
                cfg.port,
                cfg.ctx_size
            ),
        );
        let child = Command::new(&bin)
            .arg("-m")
            .arg(&cfg.model_path)
            .arg("--port")
            .arg(cfg.port.to_string())
            .arg("-c")
            .arg(cfg.ctx_size.to_string())
            .arg("-t")
            .arg(threads.to_string())
            .arg("--host")
            .arg("127.0.0.1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("failed to start llama-server: {e}"))?;
        let mut handle = ServerHandle { child: Some(child), port: cfg.port };
        for _ in 0..120 {
            if health(cfg) {
                applog::info("llm", "llama-server is healthy");
                return Ok(handle);
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        handle.stop();
        Err("llama-server did not become ready within 60s".to_string())
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where the app keeps its own downloaded llama.cpp build.
pub fn server_install_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    Path::new(&home).join("llm-wiki-models").join("llama.cpp")
}

fn find_named(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let rd = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file() && p.file_name().map(|n| n == name).unwrap_or(false) {
            return Some(p);
        }
        if p.is_dir() {
            subdirs.push(p);
        }
    }
    subdirs.into_iter().find_map(|d| find_named(&d, name, depth - 1))
}

/// The llama-server this app downloaded earlier, if present.
pub fn downloaded_server_bin() -> Option<PathBuf> {
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    find_named(&server_install_dir(), name, 3)
}

fn server_asset_suffix() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok("bin-win-cpu-x64.zip"),
        ("windows", "aarch64") => Ok("bin-win-cpu-arm64.zip"),
        ("linux", "x86_64") => Ok("bin-ubuntu-x64.tar.gz"),
        ("linux", "aarch64") => Ok("bin-ubuntu-arm64.tar.gz"),
        ("macos", "aarch64") => Ok("bin-macos-arm64.tar.gz"),
        ("macos", "x86_64") => Ok("bin-macos-x64.tar.gz"),
        (os, arch) => Err(format!(
            "no prebuilt llama.cpp CPU package is known for {os}/{arch}; download llama.cpp from {LLAMA_RELEASES} manually"
        )),
    }
}

/// Download the latest llama.cpp CPU release for this platform and extract
/// it under ~/llm-wiki-models/llama.cpp/. Returns the llama-server path.
/// This is the missing piece when the model is downloaded but no
/// llama-server binary exists yet: Chat/Ingest cannot run without it.

/// True when the user forces the OS download tools (proxy/cert debugging).
fn force_system_download() -> bool {
    std::env::var("LLM_WIKI_FORCE_SYSTEM_DOWNLOAD")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn ps_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// Fetch a URL as text through the operating system's own tools.
/// On Windows, PowerShell uses the system proxy settings and certificate
/// store, which succeeds on networks where a proxy/antivirus intercepts TLS
/// with a locally-trusted CA that rustls may not pick up.
fn system_fetch_text(url: &str) -> Result<String, String> {
    #[cfg(windows)]
    {
        let script = format!(
            "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12;              (Invoke-WebRequest -UseBasicParsing -Headers @{{'User-Agent'='llm-wiki-rs'}}              -Uri '{}').Content",
            ps_quote(url)
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|e| format!("PowerShell fallback failed to start: {e}"))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).to_string());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("PowerShell fallback failed: {}", err.trim()));
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("curl")
            .args(["-fsSL", "-A", "llm-wiki-rs", url])
            .output()
            .map_err(|e| format!("curl fallback failed to start: {e}"))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).to_string());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("curl fallback failed: {}", err.trim()))
    }
}

/// Download a file through the operating system's own tools, polling the
/// partial file size for progress.
fn system_download(
    url: &str,
    tmp: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    #[cfg(windows)]
    let mut cmd = {
        let script = format!(
            "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12;              Invoke-WebRequest -UseBasicParsing -Headers @{{'User-Agent'='llm-wiki-rs'}}              -Uri '{}' -OutFile '{}'",
            ps_quote(url),
            ps_quote(&tmp.display().to_string())
        );
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("curl");
        c.args(["-fL", "-A", "llm-wiki-rs", "-o"])
            .arg(tmp)
            .arg(url);
        c
    };
    let mut child = cmd
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("system download failed to start: {e}"))?;
    loop {
        let done = std::fs::metadata(tmp).map(|m| m.len()).unwrap_or(0);
        progress(done, 0);
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    let done = std::fs::metadata(tmp).map(|m| m.len()).unwrap_or(0);
                    progress(done, done);
                    return Ok(());
                }
                let mut err = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    use std::io::Read as _;
                    let _ = stderr.read_to_string(&mut err);
                }
                return Err(format!(
                    "system download failed ({}): {}",
                    status,
                    err.trim()
                ));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(400)),
            Err(e) => return Err(format!("system download error: {e}")),
        }
    }
}


/// Fetch text directly, falling back to the OS tools on any failure
/// (TLS-intercepting proxy/antivirus, unseen system proxy, cert store).
fn fetch_text_any(url: &str) -> Result<String, String> {
    if force_system_download() {
        return system_fetch_text(url);
    }
    match client(60)
        .get(url)
        .header("User-Agent", "llm-wiki-rs")
        .header("Accept", "application/vnd.github+json")
        .send()
    {
        Ok(resp) if resp.status().is_success() => resp
            .text()
            .map_err(|e| format!("bad response from {url}: {e}")),
        Ok(resp) => {
            let status = resp.status();
            applog::warn(
                "llm",
                &format!("direct fetch of {url} returned {status}; retrying via system download tools"),
            );
            system_fetch_text(url)
                .map_err(|se| format!("{url} returned {status} (system fallback: {se})"))
        }
        Err(e) => {
            applog::warn(
                "llm",
                &format!(
                    "direct fetch of {url} failed ({}); retrying via system download tools",
                    error_chain(&e)
                ),
            );
            system_fetch_text(url).map_err(|se| {
                format!("cannot reach {url}: {} (system fallback: {se})", error_chain(&e))
            })
        }
    }
}

/// Candidate llama.cpp builds to try, newest first: (tag, url, asset name).
/// Primary source is the GitHub API; if that is unreachable or rate-limited,
/// fall back to the releases Atom feed (no API quota) and construct the
/// well-known asset URL from each recent build tag.
fn server_candidates(suffix: &str) -> Result<Vec<(String, String, String)>, String> {
    let api = "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=20";
    let mut errors: Vec<String> = Vec::new();
    match fetch_text_any(api) {
        Ok(text) => {
            if let Ok(releases) = serde_json::from_str::<serde_json::Value>(&text) {
                let mut out = Vec::new();
                if let Some(list) = releases.as_array() {
                    for release in list {
                        if release["draft"].as_bool() == Some(true) {
                            continue;
                        }
                        if let Some(asset) =
                            release["assets"].as_array().and_then(|assets| {
                                assets.iter().find(|a| {
                                    a["name"]
                                        .as_str()
                                        .map(|n| n.starts_with("llama-") && n.ends_with(suffix))
                                        .unwrap_or(false)
                                })
                            })
                        {
                            if let (Some(url), Some(name)) = (
                                asset["browser_download_url"].as_str(),
                                asset["name"].as_str(),
                            ) {
                                out.push((
                                    release["tag_name"]
                                        .as_str()
                                        .unwrap_or("?")
                                        .to_string(),
                                    url.to_string(),
                                    name.to_string(),
                                ));
                            }
                        }
                        if out.len() >= 3 {
                            break;
                        }
                    }
                }
                if !out.is_empty() {
                    return Ok(out);
                }
                errors.push(format!("no recent release carries a *{suffix} asset"));
            } else {
                errors.push("bad GitHub releases response".to_string());
            }
        }
        Err(e) => errors.push(e),
    }
    // Atom feed fallback.
    let atom = "https://github.com/ggml-org/llama.cpp/releases.atom";
    match fetch_text_any(atom) {
        Ok(text) => {
            let mut out: Vec<(String, String, String)> = Vec::new();
            for part in text.split("releases/tag/").skip(1) {
                let tag: String = part
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
                    .collect();
                // Build tags look like b13267; skip versioned releases.
                if tag.len() > 1
                    && tag.starts_with('b')
                    && tag[1..].chars().all(|c| c.is_ascii_digit())
                    && !out.iter().any(|(t, _, _)| t == &tag)
                {
                    let name = format!("llama-{tag}-{suffix}");
                    let url = format!(
                        "https://github.com/ggml-org/llama.cpp/releases/download/{tag}/{name}"
                    );
                    out.push((tag, url, name));
                }
                if out.len() >= 5 {
                    break;
                }
            }
            if !out.is_empty() {
                applog::info(
                    "llm",
                    &format!("using llama.cpp release feed fallback: {} candidate(s)", out.len()),
                );
                return Ok(out);
            }
            errors.push("no build tags in llama.cpp release feed".to_string());
        }
        Err(e) => errors.push(e),
    }
    Err(format!(
        "cannot find a llama.cpp download: {}",
        errors.join("; ")
    ))
}

pub fn download_server(progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    if let Some(bin) = downloaded_server_bin() {
        applog::info("llm", &format!("llama-server already downloaded: {}", bin.display()));
        return Ok(bin);
    }
    let suffix = server_asset_suffix()?;
    applog::info(
        "llm",
        &format!("looking up latest llama.cpp release asset *{suffix}"),
    );
    // NOTE: /releases/latest is not the newest build (it can point at a
    // versioned release with no binaries), so scan recent releases.
    let candidates = server_candidates(suffix)?;
    let dir = server_install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut last_err = String::new();
    let mut downloaded: Option<(String, std::path::PathBuf, u64)> = None;
    for (tag, url, asset_name) in candidates {
        applog::info("llm", &format!("downloading {asset_name} from llama.cpp {tag}"));
        let archive_path = dir.join(&asset_name);
        match download(&url, &archive_path, progress) {
            Ok(()) => {
                let size = std::fs::metadata(&archive_path).map(|m| m.len()).unwrap_or(0);
                if size >= 1_000_000 {
                    downloaded = Some((asset_name, archive_path, size));
                    break;
                }
                last_err = format!(
                    "downloaded {asset_name} is only {size} bytes — the download looks truncated"
                );
            }
            Err(e) => {
                applog::warn("llm", &format!("download of {asset_name} failed: {e}"));
                last_err = e;
            }
        }
    }
    let (asset_name, archive_path, size) =
        downloaded.ok_or_else(|| format!("llama-server download failed: {last_err}"))?;
    applog::info("llm", &format!("extracting {asset_name} ({size} bytes)"));
    if asset_name.ends_with(".zip") {
        let file = std::fs::File::open(&archive_path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipArchive::new(file)
            .map_err(|e| format!("cannot open downloaded {asset_name}: {e}"))?;
        for i in 0..zip.len() {
            let mut entry = zip
                .by_index(i)
                .map_err(|e| format!("cannot read {asset_name}: {e}"))?;
            let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                continue;
            };
            let dest = dir.join(rel);
            if entry.is_dir() {
                let _ = std::fs::create_dir_all(&dest);
                continue;
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    } else {
        let file = std::fs::File::open(&archive_path).map_err(|e| e.to_string())?;
        let gz = flate2::read::GzDecoder::new(file);
        let mut tar = tar::Archive::new(gz);
        tar.unpack(&dir)
            .map_err(|e| format!("cannot extract {asset_name}: {e}"))?;
    }
    let bin = downloaded_server_bin().ok_or_else(|| {
        format!("extracted {asset_name} but found no llama-server inside it")
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&bin) {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o755);
            let _ = std::fs::set_permissions(&bin, perms);
        }
    }
    applog::info("llm", &format!("llama-server ready: {}", bin.display()));
    Ok(bin)
}

/// Download a file with progress callbacks (bytes_done, bytes_total).
pub fn download(
    url: &str,
    dest: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = dest.with_extension("part");
    if force_system_download() {
        system_download(url, &tmp, progress)?;
        std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
        return Ok(());
    }
    let mut resp = match client(3600).get(url).send() {
        Ok(resp) => resp,
        Err(e) => {
            applog::warn(
                "llm",
                &format!(
                    "direct download failed ({}); retrying via system download tools",
                    error_chain(&e)
                ),
            );
            system_download(url, &tmp, progress).map_err(|se| {
                format!("download failed: {} (system fallback: {se})", error_chain(&e))
            })?;
            std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
            return Ok(());
        }
    };
    if !resp.status().is_success() {
        return Err(format!("download returned {}", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut done: u64 = 0;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = resp.read(&mut buf).map_err(|e| format!("download error: {e}"))?;
        if n == 0 {
            break;
        }
        use std::io::Write;
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, total);
    }
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_quoting() {
        assert_eq!(ps_quote("a'b"), "a''b");
        assert_eq!(ps_quote("plain"), "plain");
    }

    #[test]
    fn strips_thinking() {
        assert_eq!(strip_thinking("<think>reasoning</think>Answer"), "Answer");
        assert_eq!(strip_thinking("plain"), "plain");
    }
}

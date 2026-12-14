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
    // versioned release with no binaries), so scan recent releases and take
    // the first one that actually carries the CPU asset for this platform.
    let api = "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=20";
    let resp = client(60)
        .get(api)
        .header("User-Agent", "llm-wiki-rs")
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| format!("cannot reach GitHub releases: {}", error_chain(&e)))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub releases lookup returned {}", resp.status()));
    }
    let releases: serde_json::Value = resp
        .json()
        .map_err(|e| format!("bad GitHub releases response: {e}"))?;
    let mut found: Option<(String, serde_json::Value)> = None;
    if let Some(list) = releases.as_array() {
        for release in list {
            if release["draft"].as_bool() == Some(true) {
                continue;
            }
            if let Some(asset) = release["assets"].as_array().and_then(|assets| {
                assets.iter().find(|a| {
                    a["name"]
                        .as_str()
                        .map(|n| n.starts_with("llama-") && n.ends_with(suffix))
                        .unwrap_or(false)
                })
            }) {
                found = Some((
                    release["tag_name"].as_str().unwrap_or("?").to_string(),
                    asset.clone(),
                ));
                break;
            }
        }
    }
    let (tag, asset) = found.ok_or_else(|| {
        format!("no recent llama.cpp release carries a *{suffix} asset")
    })?;
    let url = asset["browser_download_url"]
        .as_str()
        .ok_or("llama.cpp asset has no download URL")?
        .to_string();
    let asset_name = asset["name"].as_str().unwrap_or("llama.cpp").to_string();
    applog::info("llm", &format!("downloading {asset_name} from llama.cpp {tag}"));
    let dir = server_install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let archive_path = dir.join(&asset_name);
    download(&url, &archive_path, progress)?;
    let size = std::fs::metadata(&archive_path).map(|m| m.len()).unwrap_or(0);
    if size < 1_000_000 {
        return Err(format!(
            "downloaded {asset_name} is only {size} bytes — the download looks truncated; try again"
        ));
    }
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
    let mut resp = client(3600)
        .get(url)
        .send()
        .map_err(|e| format!("download failed: {e}"))?;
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
    fn strips_thinking() {
        assert_eq!(strip_thinking("<think>reasoning</think>Answer"), "Answer");
        assert_eq!(strip_thinking("plain"), "plain");
    }
}

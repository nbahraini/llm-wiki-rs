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

fn client(timeout_secs: u64) -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs))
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

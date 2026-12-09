//! Telegram access for the GUI app: drives the `llm-wiki-tg` helper
//! process (MTProto via grammers) over JSON-lines stdio. The helper holds
//! the session; this client is a thin synchronous wrapper around it.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub struct TgClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    pub authorized: bool,
}

#[derive(Debug, Clone)]
pub struct TgChat {
    pub id: i64,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone)]
pub struct TgFile {
    pub msg: i64,
    pub name: String,
    pub size: i64,
    pub date: String,
    pub caption: String,
}

/// Find the helper binary: beside this executable, then in PATH.
pub fn find_helper() -> Option<PathBuf> {
    let name = if cfg!(windows) { "llm-wiki-tg.exe" } else { "llm-wiki-tg" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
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

impl TgClient {
    pub fn spawn(api_id: i32, api_hash: &str, session_path: &Path) -> Result<TgClient, String> {
        let helper = find_helper().ok_or_else(|| {
            "llm-wiki-tg helper not found next to the app. It ships with the app; \
             reinstall or build it (cargo build --bin llm-wiki-tg)."
                .to_string()
        })?;
        if let Some(parent) = session_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut child = Command::new(&helper)
            .arg("--api-id")
            .arg(api_id.to_string())
            .arg("--api-hash")
            .arg(api_hash)
            .arg("--session")
            .arg(session_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start Telegram helper: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut client = TgClient {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            authorized: false,
        };
        let ready = client.read_msg()?;
        if ready["ready"].as_bool() != Some(true) {
            let e = ready["error"].as_str().unwrap_or("helper failed to start");
            return Err(e.to_string());
        }
        client.authorized = ready["authorized"].as_bool().unwrap_or(false);
        Ok(client)
    }

    fn read_msg(&mut self) -> Result<Value, String> {
        let mut line = String::new();
        let n = self
            .stdout
            .read_line(&mut line)
            .map_err(|e| format!("telegram helper closed: {e}"))?;
        if n == 0 {
            return Err("telegram helper exited".to_string());
        }
        serde_json::from_str(&line).map_err(|e| format!("bad helper reply: {e}"))
    }

    pub fn call(&mut self, req: Value) -> Result<Value, String> {
        writeln!(self.stdin, "{}", req.to_string()).map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())?;
        let resp = self.read_msg()?;
        if resp["need_password"].as_bool() == Some(true) {
            return Ok(resp);
        }
        if resp["ok"].as_bool() == Some(true) {
            Ok(resp)
        } else {
            Err(resp["error"]
                .as_str()
                .unwrap_or("telegram error")
                .to_string())
        }
    }

    pub fn request_code(&mut self, phone: &str) -> Result<(), String> {
        self.call(json!({"cmd": "request_code", "phone": phone}))?;
        Ok(())
    }

    /// Returns Ok(true) when signed in, Ok(false) when a 2FA password is needed.
    pub fn sign_in(&mut self, code: &str) -> Result<bool, String> {
        let resp = self.call(json!({"cmd": "sign_in", "code": code}))?;
        if resp["need_password"].as_bool() == Some(true) {
            return Ok(false);
        }
        self.authorized = true;
        Ok(true)
    }

    pub fn password(&mut self, password: &str) -> Result<(), String> {
        self.call(json!({"cmd": "password", "password": password}))?;
        self.authorized = true;
        Ok(())
    }

    pub fn dialogs(&mut self) -> Result<Vec<TgChat>, String> {
        let resp = self.call(json!({"cmd": "dialogs"}))?;
        let empty = Vec::new();
        Ok(parse_chats(resp["dialogs"].as_array().unwrap_or(&empty)))
    }

    pub fn resolve(&mut self, username: &str) -> Result<TgChat, String> {
        let resp = self.call(json!({"cmd": "resolve", "username": username}))?;
        let chats = parse_chats(std::slice::from_ref(&resp["chat"]));
        chats.into_iter().next().ok_or_else(|| "not found".to_string())
    }

    pub fn files(&mut self, chat_id: i64, limit: u32) -> Result<Vec<TgFile>, String> {
        let resp = self.call(json!({"cmd": "files", "chat": chat_id, "limit": limit}))?;
        let mut out = Vec::new();
        if let Some(arr) = resp["files"].as_array() {
            for f in arr {
                out.push(TgFile {
                    msg: f["msg"].as_i64().unwrap_or(0),
                    name: f["name"].as_str().unwrap_or("file").to_string(),
                    size: f["size"].as_i64().unwrap_or(0),
                    date: f["date"].as_str().unwrap_or("").to_string(),
                    caption: f["caption"].as_str().unwrap_or("").to_string(),
                });
            }
        }
        Ok(out)
    }

    pub fn download(&mut self, chat_id: i64, msg: i64, dest: &Path) -> Result<(), String> {
        self.call(json!({
            "cmd": "download", "chat": chat_id, "msg": msg,
            "dest": dest.to_string_lossy(),
        }))?;
        Ok(())
    }
}

impl Drop for TgClient {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "{}", json!({"cmd": "quit"}));
        let _ = self.stdin.flush();
        let _ = self.child.kill();
    }
}

fn parse_chats(v: &[Value]) -> Vec<TgChat> {
    // Accepts either an array under a key (already unwrapped by caller for
    // dialogs) — this helper is used with slices of chat objects.
    let mut out = Vec::new();
    for c in v {
        if c.is_array() {
            if let Some(arr) = c.as_array() {
                out.extend(parse_chats(arr));
            }
            continue;
        }
        out.push(TgChat {
            id: c["id"].as_i64().unwrap_or(0),
            name: c["name"].as_str().unwrap_or("").to_string(),
            kind: c["kind"].as_str().unwrap_or("").to_string(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chats() {
        let v = serde_json::json!([
            {"id": 1, "name": "Saved Messages", "kind": "saved"},
            {"id": 2, "name": "Dev Books", "kind": "channel"}
        ]);
        let chats = parse_chats(v.as_array().unwrap());
        assert_eq!(chats.len(), 2);
        assert_eq!(chats[0].kind, "saved");
    }
}

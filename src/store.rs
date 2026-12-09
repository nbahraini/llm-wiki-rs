//! Project storage: the on-disk layout follows the original LLM Wiki —
//! raw/sources/ (immutable), wiki/ (LLM-generated), purpose.md, schema.md,
//! index.md, log.md, plus .llmwiki/ for cache, settings and conversations.

use crate::model::{parse_page, WikiPage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_PURPOSE: &str = "# Purpose\n\n## Goals\n- Build a personal knowledge base from my documents.\n\n## Key Questions\n- What are the main ideas in my sources, and how do they connect?\n\n## Scope\n- Everything I add under raw/sources/.\n";
pub const DEFAULT_SCHEMA: &str = "# Wiki Schema\n\n## Structure\n- wiki/sources/ — one summary page per raw source\n- wiki/entities/ — people, organizations, tools, works\n- wiki/concepts/ — ideas, methods, theories\n- wiki/overview.md — global summary, regenerated on ingest\n\n## Rules\n- Every wiki page has YAML frontmatter: title, type, sources[].\n- Cross-reference with [[Wikilinks]].\n- A page's `sources` must name the raw source files it came from.\n- Write in the language of the source document.\n";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// OpenAI-compatible base URL of the chat endpoint.
    pub base_url: String,
    pub model_label: String,
    /// Path to the GGUF model used when auto-launching llama-server.
    pub model_path: String,
    /// Path to the llama-server binary (empty = search PATH / beside the app).
    pub server_bin: String,
    pub ctx_size: u32,
    pub port: u16,
    // Telegram (personal account, via the llm-wiki-tg helper).
    #[serde(default)]
    pub tg_api_id: i32,
    #[serde(default)]
    pub tg_api_hash: String,
    #[serde(default)]
    pub tg_phone: String,
    // Private FTP server (the user's own).
    #[serde(default)]
    pub ftp_host: String,
    #[serde(default = "default_ftp_port")]
    pub ftp_port: u16,
    #[serde(default)]
    pub ftp_user: String,
    #[serde(default)]
    pub ftp_password: String,
    #[serde(default)]
    pub ftp_path: String,
}

fn default_ftp_port() -> u16 {
    21
}
impl Default for Settings {
    fn default() -> Self {
        Settings {
            base_url: "http://127.0.0.1:18080/v1".to_string(),
            model_label: "qwen3.5-4b".to_string(),
            model_path: String::new(),
            server_bin: String::new(),
            ctx_size: 8192,
            port: 18080,
            tg_api_id: 0,
            tg_api_hash: String::new(),
            tg_phone: String::new(),
            ftp_host: String::new(),
            ftp_port: 21,
            ftp_user: String::new(),
            ftp_password: String::new(),
            ftp_path: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CacheEntry {
    pub source: String,
    pub pages: Vec<String>,
    pub date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Conversation {
    pub title: String,
    pub messages: Vec<ChatMsg>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMsg {
    pub role: String, // user | assistant
    pub content: String,
}

pub struct Project {
    pub root: PathBuf,
}

pub fn today() -> String {
    // Days since epoch → civil date (Howard Hinnant's algorithm).
    let days = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 86400)
        .unwrap_or(0)) as i64;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}", y, m, d)
}

impl Project {
    pub fn create(root: &Path) -> std::io::Result<Project> {
        for dir in [
            "raw/sources",
            "wiki/entities",
            "wiki/concepts",
            "wiki/sources",
            ".llmwiki",
        ] {
            std::fs::create_dir_all(root.join(dir))?;
        }
        let p = Project { root: root.to_path_buf() };
        if !root.join("purpose.md").exists() {
            p.write_rel("purpose.md", DEFAULT_PURPOSE)?;
        }
        if !root.join("schema.md").exists() {
            p.write_rel("schema.md", DEFAULT_SCHEMA)?;
        }
        if !root.join("wiki/overview.md").exists() {
            p.write_rel(
                "wiki/overview.md",
                "---\ntitle: Overview\ntype: overview\nsources: []\n---\n\n# Overview\n\nThis wiki is empty. Add sources and ingest them.\n",
            )?;
        }
        if !root.join("log.md").exists() {
            p.write_rel("log.md", &format!("# Log\n\n## [{}] create | Project created\n", today()))?;
        }
        p.rebuild_index()?;
        Ok(p)
    }

    pub fn is_project(root: &Path) -> bool {
        root.join("wiki").is_dir() && root.join("raw/sources").is_dir()
    }

    pub fn open(root: &Path) -> Project {
        Project { root: root.to_path_buf() }
    }

    pub fn read_rel(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(rel)).ok()
    }

    pub fn write_rel(&self, rel: &str, content: &str) -> std::io::Result<()> {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)
    }

    pub fn purpose(&self) -> String {
        self.read_rel("purpose.md").unwrap_or_default()
    }
    pub fn schema(&self) -> String {
        self.read_rel("schema.md").unwrap_or_default()
    }

    /// Relative paths of raw sources, sorted.
    pub fn list_sources(&self) -> Vec<String> {
        let mut out = Vec::new();
        let dir = self.root.join("raw/sources");
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if let Ok(rel) = p.strip_prefix(&self.root) {
                        out.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// All wiki pages (parsed), sorted by path.
    pub fn list_pages(&self) -> Vec<WikiPage> {
        let mut out = Vec::new();
        let dir = self.root.join("wiki");
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.extension().map(|x| x == "md").unwrap_or(false) {
                        if let Ok(text) = std::fs::read_to_string(&p) {
                            if let Ok(rel) = p.strip_prefix(&self.root) {
                                out.push(parse_page(
                                    &rel.to_string_lossy().replace('\\', "/"),
                                    &text,
                                ));
                            }
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        out
    }

    pub fn rebuild_index(&self) -> std::io::Result<()> {
        let pages = self.list_pages();
        let mut s = String::from("# Index\n\n");
        for kind in ["source", "entity", "concept", "overview", "other"] {
            let group: Vec<&WikiPage> = pages.iter().filter(|p| p.page_type == kind).collect();
            if group.is_empty() {
                continue;
            }
            s.push_str(&format!("## {}s\n\n", kind));
            for p in group {
                let first = p
                    .body
                    .lines()
                    .map(|l| l.trim())
                    .find(|l| !l.is_empty() && !l.starts_with('#'))
                    .unwrap_or("");
                let brief: String = first.chars().take(110).collect();
                s.push_str(&format!("- [[{}]] — {}\n", p.title, brief));
            }
            s.push('\n');
        }
        self.write_rel("index.md", &s)
    }

    pub fn append_log(&self, kind: &str, msg: &str) {
        let entry = format!("\n## [{}] {} | {}\n", today(), kind, msg);
        if let Some(mut log) = self.read_rel("log.md") {
            log.push_str(&entry);
            let _ = self.write_rel("log.md", &log);
        }
    }

    // ---- .llmwiki state ----

    fn state_path(&self, name: &str) -> PathBuf {
        self.root.join(".llmwiki").join(name)
    }

    pub fn load_settings(&self) -> Settings {
        self.read_rel(".llmwiki/settings.json")
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
    pub fn save_settings(&self, s: &Settings) {
        if let Ok(t) = serde_json::to_string_pretty(s) {
            let _ = self.write_rel(".llmwiki/settings.json", &t);
        }
    }

    pub fn load_cache(&self) -> BTreeMap<String, CacheEntry> {
        self.read_rel(".llmwiki/ingest-cache.json")
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
    pub fn save_cache(&self, c: &BTreeMap<String, CacheEntry>) {
        if let Ok(t) = serde_json::to_string_pretty(c) {
            let _ = self.write_rel(".llmwiki/ingest-cache.json", &t);
        }
    }

    pub fn load_conversations(&self) -> Vec<Conversation> {
        self.read_rel(".llmwiki/conversations.json")
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
    pub fn save_conversations(&self, c: &[Conversation]) {
        if let Ok(t) = serde_json::to_string_pretty(c) {
            let _ = self.write_rel(".llmwiki/conversations.json", &t);
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

/// Extract readable text from a source file by extension.
pub fn extract_text(path: &Path) -> Result<String, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "txt" | "md" | "markdown" | "csv" | "json" | "log" | "org" => {
            std::fs::read_to_string(path).map_err(|e| format!("read error: {e}"))
        }
        "pdf" => {
            let bytes = std::fs::read(path).map_err(|e| format!("read error: {e}"))?;
            let result = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes));
            match result {
                Ok(Ok(t)) => Ok(t),
                Ok(Err(e)) => Err(format!("PDF parse error: {e}")),
                Err(_) => Err("PDF parser panicked on this file".to_string()),
            }
        }
        _ => Err(format!("unsupported format .{ext} (supported: txt, md, pdf, csv, json, org)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_roundtrip() {
        let dir = std::env::temp_dir().join("llmwiki-test-proj");
        let _ = std::fs::remove_dir_all(&dir);
        let p = Project::create(&dir).unwrap();
        assert!(Project::is_project(&dir));
        p.write_rel("raw/sources/a.txt", "hello").unwrap();
        assert_eq!(p.list_sources(), vec!["raw/sources/a.txt".to_string()]);
        p.write_rel(
            "wiki/entities/x.md",
            "---\ntitle: X\ntype: entity\nsources: [a.txt]\n---\n\nBody [[Y]].\n",
        )
        .unwrap();
        let pages = p.list_pages();
        assert!(pages.iter().any(|pg| pg.title == "X"));
        assert_eq!(sha256_hex(b"hello").len(), 64);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

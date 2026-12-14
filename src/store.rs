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
    /// Local directory connected for recursive import.
    #[serde(default)]
    pub import_dir: String,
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
            import_dir: String::new(),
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
        "epub" => extract_epub_text(path),
        "docx" => extract_docx_text(path),
        "pptx" => extract_pptx_text(path),
        "xlsx" => extract_xlsx_text(path),
        "svg" => {
            let xml = std::fs::read_to_string(path).map_err(|e| format!("read error: {e}"))?;
            let text = xml_to_text(&xml);
            if text.trim().is_empty() {
                Err("SVG contained no readable text".to_string())
            } else {
                Ok(text)
            }
        }
        _ => Err(format!(
            "unsupported format .{ext} (supported: txt, md, pdf, csv, json, org, epub, docx, pptx, xlsx, svg)"
        )),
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

    #[test]
    fn extracts_epub_and_docx_text() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("llmwiki-zipdocs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let docx = dir.join("book.docx");
        {
            let file = std::fs::File::create(&docx).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("word/document.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"<w:document><w:body><w:p><w:r><w:t>Ownership &amp; borrowing</w:t></w:r></w:p></w:body></w:document>")
                .unwrap();
            zip.finish().unwrap();
        }
        assert!(extract_text(&docx).unwrap().contains("Ownership & borrowing"));

        let epub = dir.join("book.epub");
        {
            let file = std::fs::File::create(&epub).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("OEBPS/ch1.xhtml", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"<html><body><h1>Chapter One</h1><p>Graph search works.</p><script>ignore()</script></body></html>")
                .unwrap();
            zip.finish().unwrap();
        }
        let text = extract_text(&epub).unwrap();
        assert!(text.contains("Chapter One"));
        assert!(text.contains("Graph search works."));
        assert!(!text.contains("ignore()"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}


fn read_zip_entry(
    archive: &mut zip::ZipArchive<std::io::Cursor<Vec<u8>>>,
    name: &str,
) -> Option<String> {
    use std::io::Read;
    let mut file = archive.by_name(name).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).to_string())
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<std::io::Cursor<Vec<u8>>>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read error: {e}"))?;
    zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("cannot open zip-based document: {e}"))
}

fn extract_pptx_text(path: &Path) -> Result<String, String> {
    let mut archive = open_zip(path)?;
    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
        .filter(|name| {
            let lower = name.to_lowercase();
            lower.starts_with("ppt/slides/slide") && lower.ends_with(".xml")
        })
        .collect();
    // Numeric slide order (slide2 before slide10).
    names.sort_by_key(|name| {
        name.chars()
            .filter(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    });
    let mut out = String::new();
    for name in names {
        if let Some(xml) = read_zip_entry(&mut archive, &name) {
            let text = xml_to_text(&xml);
            if !text.trim().is_empty() {
                out.push_str(&text);
                out.push_str("\n\n");
            }
        }
    }
    if out.trim().is_empty() {
        Err("PPTX contained no readable slide text".to_string())
    } else {
        Ok(out)
    }
}

fn extract_xlsx_text(path: &Path) -> Result<String, String> {
    let mut archive = open_zip(path)?;
    let mut out = String::new();
    // Shared strings hold most cell text; sheet XML holds inline strings/numbers.
    if let Some(xml) = read_zip_entry(&mut archive, "xl/sharedStrings.xml") {
        out.push_str(&xml_to_text(&xml));
        out.push('\n');
    }
    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
        .filter(|name| {
            let lower = name.to_lowercase();
            lower.starts_with("xl/worksheets/sheet") && lower.ends_with(".xml")
        })
        .collect();
    names.sort();
    for name in names {
        if let Some(xml) = read_zip_entry(&mut archive, &name) {
            // Inline strings only; shared-string indexes would add noise numbers.
            let mut rest = xml.as_str();
            while let Some(start) = rest.find("<is>") {
                let Some(end_rel) = rest[start..].find("</is>") else { break };
                let chunk = &rest[start..start + end_rel + 5];
                out.push_str(&xml_to_text(chunk));
                out.push('\n');
                rest = &rest[start + end_rel + 5..];
            }
        }
    }
    if out.trim().is_empty() {
        Err("XLSX contained no readable cell text".to_string())
    } else {
        Ok(out)
    }
}

fn extract_docx_text(path: &Path) -> Result<String, String> {
    let mut archive = open_zip(path)?;
    let xml = read_zip_entry(&mut archive, "word/document.xml")
        .ok_or_else(|| "DOCX has no word/document.xml".to_string())?;
    let text = xml_to_text(&xml);
    if text.trim().is_empty() {
        Err("DOCX contained no readable text".to_string())
    } else {
        Ok(text)
    }
}

fn extract_epub_text(path: &Path) -> Result<String, String> {
    let mut archive = open_zip(path)?;
    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
        .filter(|name| {
            let lower = name.to_lowercase();
            (lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm"))
                && !lower.ends_with("nav.xhtml")
                && !lower.ends_with("toc.xhtml")
        })
        .collect();
    names.sort();
    let mut out = String::new();
    for name in names {
        if let Some(html) = read_zip_entry(&mut archive, &name) {
            let text = xml_to_text(&html);
            if !text.trim().is_empty() {
                out.push_str(&text);
                out.push_str("\n\n");
            }
        }
    }
    if out.trim().is_empty() {
        Err("EPUB contained no readable XHTML text".to_string())
    } else {
        Ok(out)
    }
}

/// Small dependency-free XHTML/XML-to-text conversion for EPUB and DOCX.
/// It preserves paragraph breaks and decodes the common XML entities.
fn xml_to_text(xml: &str) -> String {
    let mut prepared = xml.to_string();
    for tag in ["</p>", "</w:p>", "</div>", "</li>", "</h1>", "</h2>", "</h3>", "</h4>", "</tr>"] {
        prepared = prepared.replace(tag, "\n");
    }
    prepared = prepared.replace("<br/>", "\n").replace("<br />", "\n");

    // Drop script/style bodies before stripping tags.
    for tag in ["script", "style"] {
        loop {
            let lower = prepared.to_lowercase();
            let Some(start) = lower.find(&format!("<{tag}")) else { break };
            let Some(end_rel) = lower[start..].find(&format!("</{tag}>")) else { break };
            let end = start + end_rel + tag.len() + 3;
            prepared.replace_range(start..end, " ");
        }
    }

    let mut out = String::new();
    let mut in_tag = false;
    for ch in prepared.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }

    let decoded = decode_xml_entities(&out);
    let mut lines: Vec<String> = Vec::new();
    for line in decoded.lines() {
        let clean = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() {
            if lines.last().map(|l: &String| !l.is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
        } else {
            lines.push(clean);
        }
    }
    lines.join("\n").trim().to_string()
}

fn decode_xml_entities(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        if end > 12 {
            out.push('&');
            rest = &tail[1..];
            continue;
        }
        let entity = &tail[1..end];
        let replacement = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(c) = replacement {
            out.push(c);
        } else {
            out.push_str(&tail[..=end]);
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

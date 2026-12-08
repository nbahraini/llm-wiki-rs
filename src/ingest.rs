//! Two-step chain-of-thought ingest (as in the original):
//! Step 1 — analysis: entities, concepts, arguments, connections, contradictions.
//! Step 2 — generation: wiki pages emitted in a strict ===FILE=== format.
//! Plus the SHA256 incremental cache, a guaranteed source-summary fallback,
//! and app-maintained index.md / log.md / overview.md.

use crate::llm;
use crate::model::{render_frontmatter, slugify};
use crate::store::{extract_text, sha256_hex, CacheEntry, Project};
use std::collections::BTreeMap;

const CHUNK: usize = 9000;

fn char_chunks(text: &str, size: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if cur.len() >= size && (ch == '\n' || ch == ' ' || ch == '.') {
            chunks.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        chunks.push(cur);
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    chunks
}

pub struct IngestOutcome {
    pub pages: Vec<String>,
    pub skipped: bool,
    pub message: String,
}

/// Parse the generation step's ===FILE: path=== … ===END=== blocks.
pub fn parse_generated_files(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("===FILE:") {
        let after = &rest[start + 8..];
        let Some(nl) = after.find('\n') else { break };
        let raw_path = after[..nl].trim().trim_end_matches('=').trim().to_string();
        let body_start = start + 8 + nl;
        let tail = &rest[body_start..];
        let end = tail.find("===END===").unwrap_or(tail.len());
        let mut content = tail[..end].to_string();
        if let Some(stripped) = content.strip_prefix('\n') {
            content = stripped.to_string();
        }
        // Strip a wrapping code fence if the model added one.
        let t = content.trim_start();
        if t.starts_with("```") {
            if let Some(first_nl) = t.find('\n') {
                let inner = &t[first_nl + 1..];
                if let Some(close) = inner.rfind("```") {
                    content = inner[..close].to_string();
                }
            }
        }
        out.push((raw_path, content.trim().to_string()));
        rest = &tail[end.min(tail.len())..];
    }
    out
}

/// Only allow writes under wiki/, .md only, no traversal.
fn sanitize_rel(path: &str) -> Option<String> {
    let p = path.trim().trim_matches('/').replace('\\', "/");
    if p.contains("..") || !p.starts_with("wiki/") || !p.ends_with(".md") {
        return None;
    }
    Some(p)
}

pub fn ingest_source(
    project: &Project,
    cfg: &crate::store::Settings,
    source_rel: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<IngestOutcome, String> {
    let abs = project.root.join(source_rel);
    let bytes = std::fs::read(&abs).map_err(|e| format!("cannot read source: {e}"))?;
    let hash = sha256_hex(&bytes);
    let mut cache = project.load_cache();
    if let Some(entry) = cache.get(&hash) {
        let all_exist = entry
            .pages
            .iter()
            .all(|p| project.root.join(p).exists());
        if all_exist {
            return Ok(IngestOutcome {
                pages: entry.pages.clone(),
                skipped: true,
                message: format!("unchanged (SHA256 cache hit, {} pages)", entry.pages.len()),
            });
        }
    }

    progress("Extracting text…");
    let text = extract_text(&abs)?;
    if text.trim().len() < 40 {
        return Err("source has almost no extractable text".to_string());
    }
    let file_name = source_rel.rsplit('/').next().unwrap_or(source_rel).to_string();
    let purpose = project.purpose();
    let pages_now = project.list_pages();
    let catalog: Vec<String> = pages_now
        .iter()
        .map(|p| format!("[{}] {}", p.page_type, p.title))
        .collect();
    let catalog_str = if catalog.is_empty() {
        "(wiki is empty)".to_string()
    } else {
        catalog.join("\n")
    };

    // ---- Step 1: analysis (chunked for long sources) ----
    let chunks = char_chunks(&text, CHUNK);
    let mut analyses = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        progress(&format!("Step 1/2 — analyzing part {} of {}…", i + 1, chunks.len()));
        let user = format!(
            "Wiki purpose:\n{purpose}\n\nExisting wiki pages:\n{catalog_str}\n\nAnalyze this source document (file: {file_name}, part {} of {}).\n\
             List:\n1. Key entities (people, organizations, tools, works)\n2. Key concepts (ideas, methods, theories)\n\
             3. Main arguments and facts\n4. Connections to existing wiki pages\n5. Contradictions or tensions with existing knowledge\n\
             Be factual and specific. Do not invent anything not in the text.\n\n--- SOURCE ---\n{chunk}",
            i + 1,
            chunks.len()
        );
        let a = llm::chat(
            cfg,
            "You are the analysis step of a wiki-building system. Output only the structured analysis.",
            &user,
            1500,
        )?;
        analyses.push(a);
    }
    let analysis = analyses.join("\n\n");

    // ---- Step 2: generation ----
    progress("Step 2/2 — generating wiki pages…");
    let source_excerpt: String = text.chars().take(CHUNK).collect();
    let gen_user = format!(
        "Wiki purpose:\n{purpose}\n\nAnalysis of the source \"{file_name}\":\n{analysis}\n\nSource excerpt:\n{source_excerpt}\n\n\
         Existing wiki pages:\n{catalog_str}\n\n\
         Now generate the wiki pages for this source. Rules:\n\
         - One source summary page at wiki/sources/{slug}.md (type: source)\n\
         - One page per important entity at wiki/entities/<slug>.md (type: entity)\n\
         - One page per important concept at wiki/concepts/<slug>.md (type: concept)\n\
         - Create at most 8 pages. Merge into an existing page's topic instead of duplicating it.\n\
         - Every page starts with frontmatter exactly like:\n---\ntitle: Page Title\ntype: entity\nsources: [\"{file_name}\"]\n---\n\
         - Use [[Wikilinks]] to link related pages by their exact titles.\n\
         - Write in the same language as the source. Be factual; use only the analysis and excerpt.\n\n\
         Output format — repeat this block for every page, nothing else:\n\
         ===FILE: wiki/entities/example.md===\n<full page content>\n===END===",
        slug = slugify(&file_name.trim_end_matches(".md").trim_end_matches(".txt").trim_end_matches(".pdf"))
    );
    let generated = llm::chat(
        cfg,
        "You are the generation step of a wiki-building system. Output only ===FILE=== blocks.",
        &gen_user,
        4000,
    )?;

    let files = parse_generated_files(&generated);
    let mut written: Vec<String> = Vec::new();
    for (path, content) in files {
        if let Some(rel) = sanitize_rel(&path) {
            if content.trim().len() < 30 {
                continue;
            }
            if project.write_rel(&rel, &content).is_ok() {
                written.push(rel);
            }
        }
    }

    // Guaranteed source summary (the original's fallback): build it from the analysis.
    let summary_rel = format!(
        "wiki/sources/{}.md",
        slugify(file_name.trim_end_matches(".md").trim_end_matches(".txt").trim_end_matches(".pdf"))
    );
    if !written.contains(&summary_rel) {
        let title = file_name.clone();
        let mut content = render_frontmatter(&title, "source", &[file_name.clone()]);
        content.push_str(&format!("# {}\n\n## Analysis\n\n{}\n", title, analysis));
        if project.write_rel(&summary_rel, &content).is_ok() {
            written.push(summary_rel.clone());
        }
    }
    if written.is_empty() {
        return Err("the model produced no usable pages".to_string());
    }

    // overview.md — best-effort refresh with one short call.
    progress("Updating overview…");
    let titles: Vec<String> = project
        .list_pages()
        .iter()
        .map(|p| format!("- [[{}]] ({})", p.title, p.page_type))
        .collect();
    if let Ok(overview_body) = llm::chat(
        cfg,
        "You maintain the overview page of a personal wiki. Output only markdown body text, no frontmatter.",
        &format!(
            "Wiki purpose:\n{purpose}\n\nAll wiki pages now:\n{}\n\nWrite a concise overview (a few short paragraphs plus a bullet list of the main themes) of what this wiki currently covers.",
            titles.join("\n")
        ),
        900,
    ) {
        let mut content = render_frontmatter("Overview", "overview", &[]);
        content.push_str("# Overview\n\n");
        content.push_str(&overview_body);
        content.push('\n');
        let _ = project.write_rel("wiki/overview.md", &content);
    }

    autolink(project);

    cache.insert(
        hash,
        CacheEntry {
            source: source_rel.to_string(),
            pages: written.clone(),
            date: crate::store::today(),
        },
    );
    project.save_cache(&cache);
    let _ = project.rebuild_index();
    project.append_log("ingest", &format!("{} → {} pages", file_name, written.len()));

    Ok(IngestOutcome {
        pages: written.clone(),
        skipped: false,
        message: format!("{} pages written", written.len()),
    })
}

/// Deterministic auto-linking: small local models often skip [[wikilinks]],
/// so the app guarantees them — the first mention of another page's title in
/// a page body is wrapped in [[...]]. Frontmatter and existing links are
/// left untouched, and a page never links to itself.
pub fn autolink(project: &Project) {
    let pages = project.list_pages();
    let mut titles: Vec<(String, String)> = pages
        .iter()
        .map(|p| (p.title.clone(), p.rel_path.clone()))
        .collect();
    titles.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    for page in &pages {
        let Some(raw) = project.read_rel(&page.rel_path) else { continue };
        let (head, body) = match raw.find("\n---") {
            Some(end) if raw.starts_with("---") => {
                let split = end + 4;
                (raw[..split].to_string(), raw[split..].to_string())
            }
            _ => (String::new(), raw.clone()),
        };
        let mut new_body = body.clone();
        for (title, rel) in &titles {
            if rel == &page.rel_path || title.len() < 3 {
                continue;
            }
            if new_body.contains(&format!("[[{title}]]")) {
                continue;
            }
            if let Some(pos) = new_body.to_lowercase().find(&title.to_lowercase()) {
                // Skip if this occurrence is already inside a [[...]] link.
                let before = &new_body[..pos];
                if before.matches("[[").count() > before.matches("]]").count() {
                    continue;
                }
                let original = new_body[pos..pos + title.len()].to_string();
                let replacement = if original == *title {
                    format!("[[{title}]]")
                } else {
                    format!("[[{title}|{original}]]")
                };
                new_body.replace_range(pos..pos + title.len(), &replacement);
            }
        }
        if new_body != body {
            let _ = project.write_rel(&page.rel_path, &format!("{head}{new_body}"));
        }
    }
}

/// Lint: orphan pages, broken wikilinks, pages without sources.
pub fn lint(project: &Project) -> Vec<String> {
    let pages = project.list_pages();
    let g = crate::graph::build_graph(&pages);
    let mut issues = Vec::new();
    let titles: std::collections::HashSet<String> = pages
        .iter()
        .map(|p| p.title.to_lowercase())
        .collect();
    for (i, p) in pages.iter().enumerate() {
        if g.nodes[i].degree == 0 && p.page_type != "overview" {
            issues.push(format!("Orphan page: [[{}]] ({}) has no links", p.title, p.rel_path));
        }
        if p.sources.is_empty() && p.page_type != "overview" {
            issues.push(format!("No sources: [[{}]] lists no raw sources", p.title));
        }
        for link in &p.links {
            if !titles.contains(&link.to_lowercase()) {
                issues.push(format!("Broken link: [[{}]] → [[{}]] (target missing)", p.title, link));
            }
        }
    }
    if issues.is_empty() {
        issues.push("No issues found — the wiki is healthy.".to_string());
    }
    issues
}

pub type SharedCache = BTreeMap<String, CacheEntry>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autolink_wraps_titles() {
        let dir = std::env::temp_dir().join("llmwiki-autolink-test");
        let _ = std::fs::remove_dir_all(&dir);
        let p = Project::create(&dir).unwrap();
        p.write_rel(
            "wiki/entities/luhmann.md",
            "---\ntitle: Niklas Luhmann\ntype: entity\nsources: [s.txt]\n---\n\nHe built the Zettelkasten method.\n",
        )
        .unwrap();
        p.write_rel(
            "wiki/concepts/zettelkasten.md",
            "---\ntitle: Zettelkasten\ntype: concept\nsources: [s.txt]\n---\n\nA slip box.\n",
        )
        .unwrap();
        autolink(&p);
        let text = p.read_rel("wiki/entities/luhmann.md").unwrap();
        assert!(text.contains("[[Zettelkasten]] method"), "got: {text}");
        assert!(text.contains("title: Niklas Luhmann"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_generated_files() {
        let text = "preamble\n===FILE: wiki/entities/rust.md===\n---\ntitle: Rust\ntype: entity\nsources: [\"a.txt\"]\n---\n\nBody [[Cargo]].\n===END===\n===FILE: ../evil.md===\nx\n===END===";
        let files = parse_generated_files(text);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "wiki/entities/rust.md");
        assert!(files[0].1.starts_with("---"), "content must start with frontmatter");
        assert!(files[0].1.contains("Body [[Cargo]]"));
        assert!(sanitize_rel("../evil.md").is_none());
        assert!(sanitize_rel("wiki/entities/rust.md").is_some());
        assert!(sanitize_rel("raw/sources/x.md").is_none());
    }
}

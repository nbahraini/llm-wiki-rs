//! Persistent extracted-text index over the raw sources.
//!
//! A real library can hold thousands of PDFs. Extracting their text on every
//! search (or inside the UI thread) makes Search/Chat look frozen, so text is
//! extracted once, in the background, into `.llmwiki/text-index/` and reused.
//! Search and Chat then read the cache; documents that are not indexed yet
//! still match by file name, and the UI reports indexing progress honestly.

use crate::applog;
use crate::store::{extract_text, sha256_hex, Project};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const MAX_INDEX_BYTES: u64 = 50 * 1024 * 1024;
const MAX_TEXT_CHARS: usize = 1_500_000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct IndexEntry {
    size: u64,
    mtime: u64,
    /// File inside .llmwiki/text-index/ holding the extracted text.
    text_file: String,
    chars: usize,
    #[serde(default)]
    error: String,
}

#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    pub total: usize,
    pub indexed: usize,
    pub pending: usize,
    pub errors: usize,
    pub skipped_large: usize,
}

impl IndexStats {
    pub fn summary(&self) -> String {
        format!(
            "text index: {}/{} documents indexed, {} pending, {} errors, {} skipped over 50 MB",
            self.indexed, self.total, self.pending, self.errors, self.skipped_large
        )
    }
}

fn index_dir(project: &Project) -> PathBuf {
    project.root.join(".llmwiki").join("text-index")
}

fn manifest_path(project: &Project) -> PathBuf {
    index_dir(project).join("manifest.json")
}

fn load_manifest(project: &Project) -> BTreeMap<String, IndexEntry> {
    std::fs::read_to_string(manifest_path(project))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_manifest(project: &Project, manifest: &BTreeMap<String, IndexEntry>) {
    let _ = std::fs::create_dir_all(index_dir(project));
    if let Ok(t) = serde_json::to_string(manifest) {
        let _ = std::fs::write(manifest_path(project), t);
    }
}

fn file_stamp(project: &Project, rel: &str) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(project.root.join(rel)).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

fn supported_sources(project: &Project) -> Vec<String> {
    project
        .list_sources()
        .into_iter()
        .filter(|rel| crate::folder_import::is_supported_rel(rel))
        .collect()
}

/// Index state without extracting anything.
pub fn status(project: &Project) -> IndexStats {
    let manifest = load_manifest(project);
    let mut stats = IndexStats::default();
    for rel in supported_sources(project) {
        stats.total += 1;
        let Some((size, mtime)) = file_stamp(project, &rel) else {
            stats.errors += 1;
            continue;
        };
        if size > MAX_INDEX_BYTES {
            stats.skipped_large += 1;
            continue;
        }
        match manifest.get(&rel) {
            Some(e) if e.size == size && e.mtime == mtime => {
                if e.error.is_empty() {
                    stats.indexed += 1;
                } else {
                    stats.errors += 1;
                }
            }
            _ => stats.pending += 1,
        }
    }
    stats
}

/// Extract text for every pending document. Runs on a background thread;
/// `progress(done, total, current_rel)` is called as work proceeds, naming
/// the document being extracted so the status bar can show real activity.
/// Safe to re-run:
/// unchanged documents are skipped, changed ones are re-extracted, and
/// duplicate documents share one cached text file.
pub fn build(
    project: &Project,
    progress: &mut dyn FnMut(usize, usize, &str),
) -> IndexStats {
    let _ = std::fs::create_dir_all(index_dir(project));
    let mut manifest = load_manifest(project);
    let sources = supported_sources(project);
    // Drop manifest rows for sources that no longer exist.
    let live: std::collections::HashSet<&String> = sources.iter().collect();
    manifest.retain(|rel, _| live.contains(rel));
    // text hash -> cached file, for duplicate documents.
    let mut by_text_hash: BTreeMap<String, String> = BTreeMap::new();
    for e in manifest.values() {
        if e.error.is_empty() && !e.text_file.is_empty() {
            by_text_hash
                .entry(e.text_file.trim_end_matches(".txt").to_string())
                .or_insert_with(|| e.text_file.clone());
        }
    }

    let todo: Vec<String> = sources
        .iter()
        .filter(|rel| match (file_stamp(project, rel), manifest.get(*rel)) {
            (Some((size, mtime)), Some(e)) => {
                size <= MAX_INDEX_BYTES && (e.size != size || e.mtime != mtime)
            }
            (Some((size, _)), None) => size <= MAX_INDEX_BYTES,
            _ => false,
        })
        .cloned()
        .collect();
    let total = todo.len();
    applog::info(
        "index",
        &format!("text index build started: {total} document(s) to extract"),
    );
    for (i, rel) in todo.iter().enumerate() {
        progress(i, total, rel);
        let Some((size, mtime)) = file_stamp(project, rel) else {
            continue;
        };
        let abs = project.root.join(rel);
        match extract_text(&abs) {
            Ok(text) => {
                let capped: String = text.chars().take(MAX_TEXT_CHARS).collect();
                let hash = sha256_hex(capped.as_bytes());
                let text_file = format!("{hash}.txt");
                if !by_text_hash.contains_key(&hash) {
                    let dest = index_dir(project).join(&text_file);
                    if !dest.exists() {
                        if let Err(e) = std::fs::write(&dest, &capped) {
                            applog::warn("index", &format!("cannot write text cache for {rel}: {e}"));
                            continue;
                        }
                    }
                    by_text_hash.insert(hash, text_file.clone());
                }
                manifest.insert(
                    rel.clone(),
                    IndexEntry {
                        size,
                        mtime,
                        text_file,
                        chars: capped.chars().count(),
                        error: String::new(),
                    },
                );
            }
            Err(e) => {
                applog::warn("index", &format!("cannot extract text from {rel}: {e}"));
                manifest.insert(
                    rel.clone(),
                    IndexEntry {
                        size,
                        mtime,
                        text_file: String::new(),
                        chars: 0,
                        error: e,
                    },
                );
            }
        }
        if i % 25 == 24 {
            save_manifest(project, &manifest);
        }
    }
    progress(total, total, "");
    save_manifest(project, &manifest);
    let stats = status(project);
    applog::info("index", &format!("text index build finished: {}", stats.summary()));
    stats
}

/// Cached extracted text for one source, if indexed and still current.
pub fn cached_text(project: &Project, rel: &str) -> Option<String> {
    let manifest = load_manifest(project);
    cached_text_with(project, &manifest, rel)
}

fn cached_text_with(
    project: &Project,
    manifest: &BTreeMap<String, IndexEntry>,
    rel: &str,
) -> Option<String> {
    let entry = manifest.get(rel)?;
    if !entry.error.is_empty() || entry.text_file.is_empty() {
        return None;
    }
    let (size, mtime) = file_stamp(project, rel)?;
    if entry.size != size || entry.mtime != mtime {
        return None;
    }
    std::fs::read_to_string(index_dir(project).join(&entry.text_file)).ok()
}

/// All indexed texts, loaded once per search: (rel_path, text).
/// Also returns how many supported documents are not indexed yet.
pub fn load_indexed_texts(project: &Project) -> (Vec<(String, String)>, usize, usize) {
    let manifest = load_manifest(project);
    let mut out = Vec::new();
    let mut not_indexed = 0usize;
    let mut skipped_large = 0usize;
    for rel in supported_sources(project) {
        match file_stamp(project, &rel) {
            Some((size, _)) if size > MAX_INDEX_BYTES => skipped_large += 1,
            _ => match cached_text_with(project, &manifest, &rel) {
                Some(text) => out.push((rel, text)),
                None => not_indexed += 1,
            },
        }
    }
    (out, not_indexed, skipped_large)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_searches_and_skips_unchanged() {
        let dir = std::env::temp_dir().join(format!("llmwiki-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = Project::create(&dir).unwrap();
        p.write_rel("raw/sources/a.txt", "VMware NSX routing and switching")
            .unwrap();
        p.write_rel("raw/sources/sub/b.txt", "VMware NSX routing and switching")
            .unwrap();
        let before = status(&p);
        assert_eq!(before.pending, 2);
        let mut calls = 0;
        let stats = build(&p, &mut |_, _, _| calls += 1);
        assert_eq!(stats.indexed, 2);
        assert_eq!(stats.pending, 0);
        assert!(calls > 0);
        // Duplicate documents share one cached text file.
        let manifest = load_manifest(&p);
        assert_eq!(
            manifest["raw/sources/a.txt"].text_file,
            manifest["raw/sources/sub/b.txt"].text_file
        );
        assert!(cached_text(&p, "raw/sources/a.txt")
            .unwrap()
            .contains("NSX"));
        // Rebuild is a no-op for unchanged files.
        let again = build(&p, &mut |_, _, _| {});
        assert_eq!(again.indexed, 2);
        let (texts, not_indexed, _) = load_indexed_texts(&p);
        assert_eq!(texts.len(), 2);
        assert_eq!(not_indexed, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

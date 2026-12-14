// Recursive import from a connected local directory.
//
// Files are copied into `raw/sources/<folder-name>/...`, preserving every
// subdirectory below the selected folder. Re-scanning the same directory is
// safe: unchanged files are skipped, changed files replace the old copy.

use crate::applog;
use crate::store::{sha256_hex, Project};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "pdf", "csv", "json", "log", "org", "epub", "docx", "pptx",
    "xlsx", "svg",
];
const MAX_FILE_BYTES: u64 = 250 * 1024 * 1024;
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".llmwiki",
    "node_modules",
    "target",
    "__pycache__",
    ".venv",
    "venv",
];

#[derive(Debug, Clone, Default)]
pub struct FolderImportReport {
    pub source_dir: String,
    pub scanned_dirs: usize,
    pub scanned_files: usize,
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub unchanged: usize,
    pub skipped_unsupported: usize,
    pub skipped_large: usize,
    pub skipped_hidden_or_system: usize,
    pub errors: Vec<String>,
}

impl FolderImportReport {
    pub fn changed_sources(&self) -> Vec<String> {
        let mut out = self.added.clone();
        out.extend(self.updated.iter().cloned());
        out
    }

    pub fn summary(&self) -> String {
        format!(
            "Folder import from {}: scanned {} directories / {} files; added {}, updated {}, unchanged {}, skipped {} unsupported, {} too large, {} hidden/system; {} errors",
            self.source_dir,
            self.scanned_dirs,
            self.scanned_files,
            self.added.len(),
            self.updated.len(),
            self.unchanged,
            self.skipped_unsupported,
            self.skipped_large,
            self.skipped_hidden_or_system,
            self.errors.len()
        )
    }
}

pub fn is_supported(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .map(|ext| SUPPORTED_EXTENSIONS.contains(&ext.as_str()))
        .unwrap_or(false)
}

pub fn is_supported_rel(rel: &str) -> bool {
    is_supported(Path::new(rel))
}

fn clean_label(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "imported-folder".to_string()
    } else {
        cleaned.to_string()
    }
}

fn same_content(a: &Path, b: &Path) -> bool {
    let Ok(am) = std::fs::metadata(a) else {
        return false;
    };
    let Ok(bm) = std::fs::metadata(b) else {
        return false;
    };
    if am.len() != bm.len() {
        return false;
    }
    let Ok(ab) = std::fs::read(a) else {
        return false;
    };
    let Ok(bb) = std::fs::read(b) else {
        return false;
    };
    sha256_hex(&ab) == sha256_hex(&bb)
}

pub fn import_directory(
    project: &Project,
    source_dir: &Path,
) -> Result<FolderImportReport, String> {
    import_directory_with_progress(project, source_dir, &mut |_, _, _| {})
}

/// Recursive import with progress for the status bar. The callback receives
/// (files scanned so far, files copied/updated so far, current file path).
pub fn import_directory_with_progress(
    project: &Project,
    source_dir: &Path,
    progress: &mut dyn FnMut(usize, usize, &str),
) -> Result<FolderImportReport, String> {
    let source = source_dir
        .canonicalize()
        .map_err(|e| format!("cannot open directory {}: {e}", source_dir.display()))?;
    if !source.is_dir() {
        return Err(format!("{} is not a directory", source.display()));
    }

    let raw_sources = project.root.join("raw/sources");
    std::fs::create_dir_all(&raw_sources)
        .map_err(|e| format!("cannot create {}: {e}", raw_sources.display()))?;
    let raw_sources_canon = raw_sources
        .canonicalize()
        .unwrap_or_else(|_| raw_sources.clone());

    if source == raw_sources_canon
        || source.starts_with(&raw_sources_canon)
        || raw_sources_canon.starts_with(&source)
    {
        return Err(
            "Choose a directory outside this wiki project. Importing the project folder (or raw/sources itself) would copy the wiki into itself."
                .to_string(),
        );
    }

    let label = source
        .file_name()
        .map(|n| clean_label(&n.to_string_lossy()))
        .unwrap_or_else(|| "imported-folder".to_string());
    let dest_base = raw_sources.join(&label);

    let mut report = FolderImportReport {
        source_dir: source.to_string_lossy().to_string(),
        ..Default::default()
    };
    let mut unsupported_by_ext: BTreeMap<String, usize> = BTreeMap::new();

    applog::info(
        "folder-import",
        &format!(
            "starting recursive scan of {} into {}",
            source.display(),
            dest_base.display()
        ),
    );

    let mut stack: Vec<PathBuf> = vec![source.clone()];
    while let Some(dir) = stack.pop() {
        report.scanned_dirs += 1;
        let entries = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                let msg = format!("cannot read directory {}: {e}", dir.display());
                applog::warn("folder-import", &msg);
                report.errors.push(msg);
                continue;
            }
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());

        // Push directories in reverse order so traversal is deterministic.
        let mut subdirs = Vec::new();
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(e) => {
                    let msg = format!("cannot inspect {}: {e}", path.display());
                    applog::warn("folder-import", &msg);
                    report.errors.push(msg);
                    continue;
                }
            };

            if file_type.is_symlink() {
                report.skipped_hidden_or_system += 1;
                applog::warn(
                    "folder-import",
                    &format!("skipped symlink {}", path.display()),
                );
                continue;
            }

            if file_type.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                    report.skipped_hidden_or_system += 1;
                    applog::info(
                        "folder-import",
                        &format!("skipped directory {}", path.display()),
                    );
                } else {
                    subdirs.push(path);
                }
                continue;
            }

            if !file_type.is_file() {
                continue;
            }
            report.scanned_files += 1;
            progress(
                report.scanned_files,
                report.added.len() + report.updated.len(),
                &path.to_string_lossy(),
            );

            if name.starts_with('.')
                || matches!(name.as_str(), "Thumbs.db" | "desktop.ini" | ".DS_Store")
            {
                report.skipped_hidden_or_system += 1;
                continue;
            }
            if !is_supported(&path) {
                report.skipped_unsupported += 1;
                let ext = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_else(|| "(none)".to_string());
                *unsupported_by_ext.entry(ext).or_insert(0) += 1;
                continue;
            }

            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if size > MAX_FILE_BYTES {
                report.skipped_large += 1;
                applog::warn(
                    "folder-import",
                    &format!(
                        "skipped too-large file {} ({:.1} MB, limit 250 MB)",
                        path.display(),
                        size as f64 / 1_000_000.0
                    ),
                );
                continue;
            }

            let rel = match path.strip_prefix(&source) {
                Ok(r) => r.to_path_buf(),
                Err(_) => continue,
            };
            let dest = dest_base.join(&rel);
            if let Some(parent) = dest.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    let msg = format!("cannot create {}: {e}", parent.display());
                    applog::error("folder-import", &msg);
                    report.errors.push(msg);
                    continue;
                }
            }
            let dest_rel = format!(
                "raw/sources/{}/{}",
                label,
                rel.to_string_lossy().replace('\\', "/")
            );

            if dest.exists() && same_content(&path, &dest) {
                report.unchanged += 1;
                continue;
            }
            let existed = dest.exists();
            match std::fs::copy(&path, &dest) {
                Ok(bytes) => {
                    if existed {
                        applog::info(
                            "folder-import",
                            &format!("updated {dest_rel} ({bytes} bytes)"),
                        );
                        report.updated.push(dest_rel);
                    } else {
                        applog::info(
                            "folder-import",
                            &format!("added {dest_rel} ({bytes} bytes)"),
                        );
                        report.added.push(dest_rel);
                    }
                }
                Err(e) => {
                    let msg = format!("cannot copy {} to {}: {e}", path.display(), dest.display());
                    applog::error("folder-import", &msg);
                    report.errors.push(msg);
                }
            }
        }
        for d in subdirs.into_iter().rev() {
            stack.push(d);
        }
    }

    if !unsupported_by_ext.is_empty() {
        let detail = unsupported_by_ext
            .iter()
            .map(|(ext, n)| format!(".{ext}×{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        applog::info(
            "folder-import",
            &format!("unsupported files skipped by extension: {detail}"),
        );
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "llmwiki-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn imports_recursively_and_rescans() {
        let project_dir = temp_dir("folder-import-project");
        let source_parent = temp_dir("folder-import-source");
        let source_dir = source_parent.join("Books");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir_all(source_dir.join("rust/deep")).unwrap();
        std::fs::create_dir_all(source_dir.join(".git")).unwrap();
        std::fs::write(source_dir.join("rust/deep/book.txt"), "hello rust").unwrap();
        std::fs::write(source_dir.join("notes.md"), "# Notes").unwrap();
        std::fs::write(source_dir.join("cover.png"), b"not a document").unwrap();
        std::fs::write(source_dir.join(".git/config"), "secret").unwrap();

        let project = Project::create(&project_dir).unwrap();
        let report = import_directory(&project, &source_dir).unwrap();
        assert_eq!(report.added.len(), 2, "{report:?}");
        assert!(report
            .added
            .iter()
            .any(|p| p.ends_with("Books/rust/deep/book.txt")));
        assert_eq!(report.skipped_unsupported, 1);
        assert!(project
            .root
            .join("raw/sources/Books/rust/deep/book.txt")
            .exists());

        let report = import_directory(&project, &source_dir).unwrap();
        assert_eq!(report.unchanged, 2);
        assert!(report.added.is_empty());

        std::fs::write(source_dir.join("notes.md"), "# Notes v2").unwrap();
        let report = import_directory(&project, &source_dir).unwrap();
        assert_eq!(report.updated.len(), 1);

        let _ = std::fs::remove_dir_all(&project_dir);
        let _ = std::fs::remove_dir_all(&source_parent);
    }
}

//! Wiki page model: frontmatter parsing, wikilinks, slugs.

#[derive(Debug, Clone, Default)]
pub struct WikiPage {
    /// Path relative to the project root, e.g. "wiki/entities/rust.md".
    pub rel_path: String,
    pub title: String,
    pub page_type: String, // entity | concept | source | overview | other
    pub sources: Vec<String>,
    pub tags: Vec<String>,
    pub body: String,
    /// Wikilink targets exactly as written inside [[...]].
    pub links: Vec<String>,
}

pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            for c in ch.to_lowercase() {
                out.push(c);
            }
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let s = out.trim_matches('-').to_string();
    if s.is_empty() {
        "page".to_string()
    } else {
        s
    }
}

pub fn extract_wikilinks(body: &str) -> Vec<String> {
    let mut links = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'[' && bytes[i + 1] == b'[' {
            if let Some(end) = body[i + 2..].find("]]") {
                let inner = &body[i + 2..i + 2 + end];
                let target = inner.split('|').next().unwrap_or(inner).trim();
                if !target.is_empty() {
                    links.push(target.to_string());
                }
                i = i + 2 + end + 2;
                continue;
            }
        }
        i += 1;
    }
    links
}

fn parse_list_value(v: &str) -> Vec<String> {
    let v = v.trim();
    if let Some(inner) = v.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner
            .split(',')
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if v.is_empty() {
        Vec::new()
    } else {
        vec![v.trim_matches('"').trim_matches('\'').to_string()]
    }
}

/// Parse a wiki page file (YAML-subset frontmatter + markdown body).
pub fn parse_page(rel_path: &str, text: &str) -> WikiPage {
    let mut title = String::new();
    let mut page_type = "other".to_string();
    let mut sources: Vec<String> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut body = text.to_string();

    let trimmed = text.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            body = rest[end + 4..].trim_start_matches(['\n', '\r']).to_string();
            let mut current_key = String::new();
            for line in fm.lines() {
                let line = line.trim_end();
                if let Some(item) = line.trim_start().strip_prefix("- ") {
                    match current_key.as_str() {
                        "sources" => sources.push(item.trim().trim_matches('"').to_string()),
                        "tags" => tags.push(item.trim().trim_matches('"').to_string()),
                        _ => {}
                    }
                    continue;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_lowercase();
                    let val = v.trim();
                    current_key = key.clone();
                    match key.as_str() {
                        "title" => title = val.trim_matches('"').trim_matches('\'').to_string(),
                        "type" => page_type = val.to_lowercase(),
                        "sources" => sources = parse_list_value(val),
                        "tags" => tags = parse_list_value(val),
                        _ => {}
                    }
                }
            }
        }
    }
    if title.is_empty() {
        // Fall back to the first heading, else the file stem.
        title = body
            .lines()
            .find(|l| l.trim_start().starts_with('#'))
            .map(|l| l.trim_start_matches('#').trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                rel_path
                    .rsplit('/')
                    .next()
                    .unwrap_or(rel_path)
                    .trim_end_matches(".md")
                    .replace('-', " ")
            });
    }
    let links = extract_wikilinks(&body);
    WikiPage {
        rel_path: rel_path.to_string(),
        title,
        page_type,
        sources,
        tags,
        body,
        links,
    }
}

/// Render frontmatter for a page we generate.
pub fn render_frontmatter(title: &str, page_type: &str, sources: &[String]) -> String {
    let src = sources
        .iter()
        .map(|s| format!("\"{}\"", s.replace('"', "")))
        .collect::<Vec<_>>()
        .join(", ");
    format!("---\ntitle: {}\ntype: {}\nsources: [{}]\n---\n\n", title, page_type, src)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_links() {
        let text = "---\ntitle: Rust Language\ntype: entity\nsources: [a.txt, \"b c.pdf\"]\ntags:\n  - systems\n  - language\n---\n\n# Rust\n\nSee [[Ownership]] and [[Borrow Checker|the checker]].\n";
        let p = parse_page("wiki/entities/rust.md", text);
        assert_eq!(p.title, "Rust Language");
        assert_eq!(p.page_type, "entity");
        assert_eq!(p.sources, vec!["a.txt", "b c.pdf"]);
        assert_eq!(p.tags, vec!["systems", "language"]);
        assert_eq!(p.links, vec!["Ownership", "Borrow Checker"]);
    }

    #[test]
    fn slugifies() {
        assert_eq!(slugify("Borrow Checker!"), "borrow-checker");
        assert_eq!(slugify("  Spaces  Everywhere "), "spaces-everywhere");
    }
}

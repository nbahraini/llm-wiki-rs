//! Keyword search over wiki pages with graph-based expansion
//! (the query pipeline: search → expand via relevance graph → answer).

use crate::graph::Graph;
use crate::model::WikiPage;

pub fn tokenize(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .map(|t| t.to_string())
        .collect()
}

/// Returns (page index, score), best first.
pub fn search(pages: &[WikiPage], graph: Option<&Graph>, query: &str, limit: usize) -> Vec<(usize, f64)> {
    let terms = tokenize(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let mut scores: Vec<f64> = vec![0.0; pages.len()];
    for (i, p) in pages.iter().enumerate() {
        let title_l = p.title.to_lowercase();
        let body_l = p.body.to_lowercase();
        let tags_l = p.tags.join(" ").to_lowercase();
        let mut s = 0.0;
        for t in &terms {
            if title_l.contains(t.as_str()) {
                s += 5.0;
            }
            if tags_l.contains(t.as_str()) {
                s += 3.0;
            }
            s += body_l.matches(t.as_str()).count().min(10) as f64;
        }
        scores[i] = s;
    }
    // Graph expansion: neighbors of strong hits inherit part of the score.
    if let Some(g) = graph {
        let base = scores.clone();
        for (i, &sc) in base.iter().enumerate() {
            if sc >= 5.0 {
                if let Some(adj) = g.adj.get(i) {
                    for &(j, w) in adj {
                        scores[j] += sc * (w / 20.0).min(0.45);
                    }
                }
            }
        }
    }
    let mut hits: Vec<(usize, f64)> = scores
        .into_iter()
        .enumerate()
        .filter(|(_, s)| *s > 0.0)
        .collect();
    hits.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_page;

    #[test]
    fn finds_by_title_and_body() {
        let pages = vec![
            parse_page("wiki/entities/a.md", "---\ntitle: Quantum Computing\ntype: concept\nsources: []\n---\nqubits and superposition"),
            parse_page("wiki/entities/b.md", "---\ntitle: Baking Bread\ntype: concept\nsources: []\n---\nflour water yeast"),
        ];
        let hits = search(&pages, None, "quantum qubits", 5);
        assert_eq!(hits[0].0, 0);
    }
}

#[derive(Debug, Clone)]
pub struct SourceHit {
    pub rel_path: String,
    pub score: f64,
    pub snippet: String,
    /// Longer passage around the first match, used as Chat context.
    pub excerpt: String,
    /// True when the match is only in the file name (not indexed yet).
    pub name_only: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SourceSearchStats {
    /// Indexed documents whose text was searched.
    pub scanned: usize,
    pub not_indexed: usize,
    pub skipped_large: usize,
    pub errors: Vec<String>,
}

fn passage(text: &str, pos: usize, before: usize, after: usize) -> String {
    // pos may come from a lowercased copy whose byte offsets differ slightly.
    let mut pos = pos.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    let start = text[..pos]
        .char_indices()
        .rev()
        .nth(before)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let end = text[pos..]
        .char_indices()
        .nth(after)
        .map(|(i, _)| pos + i)
        .unwrap_or(text.len());
    text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Search the raw source documents through the persistent text index.
/// Extraction happens once in the background (see textindex); searching
/// never re-extracts thousands of PDFs, so it stays fast on a big library.
/// Documents not indexed yet still match by file name.
pub fn search_sources(
    project: &crate::store::Project,
    query: &str,
    limit: usize,
) -> (Vec<SourceHit>, SourceSearchStats) {
    let terms = tokenize(query);
    let mut stats = SourceSearchStats::default();
    if terms.is_empty() {
        return (Vec::new(), stats);
    }
    let (texts, not_indexed, skipped_large) = crate::textindex::load_indexed_texts(project);
    stats.not_indexed = not_indexed;
    stats.skipped_large = skipped_large;
    // IDF weights: a term appearing in every path (the library folder name)
    // must not outrank the rare term the user actually asked about, and a
    // word repeated 40 times in one document is not 40x more relevant.
    let lowered: Vec<String> = texts.iter().map(|(_, t)| t.to_lowercase()).collect();
    let n_docs = texts.len().max(1) as f64;
    let idf: Vec<f64> = terms
        .iter()
        .map(|term| {
            let df = lowered.iter().filter(|t| t.contains(term.as_str())).count()
                + texts
                    .iter()
                    .filter(|(rel, _)| rel.to_lowercase().contains(term.as_str()))
                    .count();
            (1.0 + n_docs / (df.max(1) as f64)).ln()
        })
        .collect();
    let mut hits = Vec::new();
    let mut indexed_rels: std::collections::HashSet<&str> = Default::default();
    for (idx, (rel, text)) in texts.iter().enumerate() {
        indexed_rels.insert(rel.as_str());
        stats.scanned += 1;
        let lower = &lowered[idx];
        let rel_lower = rel.to_lowercase();
        let mut score = 0.0;
        let mut first_pos: Option<usize> = None;
        let mut best_idf = -1.0f64;
        for (ti, term) in terms.iter().enumerate() {
            if rel_lower.contains(term.as_str()) {
                score += 8.0 * idf[ti];
            }
            let count = lower.matches(term.as_str()).count();
            if count > 0 {
                score += (count as f64).sqrt().min(5.0) * 3.0 * idf[ti];
                if idf[ti] > best_idf {
                    best_idf = idf[ti];
                    first_pos = lower.find(term.as_str());
                }
            }
        }
        if score <= 0.0 {
            continue;
        }
        let (snippet, excerpt) = match first_pos {
            Some(pos) => (passage(lower, pos, 90, 220), passage(text, pos, 500, 1100)),
            None => (String::new(), String::new()),
        };
        hits.push(SourceHit {
            rel_path: rel.clone(),
            score,
            snippet,
            excerpt,
            name_only: false,
        });
    }
    // File-name matches for documents the index has not reached yet.
    if stats.not_indexed > 0 {
        for rel in project.list_sources() {
            if indexed_rels.contains(rel.as_str())
                || !crate::folder_import::is_supported_rel(&rel)
            {
                continue;
            }
            let rel_lower = rel.to_lowercase();
            let matched = terms
                .iter()
                .filter(|t| rel_lower.contains(t.as_str()))
                .count();
            if matched > 0 {
                hits.push(SourceHit {
                    rel_path: rel,
                    score: 4.0 * matched as f64,
                    snippet: String::new(),
                    excerpt: String::new(),
                    name_only: true,
                });
            }
        }
    }
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(limit);
    (hits, stats)
}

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

//! Knowledge graph: the original's 4-signal relevance model
//! (direct link ×3.0, source overlap ×4.0, Adamic-Adar ×1.5, type affinity ×1.0),
//! Louvain community detection, insights, and a force-directed layout.

use crate::model::WikiPage;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct GNode {
    pub title: String,
    pub page_type: String,
    pub rel_path: String,
    pub degree: usize,
    pub community: usize,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone)]
pub struct GEdge {
    pub a: usize,
    pub b: usize,
    pub weight: f64,
}

pub struct Graph {
    pub nodes: Vec<GNode>,
    pub edges: Vec<GEdge>,
    pub adj: Vec<Vec<(usize, f64)>>,
}

fn norm_key(s: &str) -> String {
    s.trim().to_lowercase().replace(' ', "-").replace('_', "-")
}

pub fn build_graph(pages: &[WikiPage]) -> Graph {
    let n = pages.len();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (i, p) in pages.iter().enumerate() {
        index.insert(norm_key(&p.title), i);
        let stem = p
            .rel_path
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim_end_matches(".md");
        index.insert(norm_key(stem), i);
    }
    // Signal accumulation per unordered pair.
    let mut w: HashMap<(usize, usize), f64> = HashMap::new();
    let mut add = |w: &mut HashMap<(usize, usize), f64>, a: usize, b: usize, v: f64| {
        if a == b {
            return;
        }
        let key = if a < b { (a, b) } else { (b, a) };
        *w.entry(key).or_insert(0.0) += v;
    };
    // Direct links ×3.0
    let mut neighbors: Vec<HashSet<usize>> = vec![HashSet::new(); n];
    for (i, p) in pages.iter().enumerate() {
        for link in &p.links {
            if let Some(&j) = index.get(&norm_key(link)) {
                if j != i {
                    add(&mut w, i, j, 3.0);
                    neighbors[i].insert(j);
                    neighbors[j].insert(i);
                }
            }
        }
    }
    // Source overlap ×4.0 (per shared source, capped at 2 sources)
    for i in 0..n {
        for j in i + 1..n {
            let shared = pages[i]
                .sources
                .iter()
                .filter(|s| pages[j].sources.contains(s))
                .count();
            if shared > 0 {
                add(&mut w, i, j, 4.0 * shared.min(2) as f64);
            }
            // Type affinity ×1.0 — only meaningful with some other connection.
            if pages[i].page_type == pages[j].page_type
                && pages[i].page_type != "other"
                && w.contains_key(&(i, j))
            {
                add(&mut w, i, j, 1.0);
            }
        }
    }
    // Adamic-Adar ×1.5 over common neighbors of already-connected pairs.
    let aa_pairs: Vec<((usize, usize), f64)> = w
        .keys()
        .map(|&(i, j)| {
            let mut score = 0.0;
            for &c in neighbors[i].intersection(&neighbors[j]) {
                let deg = neighbors[c].len().max(2) as f64;
                score += 1.0 / deg.ln();
            }
            ((i, j), score * 1.5)
        })
        .collect();
    for ((i, j), v) in aa_pairs {
        if v > 0.0 {
            add(&mut w, i, j, v);
        }
    }

    let mut edges: Vec<GEdge> = w
        .into_iter()
        .map(|((a, b), weight)| GEdge { a, b, weight })
        .collect();
    edges.sort_by_key(|e| (e.a, e.b));
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut degree = vec![0usize; n];
    for e in &edges {
        adj[e.a].push((e.b, e.weight));
        adj[e.b].push((e.a, e.weight));
        degree[e.a] += 1;
        degree[e.b] += 1;
    }
    let communities = louvain(n, &adj);
    let mut nodes: Vec<GNode> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| GNode {
            title: p.title.clone(),
            page_type: p.page_type.clone(),
            rel_path: p.rel_path.clone(),
            degree: degree[i],
            community: communities.get(i).copied().unwrap_or(0),
            x: 0.0,
            y: 0.0,
        })
        .collect();
    layout(&mut nodes, &edges);
    Graph { nodes, edges, adj }
}

/// Louvain community detection (deterministic node order, weighted).
pub fn louvain(n: usize, adj: &[Vec<(usize, f64)>]) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let total_w: f64 = adj.iter().flatten().map(|&(_, w)| w).sum::<f64>() / 2.0;
    if total_w <= 0.0 {
        return (0..n).collect();
    }
    let k: Vec<f64> = adj.iter().map(|a| a.iter().map(|&(_, w)| w).sum()).collect();
    let mut comm: Vec<usize> = (0..n).collect();
    let mut comm_w: Vec<f64> = k.clone();
    let mut improved = true;
    let mut guard = 0;
    while improved && guard < 100 {
        improved = false;
        guard += 1;
        for i in 0..n {
            let ci = comm[i];
            // Weights from i to each neighboring community.
            let mut to_comm: HashMap<usize, f64> = HashMap::new();
            for &(j, w) in &adj[i] {
                if j != i {
                    *to_comm.entry(comm[j]).or_insert(0.0) += w;
                }
            }
            let ki = k[i];
            comm_w[ci] -= ki;
            let mut best = ci;
            let mut best_gain = to_comm.get(&ci).copied().unwrap_or(0.0)
                - comm_w[ci] * ki / (2.0 * total_w);
            for (&c, &wic) in &to_comm {
                if c == ci {
                    continue;
                }
                let gain = wic - comm_w[c] * ki / (2.0 * total_w);
                if gain > best_gain + 1e-9 {
                    best_gain = gain;
                    best = c;
                }
            }
            comm[i] = best;
            comm_w[best] += ki;
            if best != ci {
                improved = true;
            }
        }
    }
    // Renumber communities compactly.
    let mut remap: HashMap<usize, usize> = HashMap::new();
    let mut next = 0;
    for c in comm.iter_mut() {
        let e = remap.entry(*c).or_insert_with(|| {
            let v = next;
            next += 1;
            v
        });
        *c = *e;
    }
    comm
}

/// Cohesion of a community: actual intra edges / possible edges.
pub fn cohesion(graph: &Graph, community: usize) -> f64 {
    let members: Vec<usize> = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, nd)| nd.community == community)
        .map(|(i, _)| i)
        .collect();
    if members.len() < 2 {
        return 1.0;
    }
    let set: HashSet<usize> = members.iter().copied().collect();
    let intra = graph
        .edges
        .iter()
        .filter(|e| set.contains(&e.a) && set.contains(&e.b))
        .count();
    let possible = members.len() * (members.len() - 1) / 2;
    intra as f64 / possible.max(1) as f64
}

pub struct Insight {
    pub kind: String, // "connection" | "gap"
    pub text: String,
}

pub fn insights(graph: &Graph) -> Vec<Insight> {
    let mut out = Vec::new();
    // Surprising connections: strong edges across communities.
    let mut cross: Vec<&GEdge> = graph
        .edges
        .iter()
        .filter(|e| graph.nodes[e.a].community != graph.nodes[e.b].community)
        .collect();
    cross.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal));
    for e in cross.iter().take(5) {
        out.push(Insight {
            kind: "connection".to_string(),
            text: format!(
                "Surprising connection: [[{}]] ↔ [[{}]] (relevance {:.1}, different clusters)",
                graph.nodes[e.a].title, graph.nodes[e.b].title, e.weight
            ),
        });
    }
    // Knowledge gaps: isolated or near-isolated pages.
    for nd in &graph.nodes {
        if nd.degree == 0 {
            out.push(Insight {
                kind: "gap".to_string(),
                text: format!("Knowledge gap: [[{}]] has no links to any other page", nd.title),
            });
        }
    }
    // Low-cohesion communities.
    let max_c = graph.nodes.iter().map(|n| n.community).max().unwrap_or(0);
    for c in 0..=max_c {
        let count = graph.nodes.iter().filter(|n| n.community == c).count();
        if count >= 3 {
            let coh = cohesion(graph, c);
            if coh < 0.15 {
                out.push(Insight {
                    kind: "gap".to_string(),
                    text: format!(
                        "Cluster {} has low cohesion ({:.2}) — its {} pages barely connect",
                        c + 1,
                        coh,
                        count
                    ),
                });
            }
        }
    }
    out
}

/// Fruchterman–Reingold layout, seeded deterministically by title hash.
fn layout(nodes: &mut [GNode], edges: &[GEdge]) {
    let n = nodes.len();
    if n == 0 {
        return;
    }
    for (i, nd) in nodes.iter_mut().enumerate() {
        let mut h: u64 = 1469598103934665603;
        for b in nd.title.bytes() {
            h = (h ^ b as u64).wrapping_mul(1099511628211);
        }
        let ang = (h % 6283) as f32 / 1000.0;
        let rad = 0.3 + ((h / 6283) % 70) as f32 / 100.0;
        nd.x = ang.cos() * rad + (i as f32) * 0.001;
        nd.y = ang.sin() * rad;
    }
    let area = 4.0f32;
    let k = (area / n as f32).sqrt();
    let mut temp = 0.35f32;
    for _ in 0..220 {
        let mut disp = vec![(0.0f32, 0.0f32); n];
        for i in 0..n {
            for j in i + 1..n {
                let dx = nodes[i].x - nodes[j].x;
                let dy = nodes[i].y - nodes[j].y;
                let dist = (dx * dx + dy * dy).sqrt().max(0.01);
                let force = k * k / dist;
                let (fx, fy) = (dx / dist * force, dy / dist * force);
                disp[i].0 += fx;
                disp[i].1 += fy;
                disp[j].0 -= fx;
                disp[j].1 -= fy;
            }
        }
        for e in edges {
            let dx = nodes[e.a].x - nodes[e.b].x;
            let dy = nodes[e.a].y - nodes[e.b].y;
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);
            let force = dist * dist / k * (0.5 + (e.weight as f32).min(10.0) * 0.05);
            let (fx, fy) = (dx / dist * force, dy / dist * force);
            disp[e.a].0 -= fx;
            disp[e.a].1 -= fy;
            disp[e.b].0 += fx;
            disp[e.b].1 += fy;
        }
        for i in 0..n {
            let (dx, dy) = disp[i];
            let len = (dx * dx + dy * dy).sqrt().max(0.001);
            let capped = len.min(temp);
            nodes[i].x += dx / len * capped;
            nodes[i].y += dy / len * capped;
        }
        temp *= 0.97;
    }
}

/// Topic graph of the raw library itself, from folder/file names. Shown
/// before ingest has created wiki pages, so a connected directory of
/// thousands of documents still shows its structure immediately instead of
/// a single overview node. Nodes are recurring name tokens (VMware, SAN,
/// Unity, PowerStore…); edges join tokens that co-occur in the same paths.
pub fn library_graph(sources: &[String]) -> Graph {
    const STOP: &[&str] = &[
        "raw", "sources", "the", "and", "for", "with", "guide", "manual", "doc", "docs",
        "pdf", "docx", "pptx", "xlsx", "info", "ilide", "pr", "en", "us", "new", "final",
        "v01", "v02", "oc", "int", "lcl",
    ];
    fn tokens_of(rel: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for part in rel.split('/') {
            let stem = part.rsplit('.').next_back().unwrap_or(part);
            let base = if stem.len() <= 5 && part.contains('.') {
                part.rsplit_once('.').map(|(b, _)| b).unwrap_or(part)
            } else {
                part
            };
            for tok in base.split(|c: char| !c.is_alphanumeric()) {
                let t = tok.to_lowercase();
                if t.len() >= 3
                    && !t.chars().all(|c| c.is_ascii_digit())
                    && !STOP.contains(&t.as_str())
                    && !out.contains(&t)
                {
                    out.push(t);
                }
            }
        }
        out
    }
    let per_doc: Vec<Vec<String>> = sources.iter().map(|s| tokens_of(s)).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for toks in &per_doc {
        for t in toks {
            *counts.entry(t.clone()).or_insert(0) += 1;
        }
    }
    let mut topics: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(_, c)| *c >= 3)
        .collect();
    topics.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    topics.truncate(56);
    let index: HashMap<String, usize> = topics
        .iter()
        .enumerate()
        .map(|(i, (t, _))| (t.clone(), i))
        .collect();
    let n = topics.len();
    let mut w: HashMap<(usize, usize), f64> = HashMap::new();
    for toks in &per_doc {
        let present: Vec<usize> = toks.iter().filter_map(|t| index.get(t).copied()).collect();
        for i in 0..present.len() {
            for j in i + 1..present.len() {
                let (a, b) = if present[i] < present[j] {
                    (present[i], present[j])
                } else {
                    (present[j], present[i])
                };
                if a != b {
                    *w.entry((a, b)).or_insert(0.0) += 1.0;
                }
            }
        }
    }
    let mut edges: Vec<GEdge> = w
        .into_iter()
        .filter(|(_, weight)| *weight >= 2.0)
        .map(|((a, b), weight)| GEdge { a, b, weight })
        .collect();
    edges.sort_by_key(|e| (e.a, e.b));
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut degree = vec![0usize; n];
    for e in &edges {
        adj[e.a].push((e.b, e.weight));
        adj[e.b].push((e.a, e.weight));
        degree[e.a] += 1;
        degree[e.b] += 1;
    }
    let communities = louvain(n, &adj);
    let mut nodes: Vec<GNode> = topics
        .into_iter()
        .enumerate()
        .map(|(i, (title, count))| GNode {
            title: format!("{title} ({count})"),
            page_type: "topic".to_string(),
            rel_path: String::new(),
            degree: degree[i],
            community: communities.get(i).copied().unwrap_or(0),
            x: 0.0,
            y: 0.0,
        })
        .collect();
    layout(&mut nodes, &edges);
    Graph { nodes, edges, adj }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_page;

    #[test]
    fn graph_signals_and_louvain() {
        let pages = vec![
            parse_page("wiki/entities/a.md", "---\ntitle: A\ntype: entity\nsources: [s.txt]\n---\n[[B]] [[C]]"),
            parse_page("wiki/entities/b.md", "---\ntitle: B\ntype: entity\nsources: [s.txt]\n---\n[[A]]"),
            parse_page("wiki/concepts/c.md", "---\ntitle: C\ntype: concept\nsources: [s.txt]\n---\n[[A]]"),
            parse_page("wiki/entities/d.md", "---\ntitle: D\ntype: entity\nsources: []\n---\nalone"),
        ];
        let g = build_graph(&pages);
        assert_eq!(g.nodes.len(), 4);
        assert!(g.edges.iter().any(|e| e.weight >= 7.0)); // A-B: link 3 + overlap 4 (+affinity)
        let d = &g.nodes[3];
        assert_eq!(d.degree, 0);
        let ins = insights(&g);
        assert!(ins.iter().any(|i| i.kind == "gap"));
    }

    #[test]
    fn library_graph_from_paths() {
        let sources: Vec<String> = (0..6)
            .map(|i| format!("raw/sources/Design_q/Storage/Unity/unity-guide-{i}.pdf"))
            .chain((0..5).map(|i| format!("raw/sources/Design_q/Virtualization/VMware/vmware-nsx-{i}.pdf")))
            .collect();
        let g = library_graph(&sources);
        assert!(g.nodes.iter().any(|n| n.title.starts_with("unity")));
        assert!(g.nodes.iter().any(|n| n.title.starts_with("vmware")));
        assert!(!g.edges.is_empty());
    }
}

//! LLM Wiki (Rust port) — turns documents into an organized, interlinked
//! knowledge base with a fully local LLM. Port of nashsu/llm_wiki
//! (itself based on Karpathy's LLM Wiki pattern).
//!
//! Headless hooks for verification:
//!   --self-test                     project/graph/search/lint checks, no LLM
//!   --ingest-test <dir> <src-rel>   run the two-step ingest against the endpoint in settings
//!   --ask-test <dir> <question>     retrieval + one chat answer
//!   --folder-import-test <dir> <folder>  recursive directory import
//!   --search-test <dir> <query>     wiki + raw-source search
//!   --diagnostics <dir>             project/LLM/graph diagnostics

mod app;
mod applog;
mod folder_import;
mod ftp;
mod graph;
mod ingest;
mod llm;
mod model;
mod search;
mod store;
mod telegram;
mod textindex;

use std::path::PathBuf;
use store::Project;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        match args[1].as_str() {
            "--self-test" => std::process::exit(self_test()),
            "--ingest-test" => {
                let dir = PathBuf::from(&args[2]);
                applog::init(dir.join(".llmwiki").join("app.log"));
                let project = Project::open(&dir);
                let cfg = project.load_settings();
                let _server_guard = match llm::ensure_local_server(&cfg) {
                    Ok(h) => h,
                    Err(e) => {
                        println!("INGEST FAILED: {e}");
                        std::process::exit(1);
                    }
                };
                match ingest::ingest_source(&project, &cfg, &args[3], &mut |m| println!("{m}")) {
                    Ok(outcome) => {
                        println!("INGEST OK: {} ({} pages)", outcome.message, outcome.pages.len());
                        std::process::exit(0);
                    }
                    Err(e) => {
                        println!("INGEST FAILED: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "--ask-test" => {
                let dir = PathBuf::from(&args[2]);
                applog::init(dir.join(".llmwiki").join("app.log"));
                let project = Project::open(&dir);
                let cfg = project.load_settings();
                let index_stats = textindex::build(&project, &mut |_, _, _| {});
                println!("{}", index_stats.summary());
                let pages = project.list_pages();
                let g = graph::build_graph(&pages);
                let hits = search::search(&pages, Some(&g), &args[3], 5);
                let (source_hits, sstats) =
                    search::search_sources(&project, &args[3], 8);
                println!(
                    "retrieved: {} wiki page(s), {} document(s) from {} indexed",
                    hits.len(),
                    source_hits.len(),
                    sstats.scanned
                );
                let mut context = String::new();
                for (i, sc) in &hits {
                    println!("  wiki [{:.1}] {}", sc, pages[*i].title);
                    context.push_str(&format!(
                        "\n--- Wiki page [[{}]] ---\n{}\n",
                        pages[*i].title, pages[*i].body
                    ));
                }
                for hit in source_hits.iter().filter(|h| !h.excerpt.is_empty()).take(6) {
                    println!("  doc [{:.1}] {}", hit.score, hit.rel_path);
                    context.push_str(&format!(
                        "\n--- Document {} ---\n{}\n",
                        hit.rel_path, hit.excerpt
                    ));
                }
                let _server_guard = match llm::ensure_local_server(&cfg) {
                    Ok(h) => h,
                    Err(e) => {
                        println!("ASK FAILED: {e}");
                        std::process::exit(1);
                    }
                };
                match llm::chat(
                    &cfg,
                    "You answer questions using only the provided wiki pages and document passages. Cite wiki pages as [[Title]] and documents by file path.",
                    &format!("Material:{context}\n\nQuestion: {}", args[3]),
                    1200,
                ) {
                    Ok(a) => {
                        drop(_server_guard);
                        println!("ANSWER:\n{a}");
                        std::process::exit(0);
                    }
                    Err(e) => {
                        drop(_server_guard);
                        println!("ASK FAILED: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "--folder-import-test" => {
                let dir = PathBuf::from(&args[2]);
                applog::init(dir.join(".llmwiki").join("app.log"));
                let project = if Project::is_project(&dir) {
                    Project::open(&dir)
                } else {
                    match Project::create(&dir) {
                        Ok(p) => p,
                        Err(e) => {
                            println!("FOLDER IMPORT FAILED: {e}");
                            std::process::exit(1);
                        }
                    }
                };
                match folder_import::import_directory(&project, &PathBuf::from(&args[3])) {
                    Ok(report) => {
                        println!("{}", report.summary());
                        for rel in report.changed_sources() {
                            println!("  changed: {rel}");
                        }
                        std::process::exit(0);
                    }
                    Err(e) => {
                        println!("FOLDER IMPORT FAILED: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "--search-test" => {
                let dir = PathBuf::from(&args[2]);
                applog::init(dir.join(".llmwiki").join("app.log"));
                let project = Project::open(&dir);
                let index_stats = textindex::build(&project, &mut |_, _, _| {});
                println!("{}", index_stats.summary());
                let pages = project.list_pages();
                let g = graph::build_graph(&pages);
                let hits = search::search(&pages, Some(&g), &args[3], 30);
                let (source_hits, stats) = search::search_sources(&project, &args[3], 30);
                println!(
                    "wiki hits: {}; source hits: {}; scanned pages={} sources={}",
                    hits.len(),
                    source_hits.len(),
                    pages.len(),
                    stats.scanned
                );
                for (i, score) in hits {
                    println!("  wiki [{score:.1}] {}", pages[i].title);
                }
                for hit in source_hits {
                    println!("  source [{:.1}] {}", hit.score, hit.rel_path);
                }
                for e in stats.errors {
                    println!("  scan error: {e}");
                }
                std::process::exit(0);
            }
            "--download-server" => {
                match llm::download_server(&mut |done, total| {
                    if total > 0 {
                        eprint!("\rdownloading llama-server: {}%", done * 100 / total);
                    }
                }) {
                    Ok(bin) => {
                        println!("\nllama-server ready: {}", bin.display());
                        std::process::exit(0);
                    }
                    Err(e) => {
                        println!("\nDOWNLOAD FAILED: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "--diagnostics" => {
                let dir = PathBuf::from(&args[2]);
                applog::init(dir.join(".llmwiki").join("app.log"));
                let project = Project::open(&dir);
                let cfg = project.load_settings();
                let pages = project.list_pages();
                let sources = project.list_sources();
                let g = graph::build_graph(&pages);
                println!("project: {}", dir.display());
                println!("log: {}", applog::path_string());
                println!("pages: {}", pages.len());
                println!("sources: {}", sources.len());
                println!("graph: {} nodes, {} edges", g.nodes.len(), g.edges.len());
                println!("endpoint: {}", cfg.base_url);
                println!("endpoint reachable: {}", llm::health(&cfg));
                println!("model: {} ({})", cfg.model_label, cfg.model_path);
                println!(
                    "model exists: {}",
                    !cfg.model_path.is_empty() && std::path::Path::new(&cfg.model_path).exists()
                );
                println!(
                    "llama-server: {}",
                    llm::find_server_bin(&cfg)
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|| "(not found)".to_string())
                );
                println!("connected directory: {}", cfg.import_dir);
                println!("{}", textindex::status(&project).summary());
                std::process::exit(0);
            }
            _ => {}
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_title("LLM Wiki — Rust (local Qwen3.5-4B)"),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "LLM Wiki",
        options,
        Box::new(|_cc| Ok(Box::new(app::WikiApp::default()))),
    );
}

fn self_test() -> i32 {
    let dir = std::env::temp_dir().join("llmwiki-selftest");
    let _ = std::fs::remove_dir_all(&dir);
    let project = match Project::create(&dir) {
        Ok(p) => p,
        Err(e) => {
            println!("SELF-TEST FAIL: create: {e}");
            return 1;
        }
    };
    project
        .write_rel(
            "raw/sources/rust.txt",
            "Rust is a systems programming language focused on safety and performance. \
             Its ownership system guarantees memory safety without a garbage collector. \
             Cargo is the Rust package manager and build tool.",
        )
        .unwrap();
    project
        .write_rel(
            "wiki/entities/rust.md",
            "---\ntitle: Rust\ntype: entity\nsources: [rust.txt]\n---\n\n# Rust\n\nA systems language. See [[Ownership]] and [[Cargo]].\n",
        )
        .unwrap();
    project
        .write_rel(
            "wiki/concepts/ownership.md",
            "---\ntitle: Ownership\ntype: concept\nsources: [rust.txt]\n---\n\n# Ownership\n\nRust's ownership model. Related: [[Rust]].\n",
        )
        .unwrap();
    let pages = project.list_pages();
    assert_eq!(pages.len(), 3, "expected overview + 2 pages");
    let g = graph::build_graph(&pages);
    let hits = search::search(&pages, Some(&g), "rust ownership", 5);
    assert!(!hits.is_empty(), "search found nothing");
    let issues = ingest::lint(&project);
    println!("pages: {}", pages.len());
    println!("graph: {} nodes, {} edges", g.nodes.len(), g.edges.len());
    println!("search hits: {}", hits.len());
    println!("lint issues: {}", issues.len());
    for i in &issues {
        println!("  lint: {i}");
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("SELF-TEST OK");
    0
}

// Keep egui in scope for the viewport builder above.
use eframe::egui;

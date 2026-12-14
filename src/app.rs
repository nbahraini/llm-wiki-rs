//! egui front-end: Wiki / Sources / Search / Graph / Chat / Lint / Settings.

use crate::graph::{self, Graph};
use crate::model::WikiPage;
use crate::store::{ChatMsg, Conversation, Project, Settings};
use crate::telegram::{TgChat, TgClient, TgFile};
use crate::{applog, folder_import, ftp, ingest, llm, search, textindex};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

#[derive(PartialEq, Clone, Copy)]
enum View {
    Wiki,
    Sources,
    Search,
    Graph,
    Chat,
    Lint,
    Log,
    Settings,
}

enum TgOp {
    Connected(bool),
    CodeSent,
    SignedIn(bool),
    PasswordDone,
    Chats(Vec<TgChat>),
    Files(Vec<TgFile>),
    Downloaded(String),
}

enum JobMsg {
    TgDone(Box<TgClient>, Result<TgOp, String>),
    TgConnectFailed(String),
    FtpListed(Result<Vec<ftp::FtpEntry>, String>),
    FtpDownloaded(Result<String, String>),
    Progress(String),
    BusyPhase(String),
    LlmPhase(String, Option<(u64, u64)>),
    IngestDone(String, Result<String, String>),
    IngestQueueFinished(usize, usize),
    ChatDone(Result<String, String>),
    Download(u64, u64),
    DownloadDone(Result<(), String>),
    ServerDone(Result<(llm::ServerHandle, String), String>),
    ServerAlreadyRunning,
    FolderProgress(usize, usize, String),
    FolderImported(Result<folder_import::FolderImportReport, String>, bool),
    Diagnostics(String),
    IndexProgress(usize, usize, String),
    IndexDone(textindex::IndexStats),
    SearchDone(
        Vec<search::SourceHit>,
        search::SourceSearchStats,
        String,
        f64,
    ),
    ServerDownloadProgress(u64, u64),
    ServerDownloadDone(Result<PathBuf, String>),
    Health(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BusyKind {
    None,
    Ingest,
    Chat,
}

struct ActivityLine {
    title: String,
    detail: String,
    elapsed: Option<Duration>,
    progress: Option<f32>,
    progress_label: String,
}

fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn short_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return "…".to_string();
    }
    let keep = max_chars - 1;
    let head = keep / 2;
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

pub struct WikiApp {
    view: View,
    project: Option<Project>,
    project_path: String,
    settings: Settings,
    pages: Vec<WikiPage>,
    selected_page: Option<String>,
    graph: Option<Graph>,
    color_by_community: bool,
    selected_node: Option<usize>,
    search_query: String,
    search_results: Vec<(usize, f64)>,
    lint_issues: Vec<String>,
    status: String,
    activity: Vec<String>,
    job_rx: Option<Receiver<JobMsg>>,
    job_tx: Option<Sender<JobMsg>>,
    busy: bool,
    busy_kind: BusyKind,
    busy_phase: String,
    busy_started: Option<Instant>,
    ingest_done_count: usize,
    ingest_total_count: usize,
    ingest_failed_count: usize,
    downloading: bool,
    download_pct: f32,
    download_started: Option<Instant>,
    download_done_bytes: u64,
    download_total_bytes: u64,
    server: Option<llm::ServerHandle>,
    server_state: String,
    server_bin_cache: Option<PathBuf>,
    server_bin_checked_at: Option<Instant>,
    server_starting: bool,
    server_start_started: Option<Instant>,
    llm_phase: String,
    llm_phase_started: Option<Instant>,
    llm_download_done_bytes: u64,
    llm_download_total_bytes: u64,
    llm_health: Option<bool>,
    health_checking: bool,
    last_health_check: Option<Instant>,
    last_action: String,
    last_action_at: Option<Instant>,
    conversations: Vec<Conversation>,
    active_conv: usize,
    chat_input: String,
    started: bool,
    tg: Option<TgClient>,
    tg_busy: bool,
    tg_detail: String,
    tg_started: Option<Instant>,
    tg_code: String,
    tg_password: String,
    tg_need_password: bool,
    tg_chats: Vec<TgChat>,
    tg_selected: Option<i64>,
    tg_files: Vec<TgFile>,
    tg_username: String,
    ftp_entries: Vec<ftp::FtpEntry>,
    ftp_busy: bool,
    ftp_detail: String,
    ftp_started: Option<Instant>,
    folder_busy: bool,
    folder_started: Option<Instant>,
    folder_scanned_files: usize,
    folder_copied_files: usize,
    folder_current: String,
    ingest_after_folder: bool,
    log_lines: Vec<String>,
    log_filter: String,
    source_search_results: Vec<search::SourceHit>,
    search_summary: String,
    search_busy: bool,
    search_started: Option<Instant>,
    search_active_query: String,
    index_busy: bool,
    index_started: Option<Instant>,
    index_done_count: usize,
    index_total_count: usize,
    index_current: String,
    index_stats: textindex::IndexStats,
    index_summary: String,
    source_filter: String,
    sources_cache: Vec<String>,
    pending_cache: Vec<String>,
    done_cache: std::collections::HashSet<String>,
    ingest_all_armed: bool,
    chat_hint: String,
    library_graph: Option<Graph>,
    library_graph_for: usize,
    server_downloading: bool,
    server_download_started: Option<Instant>,
    server_download_done_bytes: u64,
    server_download_total_bytes: u64,
    last_refresh_counts: (usize, usize, usize, usize),
}

impl Default for WikiApp {
    fn default() -> Self {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| ".".to_string());
        WikiApp {
            view: View::Wiki,
            project: None,
            project_path: format!("{home}/llm-wiki"),
            settings: Settings::default(),
            pages: Vec::new(),
            selected_page: None,
            graph: None,
            color_by_community: true,
            selected_node: None,
            search_query: String::new(),
            search_results: Vec::new(),
            lint_issues: Vec::new(),
            status: "Ready".to_string(),
            activity: Vec::new(),
            job_rx: None,
            job_tx: None,
            busy: false,
            busy_kind: BusyKind::None,
            busy_phase: String::new(),
            busy_started: None,
            ingest_done_count: 0,
            ingest_total_count: 0,
            ingest_failed_count: 0,
            downloading: false,
            download_pct: 0.0,
            download_started: None,
            download_done_bytes: 0,
            download_total_bytes: 0,
            server: None,
            server_state: "LLM server: not checked".to_string(),
            server_bin_cache: None,
            server_bin_checked_at: None,
            server_starting: false,
            server_start_started: None,
            llm_phase: String::new(),
            llm_phase_started: None,
            llm_download_done_bytes: 0,
            llm_download_total_bytes: 0,
            llm_health: None,
            health_checking: false,
            last_health_check: None,
            last_action: "App started".to_string(),
            last_action_at: Some(Instant::now()),
            conversations: Vec::new(),
            active_conv: 0,
            chat_input: String::new(),
            started: false,
            tg: None,
            tg_busy: false,
            tg_detail: String::new(),
            tg_started: None,
            tg_code: String::new(),
            tg_password: String::new(),
            tg_need_password: false,
            tg_chats: Vec::new(),
            tg_selected: None,
            tg_files: Vec::new(),
            tg_username: String::new(),
            ftp_entries: Vec::new(),
            ftp_busy: false,
            ftp_detail: String::new(),
            ftp_started: None,
            folder_busy: false,
            folder_started: None,
            folder_scanned_files: 0,
            folder_copied_files: 0,
            folder_current: String::new(),
            ingest_after_folder: false,
            log_lines: Vec::new(),
            log_filter: String::new(),
            source_search_results: Vec::new(),
            search_summary: String::new(),
            search_busy: false,
            search_started: None,
            search_active_query: String::new(),
            index_busy: false,
            index_started: None,
            index_done_count: 0,
            index_total_count: 0,
            index_current: String::new(),
            index_stats: textindex::IndexStats::default(),
            index_summary: String::new(),
            source_filter: String::new(),
            sources_cache: Vec::new(),
            pending_cache: Vec::new(),
            done_cache: Default::default(),
            ingest_all_armed: false,
            chat_hint: String::new(),
            library_graph: None,
            library_graph_for: usize::MAX,
            server_downloading: false,
            server_download_started: None,
            server_download_done_bytes: 0,
            server_download_total_bytes: 0,
            last_refresh_counts: (usize::MAX, usize::MAX, usize::MAX, usize::MAX),
        }
    }
}

const COMMUNITY_COLORS: [egui::Color32; 12] = [
    egui::Color32::from_rgb(41, 98, 255),
    egui::Color32::from_rgb(0, 166, 126),
    egui::Color32::from_rgb(255, 111, 0),
    egui::Color32::from_rgb(147, 83, 211),
    egui::Color32::from_rgb(229, 57, 53),
    egui::Color32::from_rgb(0, 172, 193),
    egui::Color32::from_rgb(251, 192, 45),
    egui::Color32::from_rgb(121, 85, 72),
    egui::Color32::from_rgb(158, 158, 158),
    egui::Color32::from_rgb(92, 107, 192),
    egui::Color32::from_rgb(38, 166, 154),
    egui::Color32::from_rgb(236, 64, 122),
];

fn type_color(t: &str) -> egui::Color32 {
    match t {
        "entity" => egui::Color32::from_rgb(41, 98, 255),
        "concept" => egui::Color32::from_rgb(0, 166, 126),
        "source" => egui::Color32::from_rgb(255, 111, 0),
        "overview" => egui::Color32::from_rgb(147, 83, 211),
        _ => egui::Color32::from_rgb(158, 158, 158),
    }
}

impl WikiApp {
    fn ensure_project(&mut self) {
        if self.project.is_some() {
            return;
        }
        let path = PathBuf::from(&self.project_path);
        applog::init(path.join(".llmwiki").join("app.log"));
        applog::info("app", &format!("opening project {}", path.display()));
        let existed = Project::is_project(&path);
        let project = if existed {
            Project::open(&path)
        } else {
            match Project::create(&path) {
                Ok(p) => p,
                Err(e) => {
                    applog::error("app", &format!("cannot create project {}: {e}", path.display()));
                    self.status = format!("Cannot create project: {e}");
                    return;
                }
            }
        };
        applog::info(
            "app",
            if existed {
                "existing project opened"
            } else {
                "new project created"
            },
        );
        self.settings = project.load_settings();
        if self.settings.model_path.is_empty() {
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_else(|_| ".".to_string());
            let candidate = Path::new(&home)
                .join("llm-wiki-models")
                .join(llm::MODEL_FILE);
            if candidate.exists() {
                self.settings.model_path = candidate.to_string_lossy().to_string();
            }
        }
        self.conversations = project.load_conversations();
        applog::info(
            "settings",
            &format!(
                "endpoint={} model={} port={} ctx={} model_path={} model_exists={} server_bin={} connected_dir={}",
                self.settings.base_url,
                self.settings.model_label,
                self.settings.port,
                self.settings.ctx_size,
                if self.settings.model_path.is_empty() { "(empty)" } else { &self.settings.model_path },
                !self.settings.model_path.is_empty()
                    && Path::new(&self.settings.model_path).exists(),
                if self.settings.server_bin.is_empty() { "(auto-detect)" } else { &self.settings.server_bin },
                if self.settings.import_dir.is_empty() { "(none)" } else { &self.settings.import_dir },
            ),
        );
        self.refresh_server_bin_cache(true);
        match &self.server_bin_cache {
            Some(bin) => applog::info(
                "settings",
                &format!("llama-server found: {}", bin.display()),
            ),
            None => applog::warn(
                "settings",
                "llama-server NOT found yet — it will be downloaded automatically on first Chat/Ingest, or use Settings → Download llama-server",
            ),
        }
        self.project = Some(project);
        self.refresh_pages();
        self.llm_health = None;
        self.last_health_check = None;
        self.set_last_action(format!(
            "Project opened: {} wiki page(s), {} document(s)",
            self.pages.len(),
            self.sources_cache.len()
        ));
        if let Some(p) = &self.project {
            let stats = textindex::status(p);
            self.index_stats = stats.clone();
            self.index_summary = stats.summary();
            applog::info("index", &stats.summary());
            if stats.pending > 0 {
                self.start_index();
            }
        }
    }

    /// Build/update the extracted-text index in the background. Search and
    /// Chat read this cache, so a library of thousands of PDFs stays fast.
    fn start_index(&mut self) {
        if self.index_busy {
            return;
        }
        let Some(project) = &self.project else { return };
        let root = project.root.clone();
        let tx = self.job_channel();
        self.index_busy = true;
        self.index_started = Some(Instant::now());
        self.index_done_count = 0;
        self.index_total_count = 0;
        self.index_current = "checking which documents need indexing…".to_string();
        self.status =
            "Building text index — extracting document text for Search/Chat…".to_string();
        std::thread::spawn(move || {
            let project = Project::open(&root);
            let tx2 = tx.clone();
            let stats = textindex::build(&project, &mut |done, total, current| {
                let _ = tx2.send(JobMsg::IndexProgress(
                    done,
                    total,
                    current.to_string(),
                ));
            });
            let _ = tx.send(JobMsg::IndexDone(stats));
        });
    }

    fn log_activity(&mut self, level: &str, area: &str, message: String) {
        applog::log(level, area, &message);
        self.activity.push(message);
        if self.activity.len() > 100 {
            self.activity.remove(0);
        }
    }

    fn set_last_action(&mut self, message: String) {
        self.status = message.clone();
        self.last_action = message;
        self.last_action_at = Some(Instant::now());
    }

    fn refresh_server_bin_cache(&mut self, force: bool) {
        let cache_stale = match &self.server_bin_cache {
            Some(bin) => !bin.exists(),
            None => self
                .server_bin_checked_at
                .map(|t| t.elapsed() >= Duration::from_secs(5))
                .unwrap_or(true),
        };
        if force || cache_stale {
            self.server_bin_cache = llm::find_server_bin(&self.settings);
            self.server_bin_checked_at = Some(Instant::now());
        }
    }

    fn model_exists(&self) -> bool {
        !self.settings.model_path.is_empty()
            && Path::new(&self.settings.model_path).exists()
    }

    fn is_local_endpoint(&self) -> bool {
        let lower = self.settings.base_url.to_lowercase();
        lower.contains("127.0.0.1") || lower.contains("localhost") || lower.contains("[::1]")
    }

    fn llm_is_generating(&self) -> bool {
        match self.busy_kind {
            BusyKind::Chat => self.busy_phase.to_lowercase().contains("generating"),
            BusyKind::Ingest => {
                let phase = self.busy_phase.to_lowercase();
                phase.contains("analyzing")
                    || phase.contains("generating wiki")
                    || phase.contains("updating overview")
            }
            BusyKind::None => false,
        }
    }

    fn maybe_check_llm_health(&mut self) {
        if self.project.is_none() || self.health_checking || !self.is_local_endpoint() {
            return;
        }
        if self
            .last_health_check
            .map(|t| t.elapsed() < Duration::from_secs(5))
            .unwrap_or(false)
        {
            return;
        }
        self.health_checking = true;
        self.last_health_check = Some(Instant::now());
        let cfg = self.settings.clone();
        let tx = self.job_channel();
        std::thread::spawn(move || {
            let _ = tx.send(JobMsg::Health(llm::health(&cfg)));
        });
    }

    fn llm_status_line(&self) -> (egui::Color32, String) {
        let green = egui::Color32::from_rgb(46, 160, 67);
        let amber = egui::Color32::from_rgb(210, 140, 0);
        let red = egui::Color32::from_rgb(210, 60, 50);
        let grey = egui::Color32::from_rgb(130, 130, 130);
        let model = if self.settings.model_label.trim().is_empty() {
            "local model".to_string()
        } else {
            self.settings.model_label.clone()
        };
        if self.server_downloading {
            let pct = if self.server_download_total_bytes > 0 {
                format!(
                    " · {} / {}",
                    format_bytes(self.server_download_done_bytes),
                    format_bytes(self.server_download_total_bytes)
                )
            } else {
                String::new()
            };
            return (
                amber,
                format!("LLM: downloading llama-server{pct} — model cannot run yet"),
            );
        }
        if self.llm_phase.to_lowercase().contains("downloading llama-server") {
            let pct = if self.llm_download_total_bytes > 0 {
                format!(
                    " · {} / {}",
                    format_bytes(self.llm_download_done_bytes),
                    format_bytes(self.llm_download_total_bytes)
                )
            } else {
                String::new()
            };
            return (
                amber,
                format!("LLM: downloading llama-server{pct} — then it will load {model}"),
            );
        }
        if self.server_starting || !self.llm_phase.is_empty() {
            let detail = if self.llm_phase.is_empty() {
                "starting llama-server / loading model…".to_string()
            } else {
                self.llm_phase.clone()
            };
            return (amber, format!("LLM: preparing — {detail}"));
        }
        if self.llm_is_generating() {
            return (
                green,
                format!(
                    "LLM: generating on CPU · {model} · {}",
                    self.settings.base_url
                ),
            );
        }
        if self.llm_health == Some(true) {
            return (
                green,
                format!(
                    "LLM: running · {model} · {}",
                    self.settings.base_url
                ),
            );
        }
        if !self.is_local_endpoint() {
            return (
                grey,
                format!(
                    "LLM: remote endpoint configured · {model} · {}",
                    self.settings.base_url
                ),
            );
        }
        if !self.model_exists() {
            return (
                red,
                "LLM: not running — model file not downloaded yet (Settings → Download Qwen3.5-4B)"
                    .to_string(),
            );
        }
        if self.server_bin_cache.is_none() {
            return (
                amber,
                "LLM: not started — llama-server not installed yet; it auto-downloads on first Chat/Learn"
                    .to_string(),
            );
        }
        (
            grey,
            format!(
                "LLM: not started · {model} + llama-server ready · starts automatically for Chat/Learn"
            ),
        )
    }

    fn activity_lines(&self) -> Vec<ActivityLine> {
        let mut lines = Vec::new();
        if self.busy {
            match self.busy_kind {
                BusyKind::Ingest => {
                    let total = self.ingest_total_count.max(1);
                    lines.push(ActivityLine {
                        title: "Learning into wiki (ingest)".to_string(),
                        detail: if self.busy_phase.is_empty() {
                            "LLM reads each document and writes wiki pages; model weights are not trained"
                                .to_string()
                        } else {
                            short_text(&self.busy_phase, 150)
                        },
                        elapsed: self.busy_started.map(|t| t.elapsed()),
                        progress: Some(self.ingest_done_count as f32 / total as f32),
                        progress_label: format!(
                            "{}/{} document(s) done{}",
                            self.ingest_done_count,
                            self.ingest_total_count,
                            if self.ingest_failed_count > 0 {
                                format!(", {} failed", self.ingest_failed_count)
                            } else {
                                String::new()
                            }
                        ),
                    });
                }
                BusyKind::Chat => {
                    lines.push(ActivityLine {
                        title: "Chat".to_string(),
                        detail: if self.busy_phase.is_empty() {
                            "retrieving passages, then asking the LLM…".to_string()
                        } else {
                            short_text(&self.busy_phase, 150)
                        },
                        elapsed: self.busy_started.map(|t| t.elapsed()),
                        progress: None,
                        progress_label: String::new(),
                    });
                }
                BusyKind::None => {}
            }
        }
        if self.index_busy {
            let progress = if self.index_total_count > 0 {
                Some(self.index_done_count as f32 / self.index_total_count as f32)
            } else {
                None
            };
            lines.push(ActivityLine {
                title: "Building text index".to_string(),
                detail: format!(
                    "extracting text for Search/Chat (not training){}",
                    if self.index_current.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", short_text(&self.index_current, 110))
                    }
                ),
                elapsed: self.index_started.map(|t| t.elapsed()),
                progress,
                progress_label: if self.index_total_count > 0 {
                    format!(
                        "{}/{} document(s) in this batch",
                        self.index_done_count, self.index_total_count
                    )
                } else {
                    "checking documents…".to_string()
                },
            });
        }
        if self.folder_busy {
            lines.push(ActivityLine {
                title: "Importing folder".to_string(),
                detail: format!(
                    "scanned {} file(s), copied/updated {} · {}",
                    self.folder_scanned_files,
                    self.folder_copied_files,
                    short_text(&self.folder_current, 110)
                ),
                elapsed: self.folder_started.map(|t| t.elapsed()),
                progress: None,
                progress_label: String::new(),
            });
        }
        if self.search_busy {
            lines.push(ActivityLine {
                title: "Searching".to_string(),
                detail: format!(
                    "wiki + indexed documents for “{}”",
                    short_text(&self.search_active_query, 80)
                ),
                elapsed: self.search_started.map(|t| t.elapsed()),
                progress: None,
                progress_label: String::new(),
            });
        }
        if self.downloading {
            lines.push(ActivityLine {
                title: "Downloading model".to_string(),
                detail: "Qwen3.5-4B GGUF — one-time download".to_string(),
                elapsed: self.download_started.map(|t| t.elapsed()),
                progress: Some(self.download_pct),
                progress_label: if self.download_total_bytes > 0 {
                    format!(
                        "{} / {}",
                        format_bytes(self.download_done_bytes),
                        format_bytes(self.download_total_bytes)
                    )
                } else {
                    format!("{:.0}%", self.download_pct * 100.0)
                },
            });
        }
        if self.server_downloading {
            let progress = if self.server_download_total_bytes > 0 {
                Some(
                    self.server_download_done_bytes as f32
                        / self.server_download_total_bytes as f32,
                )
            } else {
                None
            };
            lines.push(ActivityLine {
                title: "Downloading llama-server".to_string(),
                detail: "llama.cpp CPU build — required to run the model".to_string(),
                elapsed: self.server_download_started.map(|t| t.elapsed()),
                progress,
                progress_label: if self.server_download_total_bytes > 0 {
                    format!(
                        "{} / {}",
                        format_bytes(self.server_download_done_bytes),
                        format_bytes(self.server_download_total_bytes)
                    )
                } else {
                    "contacting GitHub…".to_string()
                },
            });
        }
        if self.server_starting && !self.busy {
            lines.push(ActivityLine {
                title: "Starting LLM".to_string(),
                detail: "launching llama-server and loading the model into RAM…".to_string(),
                elapsed: self.server_start_started.map(|t| t.elapsed()),
                progress: None,
                progress_label: String::new(),
            });
        }
        if self.tg_busy {
            lines.push(ActivityLine {
                title: "Telegram".to_string(),
                detail: if self.tg_detail.is_empty() {
                    "working…".to_string()
                } else {
                    self.tg_detail.clone()
                },
                elapsed: self.tg_started.map(|t| t.elapsed()),
                progress: None,
                progress_label: String::new(),
            });
        }
        if self.ftp_busy {
            lines.push(ActivityLine {
                title: "FTP".to_string(),
                detail: if self.ftp_detail.is_empty() {
                    "working…".to_string()
                } else {
                    self.ftp_detail.clone()
                },
                elapsed: self.ftp_started.map(|t| t.elapsed()),
                progress: None,
                progress_label: String::new(),
            });
        }
        lines
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        let activities = self.activity_lines();
        let (llm_color, llm_text) = self.llm_status_line();
        ui.horizontal_wrapped(|ui| {
            if activities.is_empty() {
                ui.label(
                    egui::RichText::new("Idle")
                        .strong()
                        .color(egui::Color32::from_rgb(46, 160, 67)),
                );
                ui.label(
                    "App is not indexing, learning, searching, or generating — CPU should be near idle.",
                );
            } else {
                ui.add(egui::Spinner::new().size(15.0));
                ui.label(
                    egui::RichText::new(format!(
                        "Working — {} active job(s)",
                        activities.len()
                    ))
                    .strong(),
                );
            }
            ui.separator();
            ui.label(egui::RichText::new(llm_text).strong().color(llm_color));
        });
        for line in &activities {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(&line.title).strong());
                ui.label(&line.detail);
                if let Some(elapsed) = line.elapsed {
                    ui.label(
                        egui::RichText::new(format!("· elapsed {}", format_duration(elapsed)))
                            .small()
                            .weak(),
                    );
                }
                if let Some(progress) = line.progress {
                    ui.add(
                        egui::ProgressBar::new(progress.clamp(0.0, 1.0))
                            .desired_width(180.0)
                            .show_percentage(),
                    );
                }
                if !line.progress_label.is_empty() {
                    ui.label(egui::RichText::new(&line.progress_label).small());
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "Library: {} document(s) · {}/{} indexed · {} pending index · {} wiki page(s) · {} pending Learn/ingest",
                    self.sources_cache.len(),
                    self.index_stats.indexed,
                    self.index_stats.total,
                    self.index_stats.pending,
                    self.pages.len(),
                    self.pending_cache.len()
                ))
                .small()
                .weak(),
            );
            if self.index_stats.errors > 0 || self.index_stats.skipped_large > 0 {
                ui.label(
                    egui::RichText::new(format!(
                        "· index errors {}, skipped over 50 MB {}",
                        self.index_stats.errors, self.index_stats.skipped_large
                    ))
                    .small()
                    .weak(),
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            let age = self
                .last_action_at
                .map(|t| format!(" ({} ago)", format_duration(t.elapsed())))
                .unwrap_or_default();
            ui.label(
                egui::RichText::new(format!(
                    "Last: {}{age} · Index = searchable text · Learn/ingest = LLM writes wiki pages · model itself is not trained",
                    short_text(&self.last_action, 180)
                ))
                .small()
                .weak(),
            );
        });
    }

    fn refresh_pages(&mut self) {
        if let Some(p) = &self.project {
            self.pages = p.list_pages();
            self.graph = Some(graph::build_graph(&self.pages));
            self.sources_cache = p.list_sources();
            let cache = p.load_cache();
            self.done_cache = cache.values().map(|e| e.source.clone()).collect();
            self.pending_cache = self
                .sources_cache
                .iter()
                .filter(|s| {
                    !self.done_cache.contains(*s) && folder_import::is_supported_rel(s)
                })
                .cloned()
                .collect();
            if self.library_graph_for != self.sources_cache.len() {
                self.library_graph = None;
                self.library_graph_for = usize::MAX;
            }
            self.index_stats = textindex::status(p);
            self.index_summary = self.index_stats.summary();
            let sources = self.sources_cache.len();
            let nodes = self.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(0);
            let edges = self.graph.as_ref().map(|g| g.edges.len()).unwrap_or(0);
            let counts = (self.pages.len(), sources, nodes, edges);
            if counts != self.last_refresh_counts {
                self.last_refresh_counts = counts;
                applog::info(
                    "project",
                    &format!(
                        "refreshed: {} wiki pages, {} raw sources, graph {} nodes / {} edges",
                        counts.0, counts.1, counts.2, counts.3
                    ),
                );
            }
        }
    }

    fn reload_log(&mut self) {
        self.log_lines = applog::tail(600);
    }

    fn job_channel(&mut self) -> Sender<JobMsg> {
        if self.job_tx.is_none() {
            let (tx, rx) = channel();
            self.job_tx = Some(tx);
            self.job_rx = Some(rx);
        }
        self.job_tx.clone().unwrap()
    }

    fn poll_jobs(&mut self) {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.job_rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                JobMsg::TgDone(client, res) => {
                    self.tg = Some(*client);
                    self.tg_busy = false;
                    self.tg_started = None;
                    self.tg_detail.clear();
                    match res {
                        Ok(TgOp::Connected(authorized)) => {
                            let msg = format!("Telegram connected (authorized: {authorized})");
                            self.log_activity("INFO", "telegram", msg.clone());
                            self.set_last_action(msg);
                        }
                        Ok(TgOp::CodeSent) => {
                            self.log_activity("INFO", "telegram", "Telegram: login code sent".to_string());
                            self.set_last_action("Telegram: login code sent".to_string());
                        }
                        Ok(TgOp::SignedIn(true)) => {
                            self.log_activity("INFO", "telegram", "Telegram: signed in".to_string());
                            self.set_last_action("Telegram: signed in".to_string());
                        }
                        Ok(TgOp::SignedIn(false)) => {
                            self.tg_need_password = true;
                            self.log_activity(
                                "WARN",
                                "telegram",
                                "Telegram: enter your two-step password".to_string(),
                            );
                        }
                        Ok(TgOp::PasswordDone) => {
                            self.tg_need_password = false;
                            self.log_activity("INFO", "telegram", "Telegram: signed in".to_string());
                            self.set_last_action("Telegram: signed in".to_string());
                        }
                        Ok(TgOp::Chats(chats)) => {
                            let count = chats.len();
                            for ch in chats {
                                if !self.tg_chats.iter().any(|c| c.id == ch.id) {
                                    self.tg_chats.push(ch);
                                }
                            }
                            let msg = format!(
                                "Telegram: received {count} chats; {} known",
                                self.tg_chats.len()
                            );
                            self.log_activity("INFO", "telegram", msg.clone());
                            self.set_last_action(msg);
                        }
                        Ok(TgOp::Files(files)) => {
                            let msg = format!("Telegram: {} document files listed", files.len());
                            self.log_activity("INFO", "telegram", msg.clone());
                            self.set_last_action(msg);
                            self.tg_files = files;
                        }
                        Ok(TgOp::Downloaded(rel)) => {
                            let msg = format!("Telegram: downloaded {rel}");
                            self.log_activity("INFO", "telegram", msg.clone());
                            self.set_last_action(msg);
                            self.refresh_pages();
                            self.start_index();
                            self.start_ingest(vec![rel]);
                        }
                        Err(e) => {
                            let msg = format!("Telegram error: {e}");
                            self.log_activity("ERROR", "telegram", msg.clone());
                            self.set_last_action(msg);
                        }
                    }
                }
                JobMsg::TgConnectFailed(e) => {
                    self.tg_busy = false;
                    self.tg_started = None;
                    self.tg_detail.clear();
                    let msg = format!("Telegram connect failed: {e}");
                    self.log_activity("ERROR", "telegram", msg.clone());
                    self.set_last_action(msg);
                }
                JobMsg::FtpListed(res) => {
                    self.ftp_busy = false;
                    self.ftp_started = None;
                    self.ftp_detail.clear();
                    match res {
                        Ok(entries) => {
                            let msg = format!("FTP: {} entries listed", entries.len());
                            self.log_activity("INFO", "ftp", msg.clone());
                            self.set_last_action(msg);
                            self.ftp_entries = entries;
                        }
                        Err(e) => {
                            let msg = format!("FTP error: {e}");
                            self.log_activity("ERROR", "ftp", msg.clone());
                            self.set_last_action(msg);
                        }
                    }
                }
                JobMsg::FtpDownloaded(res) => {
                    self.ftp_busy = false;
                    self.ftp_started = None;
                    self.ftp_detail.clear();
                    match res {
                        Ok(rel) => {
                            let msg = format!("FTP: downloaded {rel}");
                            self.log_activity("INFO", "ftp", msg.clone());
                            self.set_last_action(msg);
                            self.refresh_pages();
                            self.start_index();
                            self.start_ingest(vec![rel]);
                        }
                        Err(e) => {
                            let msg = format!("FTP error: {e}");
                            self.log_activity("ERROR", "ftp", msg.clone());
                            self.set_last_action(msg);
                        }
                    }
                }
                JobMsg::FolderProgress(scanned, copied, current) => {
                    self.folder_scanned_files = scanned;
                    self.folder_copied_files = copied;
                    self.folder_current = current;
                }
                JobMsg::FolderImported(res, ingest_after) => {
                    self.folder_busy = false;
                    self.folder_started = None;
                    self.folder_current.clear();
                    match res {
                        Ok(report) => {
                            let changed = report.changed_sources();
                            let summary = report.summary();
                            self.log_activity("INFO", "folder-import", summary.clone());
                            self.set_last_action(summary);
                            self.refresh_pages();
                            self.start_index();
                            if ingest_after {
                                if changed.is_empty() {
                                    self.log_activity(
                                        "INFO",
                                        "folder-import",
                                        "No new or changed files to ingest".to_string(),
                                    );
                                } else {
                                    self.start_ingest(changed);
                                }
                            }
                        }
                        Err(e) => {
                            let msg = format!("Folder import failed: {e}");
                            self.log_activity("ERROR", "folder-import", msg.clone());
                            self.set_last_action(msg);
                        }
                    }
                }
                JobMsg::Diagnostics(text) => {
                    self.log_activity("INFO", "diagnostics", text.clone());
                    self.set_last_action(text);
                    self.reload_log();
                }
                JobMsg::Progress(s) => {
                    self.status = s.clone();
                    self.busy_phase = s.clone();
                    self.log_activity("INFO", "job", s);
                }
                JobMsg::BusyPhase(s) => {
                    self.status = s.clone();
                    self.busy_phase = s;
                }
                JobMsg::LlmPhase(s, bytes) => {
                    if self.llm_phase != s {
                        self.llm_phase_started = Some(Instant::now());
                    }
                    self.llm_phase = s;
                    if let Some((done, total)) = bytes {
                        self.llm_download_done_bytes = done;
                        self.llm_download_total_bytes = total;
                    }
                }
                JobMsg::IngestDone(src, res) => match res {
                    Ok(msg) => {
                        self.ingest_done_count += 1;
                        let done_msg = format!("✓ Learned {src}: {msg}");
                        self.log_activity("INFO", "ingest", done_msg.clone());
                        self.set_last_action(done_msg);
                        self.refresh_pages();
                    }
                    Err(e) => {
                        self.ingest_done_count += 1;
                        self.ingest_failed_count += 1;
                        let msg = format!("✗ Learn/ingest failed for {src}: {e}");
                        self.log_activity("ERROR", "ingest", msg.clone());
                        self.set_last_action(msg);
                    }
                },
                JobMsg::IngestQueueFinished(success, failed) => {
                    let elapsed = self
                        .busy_started
                        .map(|t| format!(" in {}", format_duration(t.elapsed())))
                        .unwrap_or_default();
                    self.busy = false;
                    self.busy_kind = BusyKind::None;
                    self.busy_phase.clear();
                    self.busy_started = None;
                    self.llm_phase.clear();
                    self.llm_phase_started = None;
                    self.llm_download_done_bytes = 0;
                    self.llm_download_total_bytes = 0;
                    self.last_health_check = None;
                    self.refresh_pages();
                    self.set_last_action(format!(
                        "Learn/ingest queue finished{elapsed}: {success} succeeded, {failed} failed"
                    ));
                }
                JobMsg::ChatDone(res) => {
                    let elapsed = self
                        .busy_started
                        .map(|t| format!(" in {}", format_duration(t.elapsed())))
                        .unwrap_or_default();
                    self.busy = false;
                    self.busy_kind = BusyKind::None;
                    self.busy_phase.clear();
                    self.busy_started = None;
                    self.llm_phase.clear();
                    self.llm_phase_started = None;
                    self.llm_download_done_bytes = 0;
                    self.llm_download_total_bytes = 0;
                    self.last_health_check = None;
                    match res {
                        Ok(answer) => {
                            applog::info(
                                "chat",
                                &format!("answer received: {} characters", answer.chars().count()),
                            );
                            if let Some(conv) = self.conversations.get_mut(self.active_conv) {
                                conv.messages.push(ChatMsg {
                                    role: "assistant".to_string(),
                                    content: answer,
                                });
                            }
                            if let Some(p) = &self.project {
                                p.save_conversations(&self.conversations);
                            }
                            self.set_last_action(format!("Chat answer ready{elapsed}"));
                        }
                        Err(e) => {
                            let msg = format!("Chat failed{elapsed}: {e}");
                            self.log_activity("ERROR", "chat", msg.clone());
                            self.set_last_action(msg);
                            if let Some(conv) = self.conversations.get_mut(self.active_conv) {
                                conv.messages.push(ChatMsg {
                                    role: "assistant".to_string(),
                                    content: format!(
                                        "⚠ Chat failed: {e}

Open the Log tab for diagnostics. Chat needs the LLM endpoint reachable; grounded answers can come from wiki pages or indexed documents."
                                    ),
                                });
                            }
                            if let Some(p) = &self.project {
                                p.save_conversations(&self.conversations);
                            }
                        }
                    }
                }
                JobMsg::Download(done, total) => {
                    self.download_done_bytes = done;
                    self.download_total_bytes = total;
                    if total > 0 {
                        self.download_pct = done as f32 / total as f32;
                    }
                }
                JobMsg::DownloadDone(res) => {
                    self.downloading = false;
                    self.download_started = None;
                    match res {
                        Ok(()) => {
                            self.log_activity("INFO", "model", "Model downloaded".to_string());
                            if let Some(p) = &self.project {
                                self.settings = p.load_settings();
                            }
                            self.refresh_server_bin_cache(true);
                            self.last_health_check = None;
                            self.set_last_action(
                                "Model downloaded — LLM can start on first Chat/Learn".to_string(),
                            );
                        }
                        Err(e) => {
                            let msg = format!("Model download failed: {e}");
                            self.log_activity("ERROR", "model", msg.clone());
                            self.set_last_action(msg);
                        }
                    }
                }
                JobMsg::IndexProgress(done, total, current) => {
                    self.index_done_count = done;
                    self.index_total_count = total;
                    self.index_current = current;
                    if total > 0 {
                        self.status = format!(
                            "Building text index for Search/Chat: {done}/{total} extracted…"
                        );
                    }
                }
                JobMsg::IndexDone(stats) => {
                    let elapsed = self
                        .index_started
                        .map(|t| format!(" in {}", format_duration(t.elapsed())))
                        .unwrap_or_default();
                    self.index_busy = false;
                    self.index_started = None;
                    self.index_current.clear();
                    self.index_stats = stats;
                    self.index_summary = self.index_stats.summary();
                    let summary = self.index_summary.clone();
                    self.log_activity("INFO", "index", summary.clone());
                    self.set_last_action(format!("Text index ready{elapsed}: {summary}"));
                    self.refresh_pages();
                }
                JobMsg::SearchDone(hits, stats, query, secs) => {
                    self.search_busy = false;
                    self.search_started = None;
                    self.search_active_query.clear();
                    self.source_search_results = hits;
                    self.search_summary = format!(
                        "{} wiki hit(s), {} source hit(s); searched {} pages and {} indexed documents in {:.2}s{}",
                        self.search_results.len(),
                        self.source_search_results.len(),
                        self.pages.len(),
                        stats.scanned,
                        secs,
                        if stats.not_indexed > 0 {
                            format!(
                                "; {} document(s) not indexed yet (file-name matches only) — indexing runs in the background, see Sources",
                                stats.not_indexed
                            )
                        } else {
                            String::new()
                        }
                    );
                    applog::info(
                        "search",
                        &format!("query={query:?}; {}", self.search_summary),
                    );
                    if stats.skipped_large > 0 {
                        applog::warn(
                            "search",
                            &format!("skipped {} source(s) over 50 MB", stats.skipped_large),
                        );
                    }
                    self.set_last_action(format!(
                        "Search finished: {}",
                        self.search_summary.clone()
                    ));
                }
                JobMsg::ServerDownloadProgress(done, total) => {
                    self.server_download_done_bytes = done;
                    self.server_download_total_bytes = total;
                }
                JobMsg::ServerDownloadDone(res) => {
                    self.server_downloading = false;
                    self.server_download_started = None;
                    match res {
                        Ok(bin) => {
                            self.settings.server_bin = bin.to_string_lossy().to_string();
                            if let Some(p) = &self.project {
                                p.save_settings(&self.settings);
                            }
                            self.refresh_server_bin_cache(true);
                            self.last_health_check = None;
                            self.server_state =
                                format!("llama-server ready: {}", bin.display());
                            let msg = format!("llama-server downloaded: {}", bin.display());
                            self.log_activity("INFO", "llm", msg.clone());
                            self.set_last_action(msg);
                        }
                        Err(e) => {
                            let msg = format!("llama-server download failed: {e}");
                            self.server_state = msg.clone();
                            self.log_activity("ERROR", "llm", msg.clone());
                            self.set_last_action(msg);
                        }
                    }
                }
                JobMsg::ServerDone(res) => {
                    self.server_starting = false;
                    self.server_start_started = None;
                    self.llm_phase.clear();
                    self.llm_phase_started = None;
                    self.llm_download_done_bytes = 0;
                    self.llm_download_total_bytes = 0;
                    match res {
                        Ok((handle, msg)) => {
                            // Keep the handle in the app. Dropping it would kill
                            // the managed llama-server process.
                            self.server = Some(handle);
                            self.llm_health = Some(true);
                            self.server_state = msg.clone();
                            self.log_activity("INFO", "llm", msg.clone());
                            self.set_last_action(msg);
                        }
                        Err(e) => {
                            self.llm_health = Some(false);
                            let msg = format!("LLM server error: {e}");
                            self.server_state = msg.clone();
                            self.log_activity("ERROR", "llm", msg.clone());
                            self.set_last_action(msg);
                        }
                    }
                }
                JobMsg::ServerAlreadyRunning => {
                    self.server_starting = false;
                    self.server_start_started = None;
                    self.llm_phase.clear();
                    self.llm_phase_started = None;
                    self.llm_health = Some(true);
                    self.server_state = format!(
                        "LLM server: already running · {} · {}",
                        self.settings.model_label, self.settings.base_url
                    );
                    self.set_last_action(self.server_state.clone());
                }
                JobMsg::Health(reachable) => {
                    self.health_checking = false;
                    self.llm_health = Some(reachable);
                    if reachable {
                        self.server_state = format!(
                            "LLM server: running · {} · {}",
                            self.settings.model_label, self.settings.base_url
                        );
                    } else if !self.server_starting && self.llm_phase.is_empty() {
                        self.server_state = if !self.model_exists() {
                            "LLM server: not running — model not downloaded".to_string()
                        } else if self.server_bin_cache.is_none() {
                            "LLM server: not started — llama-server not installed yet".to_string()
                        } else {
                            "LLM server: not started — starts automatically for Chat/Learn"
                                .to_string()
                        };
                    }
                }
            }
        }
    }

    fn tg_op<F>(&mut self, detail: &str, op: F)
    where
        F: FnOnce(&mut TgClient) -> Result<TgOp, String> + Send + 'static,
    {
        let Some(mut client) = self.tg.take() else {
            applog::warn("telegram", "operation ignored: Telegram is not connected");
            self.set_last_action(
                "Telegram operation ignored: connect Telegram first".to_string(),
            );
            return;
        };
        let tx = self.job_channel();
        self.tg_busy = true;
        self.tg_detail = detail.to_string();
        self.tg_started = Some(Instant::now());
        self.status = format!("Telegram: {detail}");
        std::thread::spawn(move || {
            let res = op(&mut client);
            let _ = tx.send(JobMsg::TgDone(Box::new(client), res));
        });
    }

    fn tg_connect(&mut self) {
        if self.tg_busy {
            applog::warn("telegram", "connect ignored: another Telegram operation is running");
            return;
        }
        let Some(project) = &self.project else { return };
        applog::info(
            "telegram",
            &format!("connecting helper (api_id configured: {})", self.settings.tg_api_id != 0),
        );
        let session = project.root.join(".llmwiki").join("telegram.session");
        let api_id = self.settings.tg_api_id;
        let api_hash = self.settings.tg_api_hash.clone();
        let tx = self.job_channel();
        self.tg_busy = true;
        self.tg_detail = "connecting to Telegram…".to_string();
        self.tg_started = Some(Instant::now());
        self.status = "Telegram: connecting…".to_string();
        std::thread::spawn(move || match TgClient::spawn(api_id, &api_hash, &session) {
            Ok(client) => {
                let authorized = client.authorized;
                let _ = tx.send(JobMsg::TgDone(
                    Box::new(client),
                    Ok(TgOp::Connected(authorized)),
                ));
            }
            Err(e) => {
                let _ = tx.send(JobMsg::TgConnectFailed(e));
            }
        });
    }

    fn ftp_cfg(&self) -> ftp::FtpConfig {
        ftp::FtpConfig {
            host: self.settings.ftp_host.clone(),
            port: self.settings.ftp_port,
            user: self.settings.ftp_user.clone(),
            password: self.settings.ftp_password.clone(),
            path: self.settings.ftp_path.clone(),
            ftps: false,
        }
    }

    fn start_folder_import(&mut self, dir: PathBuf) {
        if self.folder_busy {
            applog::warn("folder-import", "import ignored: a folder import is already running");
            return;
        }
        let Some(project) = &self.project else { return };
        let root = project.root.clone();
        let ingest_after = self.ingest_after_folder;
        self.settings.import_dir = dir.to_string_lossy().to_string();
        project.save_settings(&self.settings);
        applog::info(
            "folder-import",
            &format!(
                "connected directory set to {}; ingest_after={ingest_after}",
                dir.display()
            ),
        );
        let tx = self.job_channel();
        self.folder_busy = true;
        self.folder_started = Some(Instant::now());
        self.folder_scanned_files = 0;
        self.folder_copied_files = 0;
        self.folder_current = dir.to_string_lossy().to_string();
        self.status = format!("Scanning {} recursively…", dir.display());
        std::thread::spawn(move || {
            let project = Project::open(&root);
            let tx2 = tx.clone();
            let mut last_sent = Instant::now() - Duration::from_secs(1);
            let res = folder_import::import_directory_with_progress(
                &project,
                &dir,
                &mut |scanned, copied, current| {
                    if last_sent.elapsed() >= Duration::from_millis(100) {
                        last_sent = Instant::now();
                        let _ = tx2.send(JobMsg::FolderProgress(
                            scanned,
                            copied,
                            current.to_string(),
                        ));
                    }
                },
            );
            let _ = tx.send(JobMsg::FolderImported(res, ingest_after));
        });
    }

    fn start_ingest(&mut self, sources: Vec<String>) {
        if self.busy {
            applog::warn(
                "ingest",
                &format!("ingest request ignored: another job is running ({} sources)", sources.len()),
            );
            self.set_last_action(
                "Learn/ingest not started: another Chat/Learn job is already running"
                    .to_string(),
            );
            return;
        }
        if sources.is_empty() {
            applog::warn("ingest", "ingest request ignored: no sources selected");
            self.set_last_action("Learn/ingest not started: no documents selected".to_string());
            return;
        }
        let Some(project) = &self.project else { return };
        let root = project.root.clone();
        let cfg = self.settings.clone();
        applog::info(
            "ingest",
            &format!(
                "queue started: {} source(s), endpoint={}, model={}",
                sources.len(),
                cfg.base_url,
                cfg.model_label
            ),
        );
        for src in &sources {
            applog::info("ingest", &format!("queued {src}"));
        }
        let tx = self.job_channel();
        self.busy = true;
        self.busy_kind = BusyKind::Ingest;
        self.busy_started = Some(Instant::now());
        self.ingest_done_count = 0;
        self.ingest_total_count = sources.len();
        self.ingest_failed_count = 0;
        self.busy_phase =
            "preparing LLM — checking endpoint, downloading/starting llama-server if needed…"
                .to_string();
        self.status = format!(
            "Learning into wiki: preparing LLM for {} document(s)…",
            sources.len()
        );
        std::thread::spawn(move || {
            let project = Project::open(&root);
            let tx_llm = tx.clone();
            let _server_guard = match llm::ensure_local_server_with_progress(
                &cfg,
                &mut |phase, bytes| {
                    let _ = tx_llm.send(JobMsg::LlmPhase(phase.to_string(), bytes));
                },
            ) {
                Ok(handle) => handle,
                Err(e) => {
                    let total = sources.len();
                    for src in &sources {
                        let _ = tx.send(JobMsg::IngestDone(src.clone(), Err(e.clone())));
                    }
                    let _ = tx.send(JobMsg::IngestQueueFinished(0, total));
                    return;
                }
            };
            let _ = tx.send(JobMsg::LlmPhase(String::new(), None));
            let total = sources.len();
            let mut success = 0usize;
            let mut failed = 0usize;
            for (i, src) in sources.iter().enumerate() {
                let _ = tx.send(JobMsg::BusyPhase(format!(
                    "document {}/{} · {src} · extracting text…",
                    i + 1,
                    total
                )));
                let tx2 = tx.clone();
                let src_for_progress = src.clone();
                let mut progress = move |s: &str| {
                    let _ = tx2.send(JobMsg::Progress(format!(
                        "document {}/{} · {src_for_progress}: {s}",
                        i + 1,
                        total
                    )));
                };
                let res = ingest::ingest_source(&project, &cfg, src, &mut progress)
                    .map(|o| o.message)
                    .map_err(|e| e);
                if res.is_ok() {
                    success += 1;
                } else {
                    failed += 1;
                }
                let _ = tx.send(JobMsg::IngestDone(src.clone(), res));
            }
            let _ = tx.send(JobMsg::IngestQueueFinished(success, failed));
        });
    }

    fn ask_chat(&mut self) {
        let question = self.chat_input.trim().to_string();
        if question.is_empty() {
            applog::warn("chat", "ask ignored: empty question");
            self.chat_hint =
                "Type a question in the box below first, then press Ask (or Enter).".to_string();
            self.set_last_action(self.chat_hint.clone());
            return;
        }
        self.chat_hint.clear();
        if self.busy {
            applog::warn("chat", "ask ignored: another job is running");
            self.set_last_action(
                "Chat not started: another Chat/Learn job is already running".to_string(),
            );
            return;
        }
        self.refresh_pages();
        applog::info(
            "chat",
            &format!(
                "question received ({} chars); {} wiki pages; endpoint={}; model={}",
                question.chars().count(),
                self.pages.len(),
                self.settings.base_url,
                self.settings.model_label
            ),
        );
        if self.conversations.is_empty() {
            self.conversations.push(Conversation {
                title: "New conversation".to_string(),
                messages: Vec::new(),
            });
            self.active_conv = 0;
        }
        let idx = self.active_conv.min(self.conversations.len() - 1);
        self.active_conv = idx;
        if self.conversations[idx].messages.is_empty() {
            self.conversations[idx].title = question.chars().take(40).collect();
        }
        self.conversations[idx].messages.push(ChatMsg {
            role: "user".to_string(),
            content: question.clone(),
        });
        self.chat_input.clear();
        if let Some(p) = &self.project {
            p.save_conversations(&self.conversations);
        }
        let cfg = self.settings.clone();
        let pages = self.pages.clone();
        let project_root = self.project.as_ref().map(|p| p.root.clone());
        let g = Some(graph::build_graph(&pages));
        let history: Vec<(String, String)> = self.conversations[idx]
            .messages
            .iter()
            .map(|m| (m.role.clone(), m.content.clone()))
            .collect();
        let tx = self.job_channel();
        self.busy = true;
        self.busy_kind = BusyKind::Chat;
        self.busy_started = Some(Instant::now());
        self.busy_phase = "searching wiki pages + indexed document passages…".to_string();
        self.status = "Chat: searching your wiki and documents…".to_string();
        std::thread::spawn(move || {
            // Retrieval first: wiki pages AND the raw documents themselves
            // (through the text index), so Chat works before ingest too.
            let hits = search::search(&pages, g.as_ref(), &question, 5);
            let (source_hits, sstats) = match &project_root {
                Some(root) => {
                    let project = Project::open(root);
                    search::search_sources(&project, &question, 8)
                }
                None => Default::default(),
            };
            let usable_sources: Vec<&search::SourceHit> = source_hits
                .iter()
                .filter(|h| !h.excerpt.trim().is_empty())
                .collect();
            applog::info(
                "chat",
                &format!(
                    "retrieval: {} wiki hit(s) from {} pages, {} document passage(s) from {} indexed documents ({} not indexed yet)",
                    hits.len(),
                    pages.len(),
                    usable_sources.len(),
                    sstats.scanned,
                    sstats.not_indexed
                ),
            );
            let _ = tx.send(JobMsg::BusyPhase(format!(
                "found {} wiki page(s) + {} document passage(s) from {} indexed document(s); preparing LLM…",
                hits.len(),
                usable_sources.len(),
                sstats.scanned
            )));
            if hits.is_empty() && usable_sources.is_empty() {
                let msg = if sstats.scanned == 0 && sstats.not_indexed > 0 {
                    format!(
                        "I cannot answer from your documents yet: {} document(s) are still being indexed for Search/Chat (see the progress in Sources), and no wiki pages cover this question. Wait for indexing to finish, then ask again — or ingest specific documents in Sources to build wiki pages.",
                        sstats.not_indexed
                    )
                } else {
                    "I found no matching passages in your wiki pages or indexed documents for this question. Try different words, check the spelling, or ingest the relevant documents in Sources so wiki pages are built from them.".to_string()
                };
                let _ = tx.send(JobMsg::ChatDone(Ok(msg)));
                return;
            }
            let tx_llm = tx.clone();
            let _server_guard = match llm::ensure_local_server_with_progress(
                &cfg,
                &mut |phase, bytes| {
                    let _ = tx_llm.send(JobMsg::LlmPhase(phase.to_string(), bytes));
                },
            ) {
                Ok(handle) => handle,
                Err(e) => {
                    let _ = tx.send(JobMsg::ChatDone(Err(e)));
                    return;
                }
            };
            let _ = tx.send(JobMsg::LlmPhase(String::new(), None));
            let mut context = String::new();
            for (i, _) in &hits {
                context.push_str(&format!(
                    "\n--- Wiki page [[{}]] ---\n{}\n",
                    pages[*i].title,
                    pages[*i].body.chars().take(3000).collect::<String>()
                ));
            }
            for hit in usable_sources.iter().take(6) {
                if context.chars().count() > 14000 {
                    break;
                }
                context.push_str(&format!(
                    "\n--- Document {} ---\n{}\n",
                    hit.rel_path, hit.excerpt
                ));
            }
            let mut msgs: Vec<(String, String)> = vec![(
                "system".to_string(),
                "You are the chat assistant of a personal wiki. Answer using only the wiki pages and document passages provided in the first user message. Cite wiki pages as [[Title]] and documents by their file path. If the provided material does not cover the question, say so.".to_string(),
            )];
            let mut hist = history.clone();
            if let Some(last) = hist.last_mut() {
                last.1 = format!("Material from the wiki and documents:{context}\n\nQuestion: {}", last.1);
            }
            msgs.extend(hist);
            let _ = tx.send(JobMsg::BusyPhase(
                "LLM generating answer on CPU — high CPU use is expected here…".to_string(),
            ));
            let res = llm::chat_multi(&cfg, &msgs, 1500);
            let _ = tx.send(JobMsg::ChatDone(res));
        });
    }
}

impl eframe::App for WikiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.started {
            self.started = true;
            self.ensure_project();
        }
        self.poll_jobs();
        self.refresh_server_bin_cache(false);
        self.maybe_check_llm_health();
        if self.busy
            || self.downloading
            || self.folder_busy
            || self.tg_busy
            || self.ftp_busy
            || self.index_busy
            || self.search_busy
            || self.server_downloading
            || self.server_starting
        {
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            // Keep elapsed/last-action ages and LLM health reasonably fresh
            // without spinning the UI while idle.
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        let mut go: Option<View> = None;
        egui::SidePanel::left("rail")
            .resizable(false)
            .exact_width(86.0)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("LLM Wiki").strong());
                    ui.label(egui::RichText::new("Rust · local").small());
                    ui.add_space(10.0);
                    for (view, label) in [
                        (View::Wiki, "Wiki"),
                        (View::Sources, "Sources"),
                        (View::Search, "Search"),
                        (View::Graph, "Graph"),
                        (View::Chat, "Chat"),
                        (View::Lint, "Lint"),
                        (View::Log, "Log"),
                        (View::Settings, "Settings"),
                    ] {
                        let selected = self.view == view;
                        let mut btn = egui::Button::new(label).min_size(egui::vec2(70.0, 34.0));
                        if selected {
                            btn = btn.fill(egui::Color32::from_rgb(41, 98, 255));
                        }
                        if ui.add(btn).clicked() {
                            go = Some(view);
                        }
                        ui.add_space(4.0);
                    }
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new(format!("{} pages", self.pages.len())).small(),
                    );
                    let active_jobs = self.activity_lines().len();
                    if active_jobs > 0 {
                        ui.label(
                            egui::RichText::new(format!("working: {active_jobs} job(s)"))
                                .small(),
                        );
                    } else {
                        ui.label(egui::RichText::new("idle").small());
                    }
                });
            });
        if let Some(v) = go {
            self.view = v;
            let name = match v {
                View::Wiki => "Wiki",
                View::Sources => "Sources",
                View::Search => "Search",
                View::Graph => "Graph",
                View::Chat => "Chat",
                View::Lint => "Lint",
                View::Log => "Log",
                View::Settings => "Settings",
            };
            applog::info("ui", &format!("opened {name} view"));
            if matches!(v, View::Search | View::Graph | View::Chat | View::Sources) {
                self.refresh_pages();
            }
            if v == View::Graph {
                let nodes = self.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(0);
                let edges = self.graph.as_ref().map(|g| g.edges.len()).unwrap_or(0);
                applog::info(
                    "graph",
                    &format!("graph view: {} pages, {nodes} nodes, {edges} edges", self.pages.len()),
                );
            }
            if v == View::Log {
                self.reload_log();
            }
        }

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            self.status_bar(ui);
        });

        match self.view {
            View::Wiki => self.wiki_view(ctx),
            View::Sources => self.sources_view(ctx),
            View::Search => self.search_view(ctx),
            View::Graph => self.graph_view(ctx),
            View::Chat => self.chat_view(ctx),
            View::Lint => self.lint_view(ctx),
            View::Log => self.log_view(ctx),
            View::Settings => self.settings_view(ctx),
        }
    }
}

impl WikiApp {
    fn wiki_view(&mut self, ctx: &egui::Context) {
        let mut open_page: Option<String> = None;
        egui::SidePanel::left("page_list")
            .resizable(true)
            .default_width(250.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Pages");
                    if ui.button("Rebuild index").clicked() {
                        if let Some(p) = &self.project {
                            let _ = p.rebuild_index();
                        }
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for kind in ["overview", "source", "entity", "concept", "other"] {
                        let group: Vec<&WikiPage> =
                            self.pages.iter().filter(|p| p.page_type == kind).collect();
                        if group.is_empty() {
                            continue;
                        }
                        ui.label(egui::RichText::new(format!("{}s ({})", kind, group.len())).strong());
                        for p in group {
                            let selected = self.selected_page.as_deref() == Some(p.rel_path.as_str());
                            if ui
                                .selectable_label(selected, format!("[[{}]]", p.title))
                                .clicked()
                            {
                                open_page = Some(p.rel_path.clone());
                            }
                        }
                        ui.add_space(6.0);
                    }
                });
            });
        if let Some(rel) = open_page {
            self.selected_page = Some(rel);
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            let page = self
                .selected_page
                .as_ref()
                .and_then(|rel| self.pages.iter().find(|p| &p.rel_path == rel))
                .or_else(|| self.pages.first());
            match page {
                Some(p) => {
                    ui.heading(&p.title);
                    ui.label(
                        egui::RichText::new(format!(
                            "type: {} · sources: {} · {}",
                            p.page_type,
                            if p.sources.is_empty() {
                                "—".to_string()
                            } else {
                                p.sources.join(", ")
                            },
                            p.rel_path
                        ))
                        .small()
                        .weak(),
                    );
                    ui.separator();
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        render_markdown(ui, &p.body);
                    });
                }
                None => {
                    ui.label("No pages yet. Add sources and ingest them.");
                }
            }
        });
    }

    fn sources_view(&mut self, ctx: &egui::Context) {
        let mut add_files = false;
        let mut ingest: Vec<String> = Vec::new();
        let mut tg_connect_click = false;
        let mut tg_send_code = false;
        let mut tg_sign_in = false;
        let mut tg_password_click = false;
        let mut tg_load_chats = false;
        let mut tg_resolve_click = false;
        let mut tg_select: Option<i64> = None;
        let mut tg_load_files = false;
        let mut tg_download: Option<(i64, i64, String)> = None;
        let mut ftp_list_click = false;
        let mut ftp_download: Option<String> = None;
        let mut save_settings = false;
        let mut choose_folder = false;
        let mut rescan_folder = false;
        let mut start_index_click = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Sources");
                if ui.button("Add source files…").clicked() {
                    add_files = true;
                }
                if ui.button("Refresh").clicked() {
                    self.refresh_pages();
                }
            });
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Connected directory (recursive)").strong());
            ui.label(
                egui::RichText::new(
                    "Choose a folder and the app scans it and every subdirectory, copies supported documents into raw/sources while preserving the folder structure, and remembers the directory so you can rescan it later. Supported: txt, md, pdf, epub, docx, pptx, xlsx, svg, csv, json, log, org. After adding, documents are indexed in the background so Search and Chat can use them immediately — ingest (building wiki pages with the LLM) is separate and optional per document.",
                )
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                ui.label("Directory:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.import_dir)
                        .desired_width(520.0),
                );
                if ui
                    .add_enabled(!self.folder_busy, egui::Button::new("Choose folder…"))
                    .clicked()
                {
                    choose_folder = true;
                }
                if ui
                    .add_enabled(
                        !self.folder_busy && !self.settings.import_dir.trim().is_empty(),
                        egui::Button::new("Scan / rescan"),
                    )
                    .clicked()
                {
                    rescan_folder = true;
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut self.ingest_after_folder,
                    "Ingest new/changed files after adding (can take a long time for many books)",
                );
                if self.folder_busy {
                    ui.label("Scanning directory…");
                }
            });
            ui.separator();
            // Index status: this is what makes Search/Chat work on the raw
            // library before (or without) LLM ingest.
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Text index (Search/Chat):").strong());
                if self.index_busy {
                    ui.label(format!(
                        "indexing… {}/{} documents extracted",
                        self.index_done_count, self.index_total_count
                    ));
                    if self.index_total_count > 0 {
                        ui.add(
                            egui::ProgressBar::new(
                                self.index_done_count as f32
                                    / self.index_total_count as f32,
                            )
                            .desired_width(220.0),
                        );
                    }
                } else {
                    ui.label(if self.index_summary.is_empty() {
                        "not built yet".to_string()
                    } else {
                        self.index_summary.clone()
                    });
                    if ui.button("Build / update index").clicked() {
                        start_index_click = true;
                    }
                }
            });
            let sources = self.sources_cache.clone();
            let cached_pages = self.done_cache.clone();
            let pending = self.pending_cache.clone();
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} source file(s), {} pending ingest, {} wiki page(s)",
                    sources.len(),
                    pending.len(),
                    self.pages.len()
                ));
                if ui
                    .add_enabled(
                        !pending.is_empty() && !self.busy,
                        egui::Button::new("Ingest next 10"),
                    )
                    .clicked()
                {
                    ingest = pending.iter().take(10).cloned().collect();
                }
                if ui
                    .add_enabled(
                        pending.len() > 10 && !self.busy,
                        egui::Button::new("Ingest next 50"),
                    )
                    .clicked()
                {
                    ingest = pending.iter().take(50).cloned().collect();
                }
                let all_label = if self.ingest_all_armed {
                    format!(
                        "Really ingest ALL {}? Each document takes minutes on CPU — click again to confirm",
                        pending.len()
                    )
                } else {
                    format!("Ingest all pending ({})", pending.len())
                };
                if ui
                    .add_enabled(
                        !pending.is_empty() && !self.busy,
                        egui::Button::new(all_label),
                    )
                    .clicked()
                {
                    if self.ingest_all_armed {
                        self.ingest_all_armed = false;
                        ingest = pending.clone();
                    } else {
                        self.ingest_all_armed = true;
                    }
                }
            });
            ui.label(
                egui::RichText::new(
                    "Ingest builds wiki pages with the local LLM and is slow per document — for a big library, ingest the documents you care about (or use Search to find them first). Search, Chat and the library graph work from the text index without ingest.",
                )
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                ui.label("Filter sources:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.source_filter)
                        .desired_width(360.0)
                        .hint_text("e.g. NSX, Unity, PowerStore"),
                );
            });
            ui.add_space(6.0);
            let filter = self.source_filter.trim().to_lowercase();
            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut shown = 0usize;
                for s in &sources {
                    if !filter.is_empty() && !s.to_lowercase().contains(&filter) {
                        continue;
                    }
                    shown += 1;
                    if shown > 400 {
                        ui.label(
                            egui::RichText::new(
                                "…showing first 400 matches — refine the filter to see more.",
                            )
                            .small()
                            .weak(),
                        );
                        break;
                    }
                    ui.horizontal(|ui| {
                        let done = cached_pages.contains(s);
                        let supported = folder_import::is_supported_rel(s);
                        ui.label(if done {
                            "✓"
                        } else if supported {
                            "•"
                        } else {
                            "⊘"
                        });
                        ui.label(s);
                        if !supported {
                            ui.label(egui::RichText::new("unsupported format").small().weak());
                        } else if !done
                            && ui
                                .add_enabled(!self.busy, egui::Button::new("Ingest"))
                                .clicked()
                        {
                            ingest = vec![s.clone()];
                        }
                    });
                }
                if sources.is_empty() {
                    ui.label("No sources yet — connect a directory above, or add documents (txt, md, pdf, epub, docx, csv, json, org).");
                }
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Activity").strong());
                ui.separator();
                for line in self.activity.iter().rev().take(14) {
                    ui.label(egui::RichText::new(line).small());
                }

                // ---------------- Telegram ----------------
                ui.add_space(14.0);
                ui.label(egui::RichText::new("Telegram (your own account)").strong());
                ui.separator();
                ui.label(
                    egui::RichText::new(
                        "Connect with your own Telegram account to import document files from channels and groups you are in, any public channel by @name, and your Saved Messages. You need an API ID and API Hash from my.telegram.org (free). The login code arrives in your Telegram app. Imported files land in raw/sources and are ingested like any source.",
                    )
                    .small()
                    .weak(),
                );
                if self.tg.is_none() {
                    ui.horizontal(|ui| {
                        ui.label("API ID:");
                        let mut id_text = if self.settings.tg_api_id == 0 {
                            String::new()
                        } else {
                            self.settings.tg_api_id.to_string()
                        };
                        if ui.text_edit_singleline(&mut id_text).changed() {
                            self.settings.tg_api_id = id_text.trim().parse().unwrap_or(0);
                        }
                        ui.label("API Hash:");
                        ui.text_edit_singleline(&mut self.settings.tg_api_hash);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Phone (with country code):");
                        ui.text_edit_singleline(&mut self.settings.tg_phone);
                        if ui
                            .add_enabled(!self.tg_busy, egui::Button::new("Connect"))
                            .clicked()
                        {
                            tg_connect_click = true;
                            save_settings = true;
                        }
                    });
                } else if self.tg.as_ref().map(|c| !c.authorized).unwrap_or(false) {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!self.tg_busy, egui::Button::new("Send login code"))
                            .clicked()
                        {
                            tg_send_code = true;
                        }
                        ui.label("Code:");
                        ui.text_edit_singleline(&mut self.tg_code);
                        if ui
                            .add_enabled(!self.tg_busy, egui::Button::new("Sign in"))
                            .clicked()
                        {
                            tg_sign_in = true;
                        }
                    });
                    if self.tg_need_password {
                        ui.horizontal(|ui| {
                            ui.label("Two-step password:");
                            ui.add(egui::TextEdit::singleline(&mut self.tg_password).password(true));
                            if ui.button("Submit password").clicked() {
                                tg_password_click = true;
                            }
                        });
                    }
                } else {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!self.tg_busy, egui::Button::new("Load my chats"))
                            .clicked()
                        {
                            tg_load_chats = true;
                        }
                        ui.label("Public channel:");
                        ui.text_edit_singleline(&mut self.tg_username);
                        if ui
                            .add_enabled(!self.tg_busy, egui::Button::new("Resolve @name"))
                            .clicked()
                        {
                            tg_resolve_click = true;
                        }
                    });
                    for chat in &self.tg_chats {
                        let selected = self.tg_selected == Some(chat.id);
                        if ui
                            .selectable_label(
                                selected,
                                format!("[{}] {}", chat.kind, chat.name),
                            )
                            .clicked()
                        {
                            tg_select = Some(chat.id);
                        }
                    }
                    if let Some(chat_id) = self.tg_selected {
                        if ui
                            .add_enabled(!self.tg_busy, egui::Button::new("Load files from selected chat"))
                            .clicked()
                        {
                            tg_load_files = true;
                            let _ = chat_id;
                        }
                    }
                    for f in &self.tg_files {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "{} · {:.1} MB · {}",
                                f.date,
                                f.size as f64 / 1_000_000.0,
                                f.name
                            ));
                            if ui
                                .add_enabled(!self.tg_busy && !self.busy, egui::Button::new("Import + ingest"))
                                .clicked()
                            {
                                if let Some(cid) = self.tg_selected {
                                    tg_download = Some((cid, f.msg, f.name.clone()));
                                }
                            }
                        });
                        if !f.caption.is_empty() {
                            ui.label(egui::RichText::new(&f.caption).small().weak());
                        }
                    }
                }
                if self.tg_busy {
                    ui.label("Telegram working…");
                }

                // ---------------- FTP ----------------
                ui.add_space(14.0);
                ui.label(egui::RichText::new("Private FTP server (your own)").strong());
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Host:");
                    ui.text_edit_singleline(&mut self.settings.ftp_host);
                    ui.label("Port:");
                    let mut p = self.settings.ftp_port as i64;
                    if ui.add(egui::DragValue::new(&mut p).range(1..=65535)).changed() {
                        self.settings.ftp_port = p as u16;
                    }
                    ui.label("Folder:");
                    ui.text_edit_singleline(&mut self.settings.ftp_path);
                });
                ui.horizontal(|ui| {
                    ui.label("User:");
                    ui.text_edit_singleline(&mut self.settings.ftp_user);
                    ui.label("Password:");
                    ui.add(egui::TextEdit::singleline(&mut self.settings.ftp_password).password(true));
                    if ui
                        .add_enabled(!self.ftp_busy, egui::Button::new("Connect & list"))
                        .clicked()
                    {
                        ftp_list_click = true;
                        save_settings = true;
                    }
                });
                for e in &self.ftp_entries {
                    ui.horizontal(|ui| {
                        ui.label(if e.is_dir {
                            format!("📁 {}", e.name)
                        } else {
                            format!("{} · {:.1} MB", e.name, e.size as f64 / 1_000_000.0)
                        });
                        if !e.is_dir
                            && ui
                                .add_enabled(!self.ftp_busy && !self.busy, egui::Button::new("Import + ingest"))
                                .clicked()
                        {
                            ftp_download = Some(e.name.clone());
                        }
                    });
                }
            });
        });
        if save_settings {
            if let Some(p) = &self.project {
                p.save_settings(&self.settings);
            }
        }
        if tg_connect_click {
            self.tg_connect();
        }
        if tg_send_code {
            let phone = self.settings.tg_phone.clone();
            self.tg_op("sending login code…", move |c| c.request_code(&phone).map(|_| TgOp::CodeSent));
        }
        if tg_sign_in {
            let code = self.tg_code.trim().to_string();
            self.tg_op("signing in…", move |c| c.sign_in(&code).map(TgOp::SignedIn));
        }
        if tg_password_click {
            let password = self.tg_password.clone();
            self.tg_op("checking two-step password…", move |c| c.password(&password).map(|_| TgOp::PasswordDone));
        }
        if tg_load_chats {
            self.tg_op("loading your chats…", |c| c.dialogs().map(TgOp::Chats));
        }
        if tg_resolve_click {
            let username = self.tg_username.clone();
            self.tg_op("resolving public channel…", move |c| {
                c.resolve(&username).map(|chat| TgOp::Chats(vec![chat]))
            });
        }
        if let Some(id) = tg_select {
            self.tg_selected = Some(id);
            self.tg_files.clear();
        }
        if tg_load_files {
            if let Some(id) = self.tg_selected {
                self.tg_op("loading document files…", move |c| c.files(id, 80).map(TgOp::Files));
            }
        }
        if let Some((chat_id, msg, name)) = tg_download {
            if let Some(p) = &self.project {
                let dest = p.root.join("raw/sources").join(&name);
                let rel = format!("raw/sources/{name}");
                self.tg_op("downloading document…", move |c| {
                    c.download(chat_id, msg, &dest)
                        .map(|_| TgOp::Downloaded(rel))
                });
            }
        }
        if ftp_list_click {
            applog::info(
                "ftp",
                &format!(
                    "connecting to {}:{} folder={}",
                    self.settings.ftp_host, self.settings.ftp_port, self.settings.ftp_path
                ),
            );
            let cfg = self.ftp_cfg();
            let tx = self.job_channel();
            self.ftp_busy = true;
            self.ftp_detail = format!(
                "connecting to {}:{} and listing {}…",
                self.settings.ftp_host, self.settings.ftp_port, self.settings.ftp_path
            );
            self.ftp_started = Some(Instant::now());
            self.status = format!("FTP: {}", self.ftp_detail);
            std::thread::spawn(move || {
                let _ = tx.send(JobMsg::FtpListed(ftp::list(&cfg)));
            });
        }
        if let Some(name) = ftp_download {
            applog::info("ftp", &format!("download requested: {name}"));
            if let Some(p) = &self.project {
                let cfg = self.ftp_cfg();
                let dest = p.root.join("raw/sources").join(&name);
                let rel = format!("raw/sources/{name}");
                let tx = self.job_channel();
                self.ftp_busy = true;
                self.ftp_detail = format!("downloading {name}…");
                self.ftp_started = Some(Instant::now());
                self.status = format!("FTP: {}", self.ftp_detail);
                std::thread::spawn(move || {
                    let res = ftp::download(&cfg, &name, &dest).map(|_| rel);
                    let _ = tx.send(JobMsg::FtpDownloaded(res));
                });
            }
        }
        if choose_folder {
            applog::info("folder-import", "folder picker opened");
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                self.start_folder_import(dir);
            } else {
                applog::info("folder-import", "folder picker cancelled");
            }
        }
        if rescan_folder {
            let dir = PathBuf::from(self.settings.import_dir.trim());
            self.start_folder_import(dir);
        }
        if add_files {
            applog::info("sources", "file picker opened");
            if let Some(files) = rfd::FileDialog::new()
                .add_filter(
                    "Documents",
                    &["txt", "md", "markdown", "pdf", "epub", "docx", "pptx", "xlsx", "svg", "csv", "json", "log", "org"],
                )
                .pick_files()
            {
                if let Some(p) = &self.project {
                    let mut added = 0usize;
                    for f in files {
                        if let Some(name) = f.file_name().map(|n| n.to_string_lossy().to_string()) {
                            let dest = p.root.join("raw/sources").join(&name);
                            match std::fs::copy(&f, &dest) {
                                Ok(bytes) => {
                                    added += 1;
                                    applog::info(
                                        "sources",
                                        &format!("added raw/sources/{name} ({bytes} bytes)"),
                                    );
                                }
                                Err(e) => applog::error(
                                    "sources",
                                    &format!("cannot copy {}: {e}", f.display()),
                                ),
                            }
                        }
                    }
                    let msg = format!("Sources added: {added} file(s)");
                    self.log_activity("INFO", "sources", msg.clone());
                    self.set_last_action(msg);
                    self.refresh_pages();
                    self.start_index();
                }
            } else {
                applog::info("sources", "file picker cancelled");
            }
        }
        if start_index_click {
            self.start_index();
        }
        if !ingest.is_empty() {
            self.start_ingest(ingest);
        }
    }

    fn search_view(&mut self, ctx: &egui::Context) {
        let mut run = false;
        let mut open: Option<String> = None;
        let mut ingest_source: Option<String> = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Search");
            ui.horizontal(|ui| {
                let resp = ui
                    .add(egui::TextEdit::singleline(&mut self.search_query).desired_width(520.0).hint_text("Search your documents and wiki pages…"));
                if ui
                    .add_enabled(!self.search_busy, egui::Button::new("Search"))
                    .clicked()
                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    run = true;
                }
            });
            ui.label(
                egui::RichText::new(
                    "Searches wiki pages (titles, tags, bodies, graph expansion) and the raw source documents themselves, so books are findable even before ingest.",
                )
                .small()
                .weak(),
            );
            if self.search_busy {
                ui.label("Searching…");
            } else if !self.search_summary.is_empty() {
                ui.label(egui::RichText::new(&self.search_summary).small());
            }
            if self.index_busy {
                ui.label(
                    egui::RichText::new(format!(
                        "Indexing documents in the background: {}/{} — results grow as it finishes.",
                        self.index_done_count, self.index_total_count
                    ))
                    .small()
                    .weak(),
                );
            }
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                if !self.search_results.is_empty() {
                    ui.label(egui::RichText::new("Wiki pages").strong());
                    for (i, score) in &self.search_results {
                        if let Some(p) = self.pages.get(*i) {
                            if ui
                                .selectable_label(
                                    false,
                                    format!("[{score:.0}] [[{}]] — {}", p.title, p.rel_path),
                                )
                                .clicked()
                            {
                                open = Some(p.rel_path.clone());
                            }
                        }
                    }
                    ui.add_space(10.0);
                }
                if !self.source_search_results.is_empty() {
                    ui.label(egui::RichText::new("Raw source documents").strong());
                    for hit in &self.source_search_results {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "[{:.0}] {}{}",
                                hit.score,
                                hit.rel_path,
                                if hit.name_only {
                                    "  (file-name match — not indexed yet)"
                                } else {
                                    ""
                                }
                            ));
                            if ui
                                .add_enabled(!self.busy, egui::Button::new("Ingest"))
                                .clicked()
                            {
                                ingest_source = Some(hit.rel_path.clone());
                            }
                        });
                        if !hit.snippet.is_empty() {
                            ui.label(egui::RichText::new(&hit.snippet).small().weak());
                        }
                        ui.add_space(4.0);
                    }
                }
                if self.search_results.is_empty()
                    && self.source_search_results.is_empty()
                    && !self.search_summary.is_empty()
                {
                    ui.label(
                        "No matches. Check the spelling, add/connect a directory in Sources, or open Log to see exactly what was scanned.",
                    );
                }
            });
        });
        if run && !self.search_busy {
            let query = self.search_query.trim().to_string();
            if query.is_empty() {
                self.search_summary =
                    "Type a word or phrase first, then press Search (or Enter).".to_string();
                applog::warn("search", "search ignored: empty query");
                self.set_last_action(self.search_summary.clone());
            } else {
                self.refresh_pages();
                self.search_results =
                    search::search(&self.pages, self.graph.as_ref(), &query, 30);
                self.search_busy = true;
                self.search_started = Some(Instant::now());
                self.search_active_query = query.clone();
                self.search_summary = "Searching documents…".to_string();
                self.status = format!("Searching for “{query}”…");
                let root = self.project.as_ref().map(|p| p.root.clone());
                let tx = self.job_channel();
                std::thread::spawn(move || {
                    let started = std::time::Instant::now();
                    let (hits, stats) = match root {
                        Some(root) => {
                            let project = Project::open(&root);
                            search::search_sources(&project, &query, 30)
                        }
                        None => Default::default(),
                    };
                    let _ = tx.send(JobMsg::SearchDone(
                        hits,
                        stats,
                        query,
                        started.elapsed().as_secs_f64(),
                    ));
                });
            }
        }
        if let Some(rel) = open {
            applog::info("search", &format!("opened page {rel}"));
            self.selected_page = Some(rel);
            self.view = View::Wiki;
        }
        if let Some(rel) = ingest_source {
            self.start_ingest(vec![rel]);
        }
    }

    fn graph_view(&mut self, ctx: &egui::Context) {
        let mut go_sources = false;
        let wiki_nodes = self.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(0);
        let use_library = wiki_nodes <= 1 && self.sources_cache.len() > 3;
        if use_library && self.library_graph.is_none() {
            self.library_graph = Some(graph::library_graph(&self.sources_cache));
            self.library_graph_for = self.sources_cache.len();
            if let Some(g) = &self.library_graph {
                applog::info(
                    "graph",
                    &format!(
                        "library topic graph: {} topics, {} edges from {} documents",
                        g.nodes.len(),
                        g.edges.len(),
                        self.sources_cache.len()
                    ),
                );
            }
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Knowledge Graph");
                ui.checkbox(&mut self.color_by_community, "Color by community");
                if ui.button("Rebuild").clicked() {
                    self.refresh_pages();
                    let nodes = self.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(0);
                    let edges = self.graph.as_ref().map(|g| g.edges.len()).unwrap_or(0);
                    applog::info(
                        "graph",
                        &format!("rebuilt: {} pages, {nodes} nodes, {edges} edges", self.pages.len()),
                    );
                }
            });
            let source_count = self.sources_cache.len();
            let shown = if use_library {
                self.library_graph.as_ref()
            } else {
                self.graph.as_ref()
            };
            ui.label(
                egui::RichText::new(format!(
                    "Diagnostics: {} wiki page(s), {} raw source(s), {} graph node(s), {} edge(s).{}",
                    self.pages.len(),
                    source_count,
                    shown.map(|g| g.nodes.len()).unwrap_or(0),
                    shown.map(|g| g.edges.len()).unwrap_or(0),
                    if use_library {
                        " No wiki pages yet, so this is the library topic graph built from your folder/file names — ingest documents in Sources and the knowledge graph of generated pages will replace it."
                    } else {
                        " The graph is built from generated wiki pages and their links."
                    }
                ))
                .small()
                .weak(),
            );
            ui.separator();
            let Some(g) = (if use_library {
                self.library_graph.as_ref()
            } else {
                self.graph.as_ref()
            }) else {
                ui.label("No graph yet.");
                if ui.button("Go to Sources").clicked() {
                    go_sources = true;
                }
                return;
            };
            if g.nodes.len() <= 1 {
                ui.label(
                    "Nothing to graph yet. Add/connect a directory in Sources; the library topic graph appears immediately, and ingesting documents builds the knowledge graph of wiki pages.",
                );
                if ui.button("Go to Sources").clicked() {
                    go_sources = true;
                }
                return;
            }
            if g.edges.is_empty() {
                ui.label(
                    "Pages exist, but no links or shared sources were found yet. Ingest more related sources or check page frontmatter/links in the Log/Lint views.",
                );
            }
            let insights = if use_library {
                Vec::new()
            } else {
                graph::insights(g)
            };
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), ui.available_height() * 0.68),
                egui::Sense::click(),
            );
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(19, 23, 34));
            let to_pos = |x: f32, y: f32| {
                egui::pos2(
                    rect.center().x + x * rect.width() * 0.22,
                    rect.center().y + y * rect.height() * 0.22,
                )
            };
            for e in &g.edges {
                let a = to_pos(g.nodes[e.a].x, g.nodes[e.a].y);
                let b = to_pos(g.nodes[e.b].x, g.nodes[e.b].y);
                let alpha = (40.0 + e.weight as f32 * 14.0).min(220.0) as u8;
                painter.line_segment(
                    [a, b],
                    egui::Stroke::new(
                        1.0 + (e.weight as f32 * 0.12).min(2.5),
                        egui::Color32::from_rgba_unmultiplied(180, 190, 205, alpha),
                    ),
                );
            }
            let mut clicked_node: Option<usize> = None;
            for (i, nd) in g.nodes.iter().enumerate() {
                let pos = to_pos(nd.x, nd.y);
                let r = 5.0 + (nd.degree as f32).sqrt() * 3.2;
                let color = if self.color_by_community {
                    COMMUNITY_COLORS[nd.community % COMMUNITY_COLORS.len()]
                } else {
                    type_color(&nd.page_type)
                };
                if self.selected_node == Some(i) {
                    painter.circle_stroke(pos, r + 3.0, egui::Stroke::new(2.0, egui::Color32::WHITE));
                }
                painter.circle_filled(pos, r, color);
                painter.text(
                    pos + egui::vec2(0.0, r + 8.0),
                    egui::Align2::CENTER_TOP,
                    &nd.title,
                    egui::FontId::proportional(11.0),
                    egui::Color32::from_rgb(209, 212, 220),
                );
                if resp.clicked() {
                    if let Some(cp) = resp.interact_pointer_pos() {
                        if cp.distance(pos) <= r + 4.0 {
                            clicked_node = Some(i);
                        }
                    }
                }
            }
            if let Some(i) = clicked_node {
                self.selected_node = Some(i);
            }
            ui.add_space(6.0);
            if let Some(i) = self.selected_node {
                if let Some(nd) = g.nodes.get(i) {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "[[{}]] — {} · {} links · cluster {}",
                                nd.title,
                                nd.page_type,
                                nd.degree,
                                nd.community + 1
                            ))
                            .strong(),
                        );
                        if !nd.rel_path.is_empty() && ui.button("Open page").clicked() {
                            self.selected_page = Some(nd.rel_path.clone());
                            self.view = View::Wiki;
                        }
                    });
                }
            }
            ui.label(
                egui::RichText::new(if use_library {
                    "Library topics (number = documents mentioning the topic)"
                } else {
                    "Insights"
                })
                .strong(),
            );
            egui::ScrollArea::vertical().show(ui, |ui| {
                for ins in &insights {
                    ui.label(format!("• {}", ins.text));
                }
                if insights.is_empty() {
                    ui.label(if use_library {
                        "Click a topic node to see its document count. Ingest documents to build wiki pages, links and insights."
                    } else {
                        "No insights yet."
                    });
                }
            });
        });
        if go_sources {
            self.view = View::Sources;
        }
    }

    fn chat_view(&mut self, ctx: &egui::Context) {
        let mut new_chat = false;
        let mut switch: Option<usize> = None;
        egui::SidePanel::left("conv_list")
            .resizable(true)
            .default_width(210.0)
            .show(ctx, |ui| {
                if ui.button("＋ New conversation").clicked() {
                    new_chat = true;
                }
                ui.separator();
                for (i, c) in self.conversations.iter().enumerate() {
                    if ui
                        .selectable_label(i == self.active_conv, &c.title)
                        .clicked()
                    {
                        switch = Some(i);
                    }
                }
            });
        if new_chat {
            self.conversations.push(Conversation {
                title: "New conversation".to_string(),
                messages: Vec::new(),
            });
            self.active_conv = self.conversations.len() - 1;
            if let Some(p) = &self.project {
                p.save_conversations(&self.conversations);
            }
        }
        if let Some(i) = switch {
            self.active_conv = i;
        }
        let mut ask = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Chat");
            ui.label(
                egui::RichText::new(format!(
                    "Diagnostics: {} wiki page(s) · endpoint {} · model {} · {}",
                    self.pages.len(),
                    self.settings.base_url,
                    self.settings.model_label,
                    self.server_state
                ))
                .small()
                .weak(),
            );
            ui.label(
                egui::RichText::new(format!(
                    "{} document(s) · {} · Chat answers from wiki pages and indexed document passages; ingest is not required first.",
                    self.sources_cache.len(),
                    if self.index_busy {
                        format!(
                            "indexing {}/{}…",
                            self.index_done_count, self.index_total_count
                        )
                    } else if self.index_summary.is_empty() {
                        "text index not built yet (Sources → Build / update index)".to_string()
                    } else {
                        self.index_summary.clone()
                    }
                ))
                .small()
                .weak(),
            );
            if !self.chat_hint.is_empty() {
                ui.label(egui::RichText::new(&self.chat_hint).strong());
            }
            ui.separator();
            let avail = ui.available_height() - 46.0;
            egui::ScrollArea::vertical()
                .max_height(avail.max(100.0))
                .min_scrolled_height(avail.max(100.0))
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_min_height(avail.max(100.0));
                    ui.set_min_width(ui.available_width());
                    if let Some(conv) = self.conversations.get(self.active_conv) {
                        for m in &conv.messages {
                            if m.role == "user" {
                                ui.label(egui::RichText::new("You").strong());
                            } else {
                                ui.label(egui::RichText::new("Wiki").strong());
                            }
                            render_markdown(ui, &m.content);
                            ui.add_space(8.0);
                        }
                    } else {
                        ui.label("Ask a question about your wiki. Answers cite pages as [[Title]].");
                    }
                    if self.busy {
                        ui.label("Thinking… (local model, CPU — this can take a while)");
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 70.0).max(200.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.chat_input)
                        .desired_width(w)
                        .hint_text("Ask about your documents…"),
                );
                if ui
                    .add_enabled(!self.busy, egui::Button::new("Ask"))
                    .clicked()
                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    ask = true;
                }
            });
        });
        if ask {
            self.ask_chat();
        }
    }

    fn lint_view(&mut self, ctx: &egui::Context) {
        let mut run = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Lint");
                if ui.button("Run lint").clicked() {
                    run = true;
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for issue in &self.lint_issues {
                    ui.label(format!("• {issue}"));
                }
                if self.lint_issues.is_empty() {
                    ui.label("Press Run lint to check for orphans, broken links and missing sources.");
                }
            });
        });
        if run {
            self.refresh_pages();
            if let Some(p) = &self.project {
                self.lint_issues = ingest::lint(p);
                applog::info(
                    "lint",
                    &format!("lint finished: {} issue(s)", self.lint_issues.len()),
                );
                for issue in &self.lint_issues {
                    applog::warn("lint", issue);
                }
            }
        }
    }

    fn run_diagnostics(&mut self) {
        self.refresh_pages();
        let cfg = self.settings.clone();
        let pages = self.pages.len();
        let sources = self.sources_cache.len();
        let index_summary = self
            .project
            .as_ref()
            .map(|p| textindex::status(p).summary())
            .unwrap_or_else(|| "text index: (no project)".to_string());
        let nodes = self.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(0);
        let edges = self.graph.as_ref().map(|g| g.edges.len()).unwrap_or(0);
        let project_path = self
            .project
            .as_ref()
            .map(|p| p.root.to_string_lossy().to_string())
            .unwrap_or_else(|| "(none)".to_string());
        applog::info("diagnostics", "diagnostics requested from Log view");
        let tx = self.job_channel();
        std::thread::spawn(move || {
            let reachable = llm::health(&cfg);
            let server_bin = llm::find_server_bin(&cfg)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "(not found)".to_string());
            let model_exists = !cfg.model_path.is_empty()
                && std::path::Path::new(&cfg.model_path).exists();
            let text = format!(
                "Diagnostics: project={project_path}; pages={pages}; sources={sources}; graph={nodes} nodes/{edges} edges; {index_summary}; endpoint={} reachable={reachable}; model={} path={} exists={model_exists}; llama-server={server_bin}; connected_dir={}",
                cfg.base_url,
                cfg.model_label,
                if cfg.model_path.is_empty() { "(empty)" } else { &cfg.model_path },
                if cfg.import_dir.is_empty() { "(none)" } else { &cfg.import_dir },
            );
            let _ = tx.send(JobMsg::Diagnostics(text));
        });
    }

    fn log_view(&mut self, ctx: &egui::Context) {
        let mut refresh = false;
        let mut clear = false;
        let mut diagnostics = false;
        let mut copy = false;
        let mut open_folder = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Log / Troubleshooting");
                if ui.button("Refresh").clicked() {
                    refresh = true;
                }
                if ui.button("Run diagnostics").clicked() {
                    diagnostics = true;
                }
                if ui.button("Copy log").clicked() {
                    copy = true;
                }
                if ui.button("Open log folder").clicked() {
                    open_folder = true;
                }
                if ui.button("Clear log").clicked() {
                    clear = true;
                }
            });
            ui.label(
                egui::RichText::new(format!("Log file: {}", applog::path_string()))
                    .small()
                    .weak(),
            );
            ui.label(
                egui::RichText::new(format!(
                    "Project: {} · {} page(s) · {} source(s) · graph {} node(s)/{} edge(s) · endpoint {} · {}",
                    self.project_path,
                    self.pages.len(),
                    self.project
                        .as_ref()
                        .map(|p| p.list_sources().len())
                        .unwrap_or(0),
                    self.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(0),
                    self.graph.as_ref().map(|g| g.edges.len()).unwrap_or(0),
                    self.settings.base_url,
                    self.server_state
                ))
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                ui.label("Filter:");
                ui.text_edit_singleline(&mut self.log_filter);
            });
            ui.separator();
            let filter = self.log_filter.to_lowercase();
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let mut shown = 0usize;
                    for line in &self.log_lines {
                        if !filter.is_empty() && !line.to_lowercase().contains(&filter) {
                            continue;
                        }
                        shown += 1;
                        let mut text = egui::RichText::new(line).monospace().small();
                        if line.contains("[ERROR]") {
                            text = text.color(egui::Color32::from_rgb(255, 110, 110));
                        } else if line.contains("[WARN]") {
                            text = text.color(egui::Color32::from_rgb(255, 190, 90));
                        }
                        ui.label(text);
                    }
                    if shown == 0 {
                        ui.label("No log lines match. Press Refresh or Run diagnostics.");
                    }
                });
        });
        if refresh {
            applog::info("ui", "log refreshed");
            self.reload_log();
        }
        if diagnostics {
            self.run_diagnostics();
        }
        if copy {
            self.reload_log();
            ctx.copy_text(self.log_lines.join("\n"));
            applog::info("ui", "log copied to clipboard");
            self.set_last_action("Log copied to clipboard".to_string());
        }
        if open_folder {
            if let Some(path) = applog::path() {
                if let Some(parent) = path.parent() {
                    applog::info("ui", &format!("opening log folder {}", parent.display()));
                    open_path(parent);
                }
            }
        }
        if clear {
            applog::clear();
            self.reload_log();
        }
    }

    fn settings_view(&mut self, ctx: &egui::Context) {
        let mut save = false;
        let mut start_server = false;
        let mut stop_server = false;
        let mut download_model = false;
        let mut download_server = false;
        let mut pick_model = false;
        let mut pick_bin = false;
        let mut open_project = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Project");
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.project_path);
                    if ui.button("Open / Create").clicked() {
                        open_project = true;
                    }
                });
                ui.add_space(8.0);
                ui.heading("Local LLM (llama.cpp + Qwen3.5-4B)");
                ui.label(
                    "Default model: Qwen3.5-4B Q4_K_M GGUF (~2.6 GB download, ~3.5–4 GB RAM at 8k context) — \
                     the strongest model that runs comfortably on CPU inside 8 GB RAM. \
                     Inference runs through llama.cpp's llama-server (CPU build available for Windows, macOS and Linux).",
                );
                ui.horizontal(|ui| {
                    ui.label("Model file:");
                    ui.text_edit_singleline(&mut self.settings.model_path);
                    if ui.button("Pick…").clicked() {
                        pick_model = true;
                    }
                    if ui
                        .add_enabled(!self.downloading, egui::Button::new("Download Qwen3.5-4B"))
                        .clicked()
                    {
                        download_model = true;
                    }
                });
                if self.downloading {
                    ui.add(
                        egui::ProgressBar::new(self.download_pct)
                            .show_percentage()
                            .desired_width(420.0),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label("llama-server:");
                    ui.text_edit_singleline(&mut self.settings.server_bin);
                    if ui.button("Pick…").clicked() {
                        pick_bin = true;
                    }
                    if ui
                        .add_enabled(
                            !self.server_downloading,
                            egui::Button::new(if self.server_downloading {
                                "Downloading llama-server…"
                            } else {
                                "Download llama-server"
                            }),
                        )
                        .clicked()
                    {
                        download_server = true;
                    }
                });
                ui.label(
                    egui::RichText::new(
                        if !self.settings.server_bin.trim().is_empty()
                            && Path::new(self.settings.server_bin.trim()).exists()
                        {
                            format!("llama-server found: {}", self.settings.server_bin.trim())
                        } else {
                            match &self.server_bin_cache {
                                Some(bin) => {
                                    format!("llama-server found: {}", bin.display())
                                }
                                None => "llama-server NOT found yet. The model file alone cannot run — download llama-server here, or just ask a Chat question / start Learn-ingest and the app downloads it automatically.".to_string(),
                            }
                        },
                    )
                    .small(),
                );
                ui.horizontal(|ui| {
                    ui.label("Endpoint:");
                    ui.text_edit_singleline(&mut self.settings.base_url);
                    ui.label("Port:");
                    let mut port = self.settings.port as i64;
                    if ui
                        .add(egui::DragValue::new(&mut port).range(1024..=65535))
                        .changed()
                    {
                        self.settings.port = port as u16;
                        self.settings.base_url =
                            format!("http://127.0.0.1:{}/v1", self.settings.port);
                    }
                    ui.label("Context:");
                    let mut c = self.settings.ctx_size as i64;
                    if ui
                        .add(egui::DragValue::new(&mut c).range(2048..=65536))
                        .changed()
                    {
                        self.settings.ctx_size = c as u32;
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.server_starting && !self.server_downloading,
                            egui::Button::new(if self.server_starting {
                                "Starting LLM server…"
                            } else {
                                "Start LLM server"
                            }),
                        )
                        .clicked()
                    {
                        start_server = true;
                    }
                    if ui.button("Stop").clicked() {
                        stop_server = true;
                    }
                    ui.label(&self.server_state);
                });
                ui.add_space(6.0);
                if ui.button("Save settings").clicked() {
                    save = true;
                }
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(
                        "You can also point the endpoint at Ollama (http://127.0.0.1:11434/v1), LM Studio, \
                         or a remote OpenAI-compatible API — the wiki pipeline only needs chat completions.",
                    )
                    .small()
                    .weak(),
                );
            });
        });
        if pick_model {
            if let Some(f) = rfd::FileDialog::new()
                .add_filter("GGUF model", &["gguf"])
                .pick_file()
            {
                self.settings.model_path = f.to_string_lossy().to_string();
                save = true;
            }
        }
        if pick_bin {
            if let Some(f) = rfd::FileDialog::new().pick_file() {
                self.settings.server_bin = f.to_string_lossy().to_string();
                save = true;
            }
        }
        if open_project {
            applog::info(
                "settings",
                &format!("open/create project requested: {}", self.project_path),
            );
            self.project = None;
            self.last_refresh_counts = (usize::MAX, usize::MAX, usize::MAX, usize::MAX);
            self.ensure_project();
        }
        if download_model {
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_else(|_| ".".to_string());
            let dest = Path::new(&home).join("llm-wiki-models").join(llm::MODEL_FILE);
            self.settings.model_path = dest.to_string_lossy().to_string();
            save = true;
            applog::info(
                "model",
                &format!("model download started to {}", dest.display()),
            );
            let tx = self.job_channel();
            self.downloading = true;
            self.download_started = Some(Instant::now());
            self.download_done_bytes = 0;
            self.download_total_bytes = 0;
            self.download_pct = 0.0;
            self.status = "Downloading Qwen3.5-4B model…".to_string();
            std::thread::spawn(move || {
                let tx2 = tx.clone();
                let mut progress = move |done: u64, total: u64| {
                    let _ = tx2.send(JobMsg::Download(done, total));
                };
                let res = llm::download(llm::MODEL_URL, &dest, &mut progress);
                let _ = tx.send(JobMsg::DownloadDone(res));
            });
        }
        if download_server && !self.server_downloading {
            let tx = self.job_channel();
            self.server_downloading = true;
            self.server_download_started = Some(Instant::now());
            self.server_download_done_bytes = 0;
            self.server_download_total_bytes = 0;
            self.server_state = "Downloading llama-server (llama.cpp CPU build)…".to_string();
            self.status = self.server_state.clone();
            std::thread::spawn(move || {
                let tx2 = tx.clone();
                let res = llm::download_server(&mut |done, total| {
                    let _ = tx2.send(JobMsg::ServerDownloadProgress(done, total));
                });
                let _ = tx.send(JobMsg::ServerDownloadDone(res));
            });
        }
        if start_server && !self.server_starting {
            save = true;
            let cfg = self.settings.clone();
            let tx = self.job_channel();
            self.server_starting = true;
            self.server_start_started = Some(Instant::now());
            self.llm_phase =
                "checking endpoint / downloading or starting llama-server…".to_string();
            self.llm_phase_started = Some(Instant::now());
            self.server_state = "Starting llama-server…".to_string();
            self.status = self.server_state.clone();
            applog::info(
                "llm",
                &format!(
                    "manual llama-server start requested: endpoint={} port={} model_path={}",
                    cfg.base_url, cfg.port, cfg.model_path
                ),
            );
            std::thread::spawn(move || {
                let tx2 = tx.clone();
                match llm::ensure_local_server_with_progress(
                    &cfg,
                    &mut |phase, bytes| {
                        let _ = tx2.send(JobMsg::LlmPhase(phase.to_string(), bytes));
                    },
                ) {
                    Ok(Some(handle)) => {
                        let msg = format!(
                            "LLM server: running on port {} ({})",
                            cfg.port, cfg.model_label
                        );
                        let _ = tx.send(JobMsg::ServerDone(Ok((handle, msg))));
                    }
                    Ok(None) => {
                        let _ = tx.send(JobMsg::ServerAlreadyRunning);
                    }
                    Err(e) => {
                        let _ = tx.send(JobMsg::ServerDone(Err(e)));
                    }
                }
            });
        }
        if stop_server {
            self.server_starting = false;
            self.server_start_started = None;
            self.llm_phase.clear();
            self.llm_phase_started = None;
            if let Some(mut h) = self.server.take() {
                h.stop();
                applog::info("llm", "managed llama-server stopped by user");
                self.llm_health = Some(false);
                self.server_state = "LLM server: stopped".to_string();
                self.set_last_action("LLM server stopped".to_string());
            } else {
                applog::warn(
                    "llm",
                    "stop requested, but this app instance does not own a managed llama-server handle",
                );
                self.last_health_check = None;
                self.set_last_action(
                    "Stop requested, but this app did not start the current LLM server (it may be external or auto-started for a finished job)"
                        .to_string(),
                );
            }
        }
        if save {
            self.refresh_server_bin_cache(true);
            self.last_health_check = None;
            if let Some(p) = &self.project {
                p.save_settings(&self.settings);
                applog::info(
                    "settings",
                    &format!(
                        "settings saved: endpoint={} model={} port={} ctx={} model_path={} connected_dir={}",
                        self.settings.base_url,
                        self.settings.model_label,
                        self.settings.port,
                        self.settings.ctx_size,
                        self.settings.model_path,
                        self.settings.import_dir
                    ),
                );
            }
        }
    }
}


fn open_path(path: &Path) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

/// Very small markdown renderer: headings, bullets, paragraphs.
fn render_markdown(ui: &mut egui::Ui, text: &str) {
    for line in text.lines() {
        let t = line.trim_end();
        if let Some(h) = t.strip_prefix("# ") {
            ui.label(egui::RichText::new(h).size(19.0).strong());
        } else if let Some(h) = t.strip_prefix("## ") {
            ui.label(egui::RichText::new(h).size(16.0).strong());
        } else if let Some(h) = t.strip_prefix("### ") {
            ui.label(egui::RichText::new(h).size(14.0).strong());
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            ui.label(format!("• {b}"));
        } else if t.is_empty() {
            ui.add_space(4.0);
        } else {
            ui.label(t);
        }
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;

    #[test]
    fn formats_status_values() {
        assert_eq!(format_duration(Duration::from_secs(9)), "9s");
        assert_eq!(format_duration(Duration::from_secs(125)), "2m 05s");
        assert_eq!(format_duration(Duration::from_secs(3725)), "1h 02m");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(2_600_000_000), "2.6 GB");
        assert_eq!(short_text("abcdef", 5), "ab…ef");
        assert_eq!(short_text("abc", 5), "abc");
    }

    #[test]
    fn activity_lines_distinguish_idle_indexing_and_learning() {
        let mut app = WikiApp::default();
        assert!(app.activity_lines().is_empty(), "fresh app must read idle");

        app.index_busy = true;
        app.index_done_count = 3;
        app.index_total_count = 10;
        app.index_current = "raw/sources/Design_q/NSX/guide.pdf".to_string();
        let lines = app.activity_lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].title, "Building text index");
        assert!(lines[0].detail.contains("not training"));
        assert!(lines[0].detail.contains("guide.pdf"));

        app.busy = true;
        app.busy_kind = BusyKind::Ingest;
        app.ingest_done_count = 1;
        app.ingest_total_count = 4;
        app.busy_phase =
            "document 2/4 · raw/sources/nsx.pdf: Step 1/2 — analyzing part 1 of 3…".to_string();
        let lines = app.activity_lines();
        assert_eq!(lines.len(), 2, "indexing and learning can run together");
        assert_eq!(lines[0].title, "Learning into wiki (ingest)");
        assert!(app.llm_is_generating());
    }
}

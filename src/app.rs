//! egui front-end: Wiki / Sources / Search / Graph / Chat / Lint / Settings.

use crate::graph::{self, Graph};
use crate::model::WikiPage;
use crate::store::{ChatMsg, Conversation, Project, Settings};
use crate::telegram::{TgChat, TgClient, TgFile};
use crate::{applog, folder_import, ftp, ingest, llm, search, telegram};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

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
    IngestDone(String, Result<String, String>),
    ChatDone(Result<String, String>),
    Download(u64, u64),
    DownloadDone(Result<(), String>),
    ServerDone(Result<(llm::ServerHandle, String), String>),
    FolderImported(Result<folder_import::FolderImportReport, String>, bool),
    Diagnostics(String),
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
    downloading: bool,
    download_pct: f32,
    server: Option<llm::ServerHandle>,
    server_state: String,
    conversations: Vec<Conversation>,
    active_conv: usize,
    chat_input: String,
    started: bool,
    tg: Option<TgClient>,
    tg_busy: bool,
    tg_code: String,
    tg_password: String,
    tg_need_password: bool,
    tg_chats: Vec<TgChat>,
    tg_selected: Option<i64>,
    tg_files: Vec<TgFile>,
    tg_username: String,
    ftp_entries: Vec<ftp::FtpEntry>,
    ftp_busy: bool,
    folder_busy: bool,
    ingest_after_folder: bool,
    log_lines: Vec<String>,
    log_filter: String,
    source_search_results: Vec<search::SourceHit>,
    search_summary: String,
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
            downloading: false,
            download_pct: 0.0,
            server: None,
            server_state: "LLM server: not checked".to_string(),
            conversations: Vec::new(),
            active_conv: 0,
            chat_input: String::new(),
            started: false,
            tg: None,
            tg_busy: false,
            tg_code: String::new(),
            tg_password: String::new(),
            tg_need_password: false,
            tg_chats: Vec::new(),
            tg_selected: None,
            tg_files: Vec::new(),
            tg_username: String::new(),
            ftp_entries: Vec::new(),
            ftp_busy: false,
            folder_busy: false,
            ingest_after_folder: false,
            log_lines: Vec::new(),
            log_filter: String::new(),
            source_search_results: Vec::new(),
            search_summary: String::new(),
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
        self.project = Some(project);
        self.refresh_pages();
    }

    fn log_activity(&mut self, level: &str, area: &str, message: String) {
        applog::log(level, area, &message);
        self.activity.push(message);
        if self.activity.len() > 100 {
            self.activity.remove(0);
        }
    }

    fn refresh_pages(&mut self) {
        if let Some(p) = &self.project {
            self.pages = p.list_pages();
            self.graph = Some(graph::build_graph(&self.pages));
            let sources = p.list_sources().len();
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
                    match res {
                        Ok(TgOp::Connected(authorized)) => {
                            self.log_activity(
                                "INFO",
                                "telegram",
                                format!("Telegram connected (authorized: {authorized})"),
                            );
                        }
                        Ok(TgOp::CodeSent) => {
                            self.log_activity("INFO", "telegram", "Telegram: login code sent".to_string());
                        }
                        Ok(TgOp::SignedIn(true)) => {
                            self.log_activity("INFO", "telegram", "Telegram: signed in".to_string());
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
                        }
                        Ok(TgOp::Chats(chats)) => {
                            let count = chats.len();
                            for ch in chats {
                                if !self.tg_chats.iter().any(|c| c.id == ch.id) {
                                    self.tg_chats.push(ch);
                                }
                            }
                            self.log_activity(
                                "INFO",
                                "telegram",
                                format!("Telegram: received {count} chats; {} known", self.tg_chats.len()),
                            );
                        }
                        Ok(TgOp::Files(files)) => {
                            self.log_activity(
                                "INFO",
                                "telegram",
                                format!("Telegram: {} document files listed", files.len()),
                            );
                            self.tg_files = files;
                        }
                        Ok(TgOp::Downloaded(rel)) => {
                            self.log_activity(
                                "INFO",
                                "telegram",
                                format!("Telegram: downloaded {rel}"),
                            );
                            self.refresh_pages();
                            self.start_ingest(vec![rel]);
                        }
                        Err(e) => {
                            self.log_activity("ERROR", "telegram", format!("Telegram error: {e}"));
                            self.status = format!("Telegram error: {e}");
                        }
                    }
                }
                JobMsg::TgConnectFailed(e) => {
                    self.tg_busy = false;
                    self.log_activity(
                        "ERROR",
                        "telegram",
                        format!("Telegram connect failed: {e}"),
                    );
                    self.status = format!("Telegram connect failed: {e}");
                }
                JobMsg::FtpListed(res) => {
                    self.ftp_busy = false;
                    match res {
                        Ok(entries) => {
                            self.log_activity(
                                "INFO",
                                "ftp",
                                format!("FTP: {} entries listed", entries.len()),
                            );
                            self.ftp_entries = entries;
                        }
                        Err(e) => {
                            self.log_activity("ERROR", "ftp", format!("FTP error: {e}"));
                            self.status = format!("FTP error: {e}");
                        }
                    }
                }
                JobMsg::FtpDownloaded(res) => {
                    self.ftp_busy = false;
                    match res {
                        Ok(rel) => {
                            self.log_activity("INFO", "ftp", format!("FTP: downloaded {rel}"));
                            self.refresh_pages();
                            self.start_ingest(vec![rel]);
                        }
                        Err(e) => {
                            self.log_activity("ERROR", "ftp", format!("FTP error: {e}"));
                            self.status = format!("FTP error: {e}");
                        }
                    }
                }
                JobMsg::FolderImported(res, ingest_after) => {
                    self.folder_busy = false;
                    match res {
                        Ok(report) => {
                            let changed = report.changed_sources();
                            self.log_activity("INFO", "folder-import", report.summary());
                            self.status = report.summary();
                            self.refresh_pages();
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
                            self.log_activity(
                                "ERROR",
                                "folder-import",
                                format!("Folder import failed: {e}"),
                            );
                            self.status = format!("Folder import failed: {e}");
                        }
                    }
                }
                JobMsg::Diagnostics(text) => {
                    self.log_activity("INFO", "diagnostics", text.clone());
                    self.status = text;
                    self.reload_log();
                }
                JobMsg::Progress(s) => {
                    self.status = s.clone();
                    self.log_activity("INFO", "job", s);
                }
                JobMsg::IngestDone(src, res) => match res {
                    Ok(msg) => {
                        self.log_activity("INFO", "ingest", format!("✓ {src}: {msg}"));
                        self.refresh_pages();
                    }
                    Err(e) => {
                        self.log_activity("ERROR", "ingest", format!("✗ {src}: {e}"));
                        self.status = format!("Ingest failed for {src}: {e}");
                    }
                },
                JobMsg::ChatDone(res) => {
                    self.busy = false;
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
                            self.status = "Chat answer ready".to_string();
                        }
                        Err(e) => {
                            self.log_activity("ERROR", "chat", format!("Chat failed: {e}"));
                            self.status = format!("Chat failed: {e}");
                            if let Some(conv) = self.conversations.get_mut(self.active_conv) {
                                conv.messages.push(ChatMsg {
                                    role: "assistant".to_string(),
                                    content: format!(
                                        "⚠ Chat failed: {e}

Open the Log tab for diagnostics. Chat needs the LLM endpoint reachable and, for grounded answers, ingested wiki pages."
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
                    if total > 0 {
                        self.download_pct = done as f32 / total as f32;
                    }
                }
                JobMsg::DownloadDone(res) => {
                    self.downloading = false;
                    match res {
                        Ok(()) => {
                            self.log_activity("INFO", "model", "Model downloaded".to_string());
                            self.status = "Model downloaded".to_string();
                            if let Some(p) = &self.project {
                                self.settings = p.load_settings();
                            }
                        }
                        Err(e) => {
                            self.log_activity(
                                "ERROR",
                                "model",
                                format!("Model download failed: {e}"),
                            );
                            self.status = format!("Download failed: {e}");
                        }
                    }
                }
                JobMsg::ServerDone(res) => match res {
                    Ok((handle, msg)) => {
                        // Keep the handle in the app. Dropping it would kill
                        // the managed llama-server process.
                        self.server = Some(handle);
                        self.server_state = msg.clone();
                        self.log_activity("INFO", "llm", msg);
                    }
                    Err(e) => {
                        self.server_state = format!("LLM server error: {e}");
                        self.log_activity("ERROR", "llm", format!("LLM server error: {e}"));
                    }
                },
            }
        }
        // Ingest/download threads signal completion via activity; busy clears when
        // the queue thread sends its final progress line.
        if self.busy
            && self
                .activity
                .last()
                .map(|l| l.starts_with("Queue finished"))
                .unwrap_or(false)
        {
            self.busy = false;
        }
    }

    fn tg_op<F>(&mut self, op: F)
    where
        F: FnOnce(&mut TgClient) -> Result<TgOp, String> + Send + 'static,
    {
        let Some(mut client) = self.tg.take() else {
            applog::warn("telegram", "operation ignored: Telegram is not connected");
            return;
        };
        let tx = self.job_channel();
        self.tg_busy = true;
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
        self.status = format!("Scanning {} recursively…", dir.display());
        std::thread::spawn(move || {
            let project = Project::open(&root);
            let res = folder_import::import_directory(&project, &dir);
            let _ = tx.send(JobMsg::FolderImported(res, ingest_after));
        });
    }

    fn start_ingest(&mut self, sources: Vec<String>) {
        if self.busy {
            applog::warn(
                "ingest",
                &format!("ingest request ignored: another job is running ({} sources)", sources.len()),
            );
            self.status = "Another job is already running — see Log".to_string();
            return;
        }
        if sources.is_empty() {
            applog::warn("ingest", "ingest request ignored: no sources selected");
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
        std::thread::spawn(move || {
            let project = Project::open(&root);
            let _server_guard = match llm::ensure_local_server(&cfg) {
                Ok(handle) => handle,
                Err(e) => {
                    for src in &sources {
                        let _ = tx.send(JobMsg::IngestDone(src.clone(), Err(e.clone())));
                    }
                    let _ = tx.send(JobMsg::Progress("Queue finished".to_string()));
                    return;
                }
            };
            for src in &sources {
                let tx2 = tx.clone();
                let mut progress = move |s: &str| {
                    let _ = tx2.send(JobMsg::Progress(format!("{src}: {s}")));
                };
                let res = ingest::ingest_source(&project, &cfg, src, &mut progress)
                    .map(|o| o.message)
                    .map_err(|e| e);
                let _ = tx.send(JobMsg::IngestDone(src.clone(), res));
            }
            let _ = tx.send(JobMsg::Progress("Queue finished".to_string()));
        });
    }

    fn ask_chat(&mut self) {
        let question = self.chat_input.trim().to_string();
        if question.is_empty() {
            applog::warn("chat", "ask ignored: empty question");
            return;
        }
        if self.busy {
            applog::warn("chat", "ask ignored: another job is running");
            self.status = "Another job is already running — see Log".to_string();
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
        let g = Some(graph::build_graph(&pages));
        let history: Vec<(String, String)> = self.conversations[idx]
            .messages
            .iter()
            .map(|m| (m.role.clone(), m.content.clone()))
            .collect();
        let tx = self.job_channel();
        self.busy = true;
        std::thread::spawn(move || {
            let _server_guard = match llm::ensure_local_server(&cfg) {
                Ok(handle) => handle,
                Err(e) => {
                    let _ = tx.send(JobMsg::ChatDone(Err(e)));
                    return;
                }
            };
            let hits = search::search(&pages, g.as_ref(), &question, 5);
            applog::info(
                "chat",
                &format!(
                    "retrieval: {} hit(s) from {} pages: {}",
                    hits.len(),
                    pages.len(),
                    hits.iter()
                        .map(|(i, score)| format!("{} ({score:.1})", pages[*i].title))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
            let mut context = String::new();
            for (i, _) in &hits {
                context.push_str(&format!(
                    "\n--- {} ---\n{}\n",
                    pages[*i].title, pages[*i].body
                ));
            }
            let mut msgs: Vec<(String, String)> = vec![(
                "system".to_string(),
                "You are the chat assistant of a personal wiki. Answer using only the wiki pages provided in the first user message; cite pages as [[Title]]. If the pages do not cover the question, say so.".to_string(),
            )];
            let mut hist = history.clone();
            if let Some(last) = hist.last_mut() {
                last.1 = format!("Wiki pages:{context}\n\nQuestion: {}", last.1);
            }
            msgs.extend(hist);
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
        if self.busy || self.downloading || self.folder_busy || self.tg_busy || self.ftp_busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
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
                    if self.busy {
                        ui.label(egui::RichText::new("working…").small());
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
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&self.status).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(&self.server_state).small());
                });
            });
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
                    "Choose a folder and the app scans it and every subdirectory, copies supported documents into raw/sources while preserving the folder structure, and remembers the directory so you can rescan it later. Supported: txt, md, pdf, epub, docx, csv, json, log, org.",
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
            let (sources, cached_pages): (Vec<String>, std::collections::HashSet<String>) =
                match &self.project {
                    Some(p) => {
                        let cache = p.load_cache();
                        let done: std::collections::HashSet<String> = cache
                            .values()
                            .map(|e| e.source.clone())
                            .collect();
                        (p.list_sources(), done)
                    }
                    None => (Vec::new(), Default::default()),
                };
            let pending: Vec<String> = sources
                .iter()
                .filter(|s| {
                    !cached_pages.contains(*s) && folder_import::is_supported_rel(s)
                })
                .cloned()
                .collect();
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
                        egui::Button::new(format!("Ingest all pending ({})", pending.len())),
                    )
                    .clicked()
                {
                    ingest = pending.clone();
                }
            });
            ui.add_space(6.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                for s in &sources {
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
            self.tg_op(move |c| c.request_code(&phone).map(|_| TgOp::CodeSent));
        }
        if tg_sign_in {
            let code = self.tg_code.trim().to_string();
            self.tg_op(move |c| c.sign_in(&code).map(TgOp::SignedIn));
        }
        if tg_password_click {
            let password = self.tg_password.clone();
            self.tg_op(move |c| c.password(&password).map(|_| TgOp::PasswordDone));
        }
        if tg_load_chats {
            self.tg_op(|c| c.dialogs().map(TgOp::Chats));
        }
        if tg_resolve_click {
            let username = self.tg_username.clone();
            self.tg_op(move |c| {
                c.resolve(&username).map(|chat| TgOp::Chats(vec![chat]))
            });
        }
        if let Some(id) = tg_select {
            self.tg_selected = Some(id);
            self.tg_files.clear();
        }
        if tg_load_files {
            if let Some(id) = self.tg_selected {
                self.tg_op(move |c| c.files(id, 80).map(TgOp::Files));
            }
        }
        if let Some((chat_id, msg, name)) = tg_download {
            if let Some(p) = &self.project {
                let dest = p.root.join("raw/sources").join(&name);
                let rel = format!("raw/sources/{name}");
                self.tg_op(move |c| {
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
                    &["txt", "md", "markdown", "pdf", "epub", "docx", "csv", "json", "log", "org"],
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
                    self.log_activity(
                        "INFO",
                        "sources",
                        format!("Sources added: {added} file(s)"),
                    );
                    self.refresh_pages();
                }
            } else {
                applog::info("sources", "file picker cancelled");
            }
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
                let resp = ui.text_edit_singleline(&mut self.search_query);
                if ui.button("Search").clicked()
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
            if !self.search_summary.is_empty() {
                ui.label(egui::RichText::new(&self.search_summary).small());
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
                            ui.label(format!("[{:.0}] {}", hit.score, hit.rel_path));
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
        if run {
            self.refresh_pages();
            let query = self.search_query.clone();
            let started = std::time::Instant::now();
            self.search_results =
                search::search(&self.pages, self.graph.as_ref(), &query, 30);
            let (source_hits, stats) = match &self.project {
                Some(project) => search::search_sources(project, &query, 30),
                None => Default::default(),
            };
            self.source_search_results = source_hits;
            self.search_summary = format!(
                "{} wiki hit(s), {} source hit(s); scanned {} pages and {} source documents in {:.2}s",
                self.search_results.len(),
                self.source_search_results.len(),
                self.pages.len(),
                stats.scanned,
                started.elapsed().as_secs_f64()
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
            for e in &stats.errors {
                applog::warn("search", &format!("source scan error: {e}"));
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
            let source_count = self
                .project
                .as_ref()
                .map(|p| p.list_sources().len())
                .unwrap_or(0);
            ui.label(
                egui::RichText::new(format!(
                    "Diagnostics: {} wiki page(s), {} raw source(s), {} graph node(s), {} edge(s). The graph is built from generated wiki pages, so sources must be ingested before connections appear.",
                    self.pages.len(),
                    source_count,
                    self.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(0),
                    self.graph.as_ref().map(|g| g.edges.len()).unwrap_or(0),
                ))
                .small()
                .weak(),
            );
            ui.separator();
            let Some(g) = &self.graph else {
                ui.label("No graph yet.");
                if ui.button("Go to Sources").clicked() {
                    go_sources = true;
                }
                return;
            };
            if g.nodes.len() <= 1 {
                ui.label(
                    "The graph has only the overview page. Add/connect a directory in Sources, then ingest the pending files; entity/concept/source pages and their links will appear here.",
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
            let insights = graph::insights(g);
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
                        if ui.button("Open page").clicked() {
                            self.selected_page = Some(nd.rel_path.clone());
                            self.view = View::Wiki;
                        }
                    });
                }
            }
            ui.label(egui::RichText::new("Insights").strong());
            egui::ScrollArea::vertical().show(ui, |ui| {
                for ins in &insights {
                    ui.label(format!("• {}", ins.text));
                }
                if insights.is_empty() {
                    ui.label("No insights yet.");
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
            if self.pages.len() <= 1 {
                ui.label(
                    egui::RichText::new(
                        "⚠ Almost no wiki context yet. Add/connect sources and ingest them first; otherwise chat can only say the wiki does not cover the question.",
                    )
                    .small(),
                );
            }
            ui.separator();
            let avail = ui.available_height() - 46.0;
            egui::ScrollArea::vertical()
                .max_height(avail.max(100.0))
                .min_scrolled_height(avail.max(100.0))
                .stick_to_bottom(true)
                .show(ui, |ui| {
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
                let resp = ui.text_edit_singleline(&mut self.chat_input);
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
        let sources = self
            .project
            .as_ref()
            .map(|p| p.list_sources().len())
            .unwrap_or(0);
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
                "Diagnostics: project={project_path}; pages={pages}; sources={sources}; graph={nodes} nodes/{edges} edges; endpoint={} reachable={reachable}; model={} path={} exists={model_exists}; llama-server={server_bin}; connected_dir={}",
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
            self.status = "Log copied to clipboard".to_string();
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
                });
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
                    if ui.button("Start LLM server").clicked() {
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
            self.download_pct = 0.0;
            std::thread::spawn(move || {
                let tx2 = tx.clone();
                let mut progress = move |done: u64, total: u64| {
                    let _ = tx2.send(JobMsg::Download(done, total));
                };
                let res = llm::download(llm::MODEL_URL, &dest, &mut progress);
                let _ = tx.send(JobMsg::DownloadDone(res));
            });
        }
        if start_server {
            save = true;
            let cfg = self.settings.clone();
            let tx = self.job_channel();
            self.server_state = "Starting llama-server…".to_string();
            applog::info(
                "llm",
                &format!(
                    "manual llama-server start requested: endpoint={} port={} model_path={}",
                    cfg.base_url, cfg.port, cfg.model_path
                ),
            );
            std::thread::spawn(move || {
                let res = llm::ServerHandle::launch(&cfg).map(|handle| {
                    let msg = format!(
                        "LLM server: running on port {} ({})",
                        cfg.port, cfg.model_label
                    );
                    (handle, msg)
                });
                let _ = tx.send(JobMsg::ServerDone(res));
            });
        }
        if stop_server {
            if let Some(mut h) = self.server.take() {
                h.stop();
                applog::info("llm", "managed llama-server stopped by user");
            } else {
                applog::warn(
                    "llm",
                    "stop requested, but this app instance does not own a managed llama-server handle",
                );
            }
            self.server_state = "LLM server: stopped".to_string();
        }
        if save {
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

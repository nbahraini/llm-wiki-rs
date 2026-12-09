//! egui front-end: Wiki / Sources / Search / Graph / Chat / Lint / Settings.

use crate::graph::{self, Graph};
use crate::model::WikiPage;
use crate::store::{ChatMsg, Conversation, Project, Settings};
use crate::telegram::{TgChat, TgClient, TgFile};
use crate::{ftp, ingest, llm, search, telegram};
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
    ServerDone(Result<String, String>),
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
        let project = if Project::is_project(&path) {
            Project::open(&path)
        } else {
            match Project::create(&path) {
                Ok(p) => p,
                Err(e) => {
                    self.status = format!("Cannot create project: {e}");
                    return;
                }
            }
        };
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
        self.project = Some(project);
        self.refresh_pages();
    }

    fn refresh_pages(&mut self) {
        if let Some(p) = &self.project {
            self.pages = p.list_pages();
            self.graph = Some(graph::build_graph(&self.pages));
        }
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
                            self.activity.push(format!(
                                "Telegram connected (authorized: {authorized})"
                            ));
                        }
                        Ok(TgOp::CodeSent) => {
                            self.activity.push("Telegram: login code sent".to_string());
                        }
                        Ok(TgOp::SignedIn(true)) => {
                            self.activity.push("Telegram: signed in".to_string());
                        }
                        Ok(TgOp::SignedIn(false)) => {
                            self.tg_need_password = true;
                            self.activity
                                .push("Telegram: enter your two-step password".to_string());
                        }
                        Ok(TgOp::PasswordDone) => {
                            self.tg_need_password = false;
                            self.activity.push("Telegram: signed in".to_string());
                        }
                        Ok(TgOp::Chats(chats)) => {
                            for ch in chats {
                                if !self.tg_chats.iter().any(|c| c.id == ch.id) {
                                    self.tg_chats.push(ch);
                                }
                            }
                        }
                        Ok(TgOp::Files(files)) => {
                            self.tg_files = files;
                        }
                        Ok(TgOp::Downloaded(rel)) => {
                            self.activity.push(format!("Telegram: downloaded {rel}"));
                            self.refresh_pages();
                            self.start_ingest(vec![rel]);
                        }
                        Err(e) => {
                            self.activity.push(format!("Telegram error: {e}"));
                        }
                    }
                }
                JobMsg::TgConnectFailed(e) => {
                    self.tg_busy = false;
                    self.activity.push(format!("Telegram connect failed: {e}"));
                }
                JobMsg::FtpListed(res) => {
                    self.ftp_busy = false;
                    match res {
                        Ok(entries) => {
                            self.activity
                                .push(format!("FTP: {} entries listed", entries.len()));
                            self.ftp_entries = entries;
                        }
                        Err(e) => self.activity.push(format!("FTP error: {e}")),
                    }
                }
                JobMsg::FtpDownloaded(res) => {
                    self.ftp_busy = false;
                    match res {
                        Ok(rel) => {
                            self.activity.push(format!("FTP: downloaded {rel}"));
                            self.refresh_pages();
                            self.start_ingest(vec![rel]);
                        }
                        Err(e) => self.activity.push(format!("FTP error: {e}")),
                    }
                }
                JobMsg::Progress(s) => {
                    self.status = s.clone();
                    self.activity.push(s);
                    if self.activity.len() > 30 {
                        self.activity.remove(0);
                    }
                }
                JobMsg::IngestDone(src, res) => match res {
                    Ok(msg) => {
                        self.activity.push(format!("✓ {src}: {msg}"));
                        self.refresh_pages();
                    }
                    Err(e) => self.activity.push(format!("✗ {src}: {e}")),
                },
                JobMsg::ChatDone(res) => {
                    self.busy = false;
                    match res {
                        Ok(answer) => {
                            if let Some(conv) = self.conversations.get_mut(self.active_conv) {
                                conv.messages.push(ChatMsg {
                                    role: "assistant".to_string(),
                                    content: answer,
                                });
                            }
                            if let Some(p) = &self.project {
                                p.save_conversations(&self.conversations);
                            }
                        }
                        Err(e) => self.status = format!("Chat failed: {e}"),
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
                            self.status = "Model downloaded".to_string();
                            if let Some(p) = &self.project {
                                self.settings = p.load_settings();
                            }
                        }
                        Err(e) => self.status = format!("Download failed: {e}"),
                    }
                }
                JobMsg::ServerDone(res) => match res {
                    Ok(msg) => self.server_state = msg,
                    Err(e) => self.server_state = format!("LLM server error: {e}"),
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
            return;
        }
        let Some(project) = &self.project else { return };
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

    fn start_ingest(&mut self, sources: Vec<String>) {
        if self.busy || sources.is_empty() {
            return;
        }
        let Some(project) = &self.project else { return };
        let root = project.root.clone();
        let cfg = self.settings.clone();
        let tx = self.job_channel();
        self.busy = true;
        std::thread::spawn(move || {
            let project = Project::open(&root);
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
        if question.is_empty() || self.busy {
            return;
        }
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
            let hits = search::search(&pages, g.as_ref(), &question, 5);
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
        if self.busy || self.downloading {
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
                .filter(|s| !cached_pages.contains(*s))
                .cloned()
                .collect();
            if ui
                .add_enabled(!pending.is_empty() && !self.busy, egui::Button::new("Ingest all pending"))
                .clicked()
            {
                ingest = pending.clone();
            }
            ui.add_space(6.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                for s in &sources {
                    ui.horizontal(|ui| {
                        let done = cached_pages.contains(s);
                        ui.label(if done { "✓" } else { "•" });
                        ui.label(s);
                        if !done
                            && ui
                                .add_enabled(!self.busy, egui::Button::new("Ingest"))
                                .clicked()
                        {
                            ingest = vec![s.clone()];
                        }
                    });
                }
                if sources.is_empty() {
                    ui.label("No sources yet — add documents (txt, md, pdf, csv, json, org).");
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
            let cfg = self.ftp_cfg();
            let tx = self.job_channel();
            self.ftp_busy = true;
            std::thread::spawn(move || {
                let _ = tx.send(JobMsg::FtpListed(ftp::list(&cfg)));
            });
        }
        if let Some(name) = ftp_download {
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
        if add_files {
            if let Some(files) = rfd::FileDialog::new()
                .add_filter("Documents", &["txt", "md", "pdf", "csv", "json", "org"])
                .pick_files()
            {
                if let Some(p) = &self.project {
                    for f in files {
                        if let Some(name) = f.file_name().map(|n| n.to_string_lossy().to_string()) {
                            let dest = p.root.join("raw/sources").join(&name);
                            let _ = std::fs::copy(&f, &dest);
                        }
                    }
                    self.activity.push("Sources added".to_string());
                }
            }
        }
        if !ingest.is_empty() {
            self.start_ingest(ingest);
        }
    }

    fn search_view(&mut self, ctx: &egui::Context) {
        let mut run = false;
        let mut open: Option<String> = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Search");
            ui.horizontal(|ui| {
                let resp = ui.text_edit_singleline(&mut self.search_query);
                if ui.button("Search").clicked() || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    run = true;
                }
            });
            ui.label(
                egui::RichText::new("Keyword search over titles, tags and bodies, expanded through the relevance graph.")
                    .small()
                    .weak(),
            );
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (i, score) in &self.search_results {
                    let p = &self.pages[*i];
                    if ui
                        .selectable_label(false, format!("[{:.0}] [[{}]] — {}", score, p.title, p.rel_path))
                        .clicked()
                    {
                        open = Some(p.rel_path.clone());
                    }
                }
            });
        });
        if run {
            self.search_results =
                search::search(&self.pages, self.graph.as_ref(), &self.search_query.clone(), 30);
        }
        if let Some(rel) = open {
            self.selected_page = Some(rel);
            self.view = View::Wiki;
        }
    }

    fn graph_view(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Knowledge Graph");
                ui.checkbox(&mut self.color_by_community, "Color by community");
                if ui.button("Rebuild").clicked() {
                    self.refresh_pages();
                }
            });
            ui.separator();
            let Some(g) = &self.graph else {
                ui.label("No graph yet.");
                return;
            };
            if g.nodes.is_empty() {
                ui.label("No pages yet — ingest some sources first.");
                return;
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
            ui.separator();
            let avail = ui.available_height() - 46.0;
            egui::ScrollArea::vertical()
                .max_height(avail.max(100.0))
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
            if let Some(p) = &self.project {
                self.lint_issues = ingest::lint(p);
            }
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
            self.project = None;
            self.ensure_project();
        }
        if download_model {
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_else(|_| ".".to_string());
            let dest = Path::new(&home).join("llm-wiki-models").join(llm::MODEL_FILE);
            self.settings.model_path = dest.to_string_lossy().to_string();
            save = true;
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
            std::thread::spawn(move || {
                let res = match llm::ServerHandle::launch(&cfg) {
                    Ok(h) => {
                        // Keep the handle alive by leaking it into a static slot is
                        // complex; instead report and let the process run detached
                        // is wrong — so we hand it back via a global.
                        SERVER_SLOT.with(|slot| {
                            *slot.borrow_mut() = Some(h);
                        });
                        Ok(format!(
                            "LLM server: running on port {} ({})",
                            cfg.port, cfg.model_label
                        ))
                    }
                    Err(e) => Err(e),
                };
                let _ = tx.send(JobMsg::ServerDone(res));
            });
        }
        if stop_server {
            if let Some(mut h) = self.server.take() {
                h.stop();
            }
            SERVER_SLOT.with(|slot| {
                if let Some(mut h) = slot.borrow_mut().take() {
                    h.stop();
                }
            });
            self.server_state = "LLM server: stopped".to_string();
        }
        if save {
            if let Some(p) = &self.project {
                p.save_settings(&self.settings);
            }
        }
    }
}

thread_local! {
    static SERVER_SLOT: std::cell::RefCell<Option<llm::ServerHandle>> =
        const { std::cell::RefCell::new(None) };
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

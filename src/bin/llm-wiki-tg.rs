//! Telegram helper for LLM Wiki (bin name: llm-wiki-tg).
//! Speaks JSON-lines on stdin/stdout and holds one MTProto session
//! (grammers). The GUI app drives it; it can also be used standalone.
//!
//! Startup: llm-wiki-tg --api-id <id> --api-hash <hash> --session <file>
//! Emits {"ready":true,"authorized":bool} once connected.
//!
//! Commands (one JSON object per line):
//!   {"cmd":"request_code","phone":"+98..."}
//!   {"cmd":"sign_in","code":"12345"}        -> may answer need_password
//!   {"cmd":"password","password":"..."}
//!   {"cmd":"dialogs"}                       -> chats the account is in (+ Saved Messages)
//!   {"cmd":"resolve","username":"somechannel"}  -> add a public channel by @name
//!   {"cmd":"files","chat":<id>,"limit":80}  -> document attachments in that chat
//!   {"cmd":"download","chat":<id>,"msg":<id>,"dest":"/path/file.pdf"}
//!   {"cmd":"quit"}

use grammers_client::types::{Chat, LoginToken, Media, PasswordToken};
use grammers_client::{Client, Config, SignInError};
use grammers_session::Session;
use std::collections::HashMap;
use std::io::{BufRead, Write};
use tokio::io::AsyncBufReadExt;

fn out(v: serde_json::Value) {
    println!("{}", v.to_string());
    let _ = std::io::stdout().flush();
}

fn err(msg: impl std::fmt::Display) -> serde_json::Value {
    serde_json::json!({"ok": false, "error": msg.to_string()})
}

struct State {
    client: Client,
    login_token: Option<LoginToken>,
    password_token: Option<PasswordToken>,
    chats: HashMap<i64, grammers_client::types::PackedChat>,
    me_id: i64,
}

impl State {
    fn chat_json(&mut self, chat: &Chat) -> serde_json::Value {
        let kind = match chat {
            Chat::Channel(_) => "channel",
            Chat::Group(_) => "group",
            Chat::User(_) => {
                if chat.id() == self.me_id {
                    "saved"
                } else {
                    "user"
                }
            }
        };
        self.chats.insert(chat.id(), chat.pack());
        serde_json::json!({
            "id": chat.id(),
            "name": if kind == "saved" { "Saved Messages".to_string() } else { chat.name().to_string() },
            "kind": kind,
        })
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut api_id: i32 = 0;
    let mut api_hash = String::new();
    let mut session_path = String::from("telegram.session");
    let mut i = 1;
    while i + 1 < args.len() || i < args.len() {
        match args.get(i).map(|s| s.as_str()) {
            Some("--api-id") => {
                api_id = args.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(0);
                i += 2;
            }
            Some("--api-hash") => {
                api_hash = args.get(i + 1).cloned().unwrap_or_default();
                i += 2;
            }
            Some("--session") => {
                session_path = args.get(i + 1).cloned().unwrap_or(session_path);
                i += 2;
            }
            _ => break,
        }
    }
    if api_id == 0 || api_hash.is_empty() {
        out(serde_json::json!({"ready": false, "error": "missing --api-id/--api-hash (create them at my.telegram.org)"}));
        return;
    }
    let session = match Session::load_file_or_create(&session_path) {
        Ok(s) => s,
        Err(e) => {
            out(serde_json::json!({"ready": false, "error": format!("session: {e}")}));
            return;
        }
    };
    let client = match Client::connect(Config {
        session,
        api_id,
        api_hash,
        params: Default::default(),
    })
    .await
    {
        Ok(c) => c,
        Err(e) => {
            out(serde_json::json!({"ready": false, "error": format!("connect: {e}")}));
            return;
        }
    };
    let authorized = client.is_authorized().await.unwrap_or(false);
    let me_id = if authorized {
        client.get_me().await.map(|u| u.id()).unwrap_or(0)
    } else {
        0
    };
    let mut state = State {
        client,
        login_token: None,
        password_token: None,
        chats: HashMap::new(),
        me_id,
    };
    out(serde_json::json!({"ready": true, "authorized": authorized}));

    let stdin = tokio::io::stdin();
    let mut lines = tokio::io::BufReader::new(stdin).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else {
            out(err("bad json"));
            continue;
        };
        let cmd = req["cmd"].as_str().unwrap_or("");
        match cmd {
            "request_code" => {
                let phone = req["phone"].as_str().unwrap_or("");
                match state.client.request_login_code(phone).await {
                    Ok(token) => {
                        state.login_token = Some(token);
                        out(serde_json::json!({"ok": true, "message": "code sent"}));
                    }
                    Err(e) => out(err(e)),
                }
            }
            "sign_in" => {
                let code = req["code"].as_str().unwrap_or("");
                let Some(token) = state.login_token.take() else {
                    out(err("request a code first"));
                    continue;
                };
                match state.client.sign_in(&token, code).await {
                    Ok(user) => {
                        state.me_id = user.id();
                        save_session(&state.client, &session_path);
                        out(serde_json::json!({"ok": true, "authorized": true}));
                    }
                    Err(SignInError::PasswordRequired(tok)) => {
                        state.password_token = Some(tok);
                        out(serde_json::json!({"ok": false, "need_password": true}));
                    }
                    Err(e) => out(err(e)),
                }
            }
            "password" => {
                let password = req["password"].as_str().unwrap_or("");
                let Some(tok) = state.password_token.take() else {
                    out(err("no password step pending"));
                    continue;
                };
                match state.client.check_password(tok, password).await {
                    Ok(user) => {
                        state.me_id = user.id();
                        save_session(&state.client, &session_path);
                        out(serde_json::json!({"ok": true, "authorized": true}));
                    }
                    Err(e) => out(err(e)),
                }
            }
            "dialogs" => {
                let mut list = Vec::new();
                let mut iter = state.client.iter_dialogs();
                let mut failure: Option<String> = None;
                loop {
                    match iter.next().await {
                        Ok(Some(dialog)) => {
                            let chat = dialog.chat().clone();
                            list.push(state.chat_json(&chat));
                        }
                        Ok(None) => break,
                        Err(e) => {
                            failure = Some(e.to_string());
                            break;
                        }
                    }
                }
                save_session(&state.client, &session_path);
                match failure {
                    Some(e) => out(err(e)),
                    None => out(serde_json::json!({"ok": true, "dialogs": list})),
                }
            }
            "resolve" => {
                let username = req["username"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches('@')
                    .trim_start_matches("https://t.me/");
                match state.client.resolve_username(username).await {
                    Ok(Some(chat)) => {
                        let v = state.chat_json(&chat);
                        out(serde_json::json!({"ok": true, "chat": v}));
                    }
                    Ok(None) => out(err("username not found")),
                    Err(e) => out(err(e)),
                }
            }
            "files" => {
                let chat_id = req["chat"].as_i64().unwrap_or(0);
                let limit = req["limit"].as_u64().unwrap_or(80) as usize;
                let Some(packed) = state.chats.get(&chat_id).cloned() else {
                    out(err("unknown chat — list dialogs or resolve first"));
                    continue;
                };
                let mut files = Vec::new();
                let mut iter = state.client.iter_messages(packed).limit(limit);
                let mut failure: Option<String> = None;
                loop {
                    match iter.next().await {
                        Ok(Some(msg)) => {
                            if let Some(Media::Document(doc)) = msg.media() {
                                files.push(serde_json::json!({
                                    "msg": msg.id(),
                                    "name": doc.name(),
                                    "size": doc.size(),
                                    "date": msg.date().format("%Y-%m-%d").to_string(),
                                    "caption": msg.text().chars().take(90).collect::<String>(),
                                }));
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            failure = Some(e.to_string());
                            break;
                        }
                    }
                }
                match failure {
                    Some(e) => out(err(e)),
                    None => out(serde_json::json!({"ok": true, "files": files})),
                }
            }
            "download" => {
                let chat_id = req["chat"].as_i64().unwrap_or(0);
                let msg_id = req["msg"].as_i64().unwrap_or(0) as i32;
                let dest = req["dest"].as_str().unwrap_or("");
                let Some(packed) = state.chats.get(&chat_id).cloned() else {
                    out(err("unknown chat"));
                    continue;
                };
                match state.client.get_messages_by_id(packed, &[msg_id]).await {
                    Ok(msgs) => match msgs.into_iter().next().flatten() {
                        Some(msg) => match msg.download_media(dest).await {
                            Ok(true) => out(serde_json::json!({"ok": true})),
                            Ok(false) => out(err("message has no downloadable media")),
                            Err(e) => out(err(e)),
                        },
                        None => out(err("message not found")),
                    },
                    Err(e) => out(err(e)),
                }
            }
            "quit" => {
                save_session(&state.client, &session_path);
                out(serde_json::json!({"ok": true, "bye": true}));
                break;
            }
            _ => out(err(format!("unknown cmd {cmd}"))),
        }
    }
    save_session(&state.client, &session_path);
}

fn save_session(client: &Client, path: &str) {
    let _ = client.session().save_to_file(path);
}

// Keep BufRead imported for line-based stdin on some toolchains.
#[allow(dead_code)]
fn _unused(_: &dyn BufRead) {}

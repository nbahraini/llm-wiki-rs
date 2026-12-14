// Persistent troubleshooting log.
//
// The log lives in `<project>/.llmwiki/app.log`. It is deliberately plain
// text so it can be opened, copied, or sent for troubleshooting without any
// special tooling. Callers must never pass credentials to this module.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

pub fn init(path: PathBuf) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut slot) = LOG_PATH.lock() {
        *slot = Some(path);
    }
    info("app", "log initialized");
}

pub fn path() -> Option<PathBuf> {
    LOG_PATH.lock().ok().and_then(|slot| slot.clone())
}

pub fn path_string() -> String {
    path()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "(log not initialized)".to_string())
}

pub fn info(area: &str, message: &str) {
    log("INFO", area, message);
}

pub fn warn(area: &str, message: &str) {
    log("WARN", area, message);
}

pub fn error(area: &str, message: &str) {
    log("ERROR", area, message);
}

pub fn log(level: &str, area: &str, message: &str) {
    let clean = message.replace('\r', " ").replace('\n', " | ");
    let line = format!("[{}Z] [{level}] [{area}] {clean}\n", timestamp_now());
    eprint!("{line}");

    let Ok(slot) = LOG_PATH.lock() else {
        return;
    };
    let Some(path) = slot.as_ref() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    rotate_if_needed(path);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

fn rotate_if_needed(path: &PathBuf) {
    let too_big = std::fs::metadata(path)
        .map(|m| m.len() > MAX_LOG_BYTES)
        .unwrap_or(false);
    if too_big {
        let rotated = path.with_file_name("app.log.1");
        let _ = std::fs::remove_file(&rotated);
        let _ = std::fs::rename(path, rotated);
    }
}

pub fn tail(max_lines: usize) -> Vec<String> {
    let Some(path) = path() else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    // Avoid loading an unbounded file into the UI. The log is rotated at
    // 5 MiB, and the last 512 KiB is more than enough for the Log view.
    let start = bytes.len().saturating_sub(512 * 1024);
    let text = String::from_utf8_lossy(&bytes[start..]);
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    if lines.len() > max_lines {
        lines = lines.split_off(lines.len() - max_lines);
    }
    lines
}

pub fn clear() {
    if let Some(path) = path() {
        let _ = std::fs::write(&path, "");
    }
    info("app", "log cleared by user");
}

fn timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    timestamp_from_unix(secs)
}

fn timestamp_from_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let hour = day_secs / 3600;
    let minute = (day_secs % 3600) / 60;
    let second = day_secs % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_utc() {
        assert_eq!(timestamp_from_unix(0), "1970-01-01 00:00:00");
        assert_eq!(timestamp_from_unix(1_700_000_000), "2023-11-14 22:13:20");
    }
}

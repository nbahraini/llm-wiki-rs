// Private FTP import: connect to the user's own FTP server with their
// credentials, list a folder, and download selected files (books and
// documents) into the project's raw/sources/.

use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct FtpConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub path: String, // remote folder, e.g. "/books"
    pub ftps: bool,   // implicit FTPS (usually port 990)
}

#[derive(Debug, Clone)]
pub struct FtpEntry {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

fn connect(cfg: &FtpConfig) -> Result<suppaftp::FtpStream, String> {
    if cfg.ftps {
        return Err("FTPS is not supported in this build yet — use plain FTP (for example over your LAN or VPN), or SFTP via a mounted folder.".to_string());
    }
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let mut ftp =
        suppaftp::FtpStream::connect(addr).map_err(|e| format!("FTP connect failed: {e}"))?;
    ftp.login(&cfg.user, &cfg.password)
        .map_err(|e| format!("FTP login failed: {e}"))?;
    if !cfg.path.is_empty() && cfg.path != "/" {
        ftp.cwd(&cfg.path)
            .map_err(|e| format!("FTP folder {} failed: {e}", cfg.path))?;
    }
    Ok(ftp)
}

pub fn list(cfg: &FtpConfig) -> Result<Vec<FtpEntry>, String> {
    let mut ftp = connect(cfg)?;
    let lines = ftp.list(None).map_err(|e| format!("FTP list failed: {e}"))?;
    let _ = ftp.quit();
    let mut out = Vec::new();
    for line in lines {
        if let Ok(f) = line.parse::<suppaftp::list::File>() {
            out.push(FtpEntry {
                name: f.name().to_string(),
                size: f.size() as u64,
                is_dir: f.is_directory(),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn download(cfg: &FtpConfig, name: &str, dest: &Path) -> Result<u64, String> {
    let mut ftp = connect(cfg)?;
    let mut cursor = ftp
        .retr_as_buffer(name)
        .map_err(|e| format!("FTP download of {name} failed: {e}"))?;
    let _ = ftp.quit();
    let mut bytes = Vec::new();
    cursor
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read failed: {e}"))?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(dest, &bytes).map_err(|e| e.to_string())?;
    Ok(bytes.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults() {
        let c = FtpConfig::default();
        assert_eq!(c.port, 0);
        assert!(!c.ftps);
    }
}

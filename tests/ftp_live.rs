//! Live FTP test — run with a local test server up:
//!   python3 -m pyftpdlib -p 2121 -w -u tester -P testpass -d /tmp/ftp-root
//!   cargo test --test ftp_live -- --ignored
#![allow(dead_code)]
include!("../src/ftp.rs");

#[test]
#[ignore]
fn ftp_list_and_download() {
    let cfg = FtpConfig {
        host: "127.0.0.1".into(),
        port: 2121,
        user: "tester".into(),
        password: "testpass".into(),
        path: "/".into(),
        ftps: false,
    };
    let entries = list(&cfg).expect("list");
    assert!(entries.iter().any(|e| e.name == "test-book.txt"), "entries: {entries:?}");
    let dest = std::env::temp_dir().join("ftp-dl-test-book.txt");
    let n = download(&cfg, "test-book.txt", &dest).expect("download");
    assert!(n > 0);
    assert!(dest.exists());
}

//! 同步診斷日誌的單元測試。

use tempfile::tempdir;

use super::{enabled_for, log_for};

#[test]
fn only_the_value_1_enables_the_log() {
    assert!(enabled_for(Some("1")));
    for value in [None, Some(""), Some("0"), Some("true"), Some("01")] {
        assert!(!enabled_for(value), "{value:?} 不应启用诊断日志");
    }
}

#[test]
fn disabled_log_writes_nothing() {
    let dir = tempdir().unwrap();
    let sync_path = dir.path().join("sync.vault");
    log_for(false, &sync_path, "should not appear");
    assert!(!dir.path().join("sync-debug.log").exists());
}

#[test]
fn enabled_log_appends_private_lines_next_to_the_sync_file() {
    let dir = tempdir().unwrap();
    let sync_path = dir.path().join("sync.vault");
    log_for(true, &sync_path, "first line");
    log_for(true, &sync_path, "second line");
    let log = dir.path().join("sync-debug.log");
    let content = std::fs::read_to_string(&log).unwrap();
    assert!(content.contains("first line"), "首行应写入：{content}");
    assert!(content.contains("second line"), "日志应累加：{content}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&log).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "日志应为仅本人可读写");
    }
}

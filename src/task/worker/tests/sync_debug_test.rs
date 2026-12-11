//! 同步診斷日誌的單元測試。

use tempfile::tempdir;

use super::{append_with_limit, clear, enabled_for, log_for};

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

/// 到達大小上限時丟棄舊內容：日誌不該無限制長大。
#[test]
fn the_log_is_dropped_when_it_reaches_the_limit() {
    let dir = tempdir().unwrap();
    let sync_path = dir.path().join("sync.vault");
    let log = dir.path().join("sync-debug.log");
    // 每行約 25～30 位元組；上限 30 讓第三次寫入一定先清掉舊檔。
    append_with_limit(&sync_path, "first", 30);
    append_with_limit(&sync_path, "second", 30);
    append_with_limit(&sync_path, "third", 30);
    let content = std::fs::read_to_string(&log).unwrap();
    assert!(content.contains("third"), "最新一行應保留：{content}");
    assert!(
        !content.contains("first"),
        "超過上限後舊內容應清除：{content}"
    );
}

/// 清除同步設定時一併刪除日誌（不留下舊帳號的同步活動紀錄）。
#[test]
fn clear_removes_the_log() {
    let dir = tempdir().unwrap();
    let sync_path = dir.path().join("sync.vault");
    let log = dir.path().join("sync-debug.log");
    log_for(true, &sync_path, "line");
    assert!(log.exists());
    clear(&sync_path);
    assert!(!log.exists(), "日誌應被刪除");
    // 不存在時視為成功。
    clear(&sync_path);
}

/// 已存在的日誌若權限過寬，也要收緊為 0600（不能只管新建的檔案）。
#[cfg(unix)]
#[test]
fn an_existing_log_is_tightened_to_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempdir().unwrap();
    let sync_path = dir.path().join("sync.vault");
    let log = dir.path().join("sync-debug.log");
    std::fs::write(&log, b"old\n").unwrap();
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
    log_for(true, &sync_path, "line");
    let mode = std::fs::metadata(&log).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "既有日誌也應收緊權限");
}

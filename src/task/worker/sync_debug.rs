//! 同步診斷日誌（診斷用）。
//!
//! 設定環境變數 `OHMYXJTU_SYNC_DEBUG=1` 時，同步流程把每個檔案的處理狀態
//! 附加到 `sync-debug.log`（與 `sync.vault` 同目錄，權限 `0600`）。目的是回答
//! 「為什麼這台電腦不自動上傳／為什麼每次同步都在下載」：每個檔案都記錄
//! 三方比對的輸入（本機是否變更、遠端是否變更、記錄與遠端各自的版本）與
//! 最終計畫，以及實際執行的動作。
//!
//! 只記錄檔名、布林值、版本識別的前綴與計畫名稱，**不含**任何檔案內容、
//! 帳號或口令。寫入失敗一律忽略：診斷不得影響同步本身。

use std::io::Write as _;
use std::path::Path;

/// 環境變數：設為 `1` 時輸出同步診斷日誌。
const DEBUG_ENV: &str = "OHMYXJTU_SYNC_DEBUG";

/// 診斷日誌檔名（位於 `sync.vault` 同目錄）。
const LOG_FILE: &str = "sync-debug.log";

/// 是否啟用同步診斷。
pub(super) fn enabled() -> bool {
    enabled_for(std::env::var(DEBUG_ENV).as_deref().ok())
}

/// 由環境變數的值判斷是否啟用（純函式，供測試）。
fn enabled_for(value: Option<&str>) -> bool {
    matches!(value, Some("1"))
}

/// 附加一行診斷訊息；未啟用時什麼都不做。
pub(super) fn log(sync_path: &Path, message: &str) {
    log_for(enabled(), sync_path, message);
}

/// [`log`] 的顯式開關版本（測試用，避免動行程全域的環境變數）。
fn log_for(enabled: bool, sync_path: &Path, message: &str) {
    if enabled {
        append(sync_path, message);
    }
}

/// 實際寫入日誌：時間戳＋訊息，附加到 `sync-debug.log`。
fn append(sync_path: &Path, message: &str) {
    let path = sync_path.with_file_name(LOG_FILE);
    let Ok(mut file) = open_append(&path) else {
        return;
    };
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let _ = writeln!(file, "{stamp} {message}");
}

/// 以 `0600` 權限開啟（或建立）附加用的日誌檔。
fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
#[path = "tests/sync_debug_test.rs"]
mod sync_debug_test;

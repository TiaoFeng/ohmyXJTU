//! 堅果雲 WebDAV 同步：測試連線、導入、上傳／下載與設定。
//!
//! 同步屬網路任務，因此由工作者執行（任務服務明文不經網路）。磁碟上的檔案
//! 本來就是加密的，這裡只做檔案傳輸與三方比對，不在記憶體中解開密文。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::error::{AppError, AppResult};
use crate::sync::config::{self, FileRecord, SyncConfig, SyncFile};
use crate::sync::engine::{self, Plan};
use crate::sync::webdav::{Precondition, WebDav};
use crate::task::protocol::{Event, SyncStateView};

use super::{Worker, sync_debug};

/// 解鎖前同步的單一請求逾時。
///
/// 同步是輔助功能：伺服器不可達時寧可快速失敗（解鎖照常），也不能讓使用者
/// 在解鎖畫面等預設的長逾時。同步檔只有數 KB，5 秒對正常網路綽綽有餘。
const PRE_UNLOCK_SYNC_TIMEOUT: Duration = Duration::from_secs(5);

/// 導入時暫存的設定與記錄：解鎖後才寫得進 `sync.vault`。
pub(super) struct PendingSync {
    config: SyncConfig,
    records: Vec<(SyncFile, FileRecord)>,
}

impl Worker {
    /// 建立 WebDAV 端點（依設定）。
    fn webdav_for(&self, config: &SyncConfig) -> WebDav {
        WebDav::new(
            Arc::clone(&self.webdav),
            config.url.clone(),
            &config.account,
            &config.app_password,
        )
    }

    /// 載入同步設定，並（有導入暫存時）寫回設定與記錄。
    ///
    /// 回傳需要告知使用者的提示而不直接送出事件：解鎖前的初始化發生在
    /// `VaultReady` 之前，那時解鎖畫面看不到底欄訊息，由呼叫端在適當時機回報。
    pub(super) fn init_sync(&mut self, passphrase: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        match self.sync.init(passphrase) {
            Ok(Some(notice)) => warnings.push(notice),
            Ok(None) => {}
            Err(err) => {
                let message = format!("同步设置不可用（{err}）；本次会话无法使用坚果云同步");
                self.sync.mark_unavailable(message.clone());
                warnings.push(message);
            }
        }
        if let Some(pending) = self.pending_sync.take()
            && let Err(err) = self.persist_pending_sync(pending)
        {
            warnings.push(format!("同步设置保存失败：{err}"));
        }
        // 未設定且存儲可用時不必打擾介面（預設就是未設定）；存儲不可用時一定要
        // 回報，否則介面只會顯示「配置并启用同步」，而那個動作必定失敗。
        if self.sync.config().is_some() || self.sync.unavailable_reason().is_some() {
            self.emit_sync_state();
        }
        self.sync_log(&format!(
            "init configured={} auto_sync={} unavailable={} credentials={} tasks={}",
            self.sync.config().is_some(),
            self.sync.config().is_some_and(|config| config.auto_sync),
            self.sync.unavailable_reason().is_some(),
            record_summary(self.sync.record(SyncFile::Credentials)),
            record_summary(self.sync.record(SyncFile::Tasks)),
        ));
        warnings
    }

    /// 附加一行同步診斷（未設定 `OHMYXJTU_SYNC_DEBUG=1` 時不做事）。
    fn sync_log(&self, message: &str) {
        sync_debug::log(self.sync.path(), message);
    }

    /// 診斷：記錄一次三方比對的輸入與結果。
    fn log_evaluation(
        &self,
        job: &str,
        file: SyncFile,
        record: &FileRecord,
        evaluation: &engine::Evaluation,
    ) {
        self.sync_log(&format!(
            "{job} {} local_changed={} remote_changed={} remote_exists={} record.version={} record.modified={} remote.etag={} remote.modified={} plan={:?}",
            file.remote_name(),
            evaluation.local_changed,
            evaluation.remote_changed,
            !evaluation.remote_absent,
            version_label(record.version.as_deref()),
            version_label(record.last_modified.as_deref()),
            version_label(evaluation.remote_etag.as_deref()),
            version_label(evaluation.remote_last_modified.as_deref()),
            evaluation.plan,
        ));
    }

    /// 把導入暫存的設定與記錄寫回 `sync.vault`。
    ///
    /// **先寫設定、再寫記錄**：`set_config` 在換伺服器／帳號時會作廢舊記錄
    ///（那些記錄指向另一個雲端），順序顛倒的話，導入當下剛算出、指向**新**目標的
    /// 記錄會被那一步清掉——之後的「立即同步」就會把「兩邊一致」誤報成衝突。
    fn persist_pending_sync(&mut self, pending: PendingSync) -> AppResult<()> {
        self.sync.set_config(pending.config)?;
        for (file, record) in pending.records {
            self.sync.set_record(file, record)?;
        }
        Ok(())
    }

    /// 回報目前同步設定（不含秘密）。
    fn emit_sync_state(&mut self) {
        let unavailable = self.sync.unavailable_reason().is_some();
        let view = match self.sync.config() {
            Some(config) => SyncStateView {
                configured: true,
                unavailable,
                url: config.url.clone(),
                account: config.account.clone(),
                auto_sync: config.auto_sync,
            },
            None => SyncStateView {
                unavailable,
                ..SyncStateView::default()
            },
        };
        self.emit(Event::SyncState(Box::new(view)));
    }

    /// 已設定時的連線設定（複製）；設定不可用時回錯。
    fn require_sync_config(&self) -> AppResult<SyncConfig> {
        let config = self
            .sync
            .config()
            .cloned()
            .ok_or_else(|| AppError::config("尚未配置坚果云同步"))?;
        config::validate(&config)?;
        Ok(config)
    }

    /// 測試連線與寫入權限（登入畫面與設定表單共用）。
    pub(super) fn sync_test_connection(&mut self, config: SyncConfig) -> AppResult<()> {
        let result = config::validate(&config).and_then(|()| self.webdav_for(&config).check());
        let event = match result {
            Ok(()) => Event::SyncTestResult {
                ok: true,
                message: "连接成功".to_owned(),
            },
            Err(err) => Event::SyncTestResult {
                ok: false,
                message: err.to_string(),
            },
        };
        self.emit(event);
        Ok(())
    }

    /// 從雲端導入：下載遠端檔案覆寫本機，暫存設定與記錄待解鎖後保存。
    pub(super) fn sync_import(&mut self, config: SyncConfig) -> AppResult<()> {
        config::validate(&config)?;
        let dav = self.webdav_for(&config);
        let records = engine::import(&dav, &self.sync_local)?;
        self.pending_sync = Some(PendingSync { config, records });
        self.emit(Event::SyncImported {
            message: "已从坚果云导入，请输入加密口令解锁".to_owned(),
        });
        Ok(())
    }

    /// 解鎖前的同步：口令還在手上，先把雲端的新內容拉下來，讓後續的
    /// 憑證／任務載入直接讀到最新版本，不必「下載後重新鎖定、再輸入一次口令」。
    ///
    /// 只做 `Pull`：解鎖前沒有會話可暫停，也沒有記憶體狀態要作廢；上傳留給
    /// 解鎖後的自動同步。下載內容先以同一口令驗證（見 [`Self::pull_before_unlock`]），
    /// 解不開就保留本機檔案。失敗一律只回報、不中斷解鎖：同步是輔助功能，
    /// 不可成為開啟程式的必要條件。
    ///
    /// 回傳應在 `VaultReady` 之後顯示的提示：解鎖畫面不顯示底欄訊息。
    pub(super) fn sync_before_unlock(&mut self, passphrase: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let Some(config) = self.sync.config().cloned() else {
            return warnings;
        };
        if !config.auto_sync {
            return warnings;
        }
        if let Err(err) = config::validate(&config) {
            warnings.push(format!("解锁前同步失败：{err}"));
            return warnings;
        }
        let dav = self
            .webdav_for(&config)
            .with_timeout(PRE_UNLOCK_SYNC_TIMEOUT);
        let mut conflicts: Vec<&'static str> = Vec::new();
        for (file, path) in self.sync_local.clone() {
            let record = self.sync.record(file).clone();
            let evaluation = match engine::evaluate(&dav, file, &path, &record) {
                Ok(evaluation) => evaluation,
                Err(err) => {
                    warnings.push(format!("解锁前同步失败：{err}"));
                    return warnings;
                }
            };
            self.log_evaluation("unlock", file, &record, &evaluation);
            match evaluation.plan {
                Plan::Pull => {
                    if let Err(err) = self.pull_before_unlock(&dav, file, &path, passphrase) {
                        warnings.push(format!("解锁前同步失败：{err}"));
                    }
                }
                Plan::Conflict => conflicts.push(file.remote_name()),
                Plan::Noop | Plan::Push => {}
            }
        }
        if !conflicts.is_empty() {
            warnings.push(format!(
                "解锁前同步未处理冲突：以下文件在本机与云端都被修改：{}（请在坚果云同步设置中选择上传或下载）",
                conflicts.join("、")
            ));
        }
        warnings
    }

    /// 解鎖前下載單一檔案：**先以口令驗證內容，通過才覆寫本機**。
    ///
    /// 驗證的是完整的 AEAD 認證（不只是結構檢查）：內容必須真的能以本次解鎖
    /// 的口令解開。驗證失敗時本機檔案原封不動，使用者仍可正常解鎖。
    fn pull_before_unlock(
        &mut self,
        dav: &WebDav,
        file: SyncFile,
        path: &Path,
        passphrase: &str,
    ) -> AppResult<()> {
        let Some((bytes, meta)) = engine::fetch(dav, file)? else {
            self.sync_log(&format!("unlock {} remote absent", file.remote_name()));
            return Ok(());
        };
        if let Err(err) = crate::credentials::envelope::unseal(passphrase, aad_prefix(file), &bytes)
        {
            self.sync_log(&format!(
                "unlock {} verify failed: {err}",
                file.remote_name()
            ));
            return Err(AppError::webdav(format!(
                "云端文件 {} 无法以当前口令解开（{err}），已保留本机文件",
                file.remote_name()
            )));
        }
        let pulled = engine::commit_pull(dav, file, path, &bytes, &meta)?;
        self.sync_log(&format!(
            "unlock {} {} version={}",
            file.remote_name(),
            if pulled.overwritten {
                "downloaded"
            } else {
                "identical"
            },
            version_label(pulled.record.version.as_deref()),
        ));
        self.sync.set_record(file, pulled.record)?;
        Ok(())
    }

    /// 智慧同步：逐檔三方比對，只做無衝突的動作。
    ///
    /// 下載會覆寫本機檔案：只要評估出任何 `Plan::Pull`，就先暫停任務服務寫入，
    /// 並在**暫停生效後**重新核對該檔的本機指紋（評估到暫停之間使用者仍可能
    /// 寫入），已變更則改報衝突；且一旦真的下載過，錯誤路徑也必須重新鎖定
    ///（見 [`Self::settle_sync`]）。
    pub(super) fn sync_now(&mut self) -> AppResult<()> {
        self.sync_log("now start");
        let config = self.require_sync_config()?;
        let dav = self.webdav_for(&config);
        let plans = self.evaluate_all(&dav)?;
        let paused = plans
            .iter()
            .any(|(_, _, evaluation)| evaluation.plan == Plan::Pull);
        if paused {
            self.pause_tasks_for_sync()?;
        }
        let mut outcome = SyncOutcome::default();
        let result = self.apply_plans(&dav, plans, &mut outcome);
        let relocked = self.settle_sync(result, paused)?;
        self.finish_sync(&outcome, relocked);
        Ok(())
    }

    /// 暫停任務服務寫入並等待確認；失敗時補送一次恢復才回報。
    ///
    /// 逾時（`TaskReply` 有上限）代表**不知道暫停是否已生效**：不補送恢復的話，
    /// 存儲可能就此卡在暫停態，之後每次任務操作都失敗，直到重新解鎖。恢復是
    /// 幂等的，服務已停止時只是再一次送不出去，不影響回報的錯誤。
    fn pause_tasks_for_sync(&mut self) -> AppResult<()> {
        if let Err(err) = self.tasks.pause() {
            self.tasks.resume();
            return Err(err);
        }
        Ok(())
    }

    /// 唯讀評估所有同步檔案（只做 `HEAD` 與本機讀取，不寫入）。
    fn evaluate_all(
        &mut self,
        dav: &WebDav,
    ) -> AppResult<Vec<(SyncFile, PathBuf, engine::Evaluation)>> {
        let mut plans = Vec::new();
        for (file, path) in self.sync_local.clone() {
            let record = self.sync.record(file).clone();
            let evaluation = engine::evaluate(dav, file, &path, &record)?;
            self.log_evaluation("now", file, &record, &evaluation);
            plans.push((file, path, evaluation));
        }
        Ok(plans)
    }

    /// 依評估結果執行上傳／下載；衝突只記錄、不覆蓋。
    ///
    /// 結果寫進 `outcome` 而不是直接回報：回報要等 [`Self::settle_sync`] 收尾
    /// 之後再做，否則「重新解鎖」的訊息會蓋掉衝突。
    fn apply_plans(
        &mut self,
        dav: &WebDav,
        plans: Vec<(SyncFile, PathBuf, engine::Evaluation)>,
        outcome: &mut SyncOutcome,
    ) -> AppResult<()> {
        for (file, path, evaluation) in plans {
            match evaluation.plan {
                Plan::Noop => {}
                Plan::Push => {
                    let record = self.sync.record(file).clone();
                    let precondition = evaluation.precondition(record.etag.as_deref());
                    match engine::push(dav, file, &path, precondition) {
                        Ok(new) => {
                            self.sync_log(&format!(
                                "now {} push ok version={}",
                                file.remote_name(),
                                version_label(new.version.as_deref()),
                            ));
                            self.sync.set_record(file, new)?;
                            outcome.uploaded += 1;
                        }
                        // 檢查後遠端被其他裝置改動（條件未通過）：不覆蓋，改報衝突。
                        Err(AppError::WebDavConflict) => {
                            self.sync_log(&format!("now {} push conflict", file.remote_name()));
                            outcome.conflicts.push(file.remote_name());
                        }
                        Err(err) => return Err(err),
                    }
                }
                Plan::Pull => {
                    // 評估（`HEAD`）到暫停生效之間，使用者仍可能改動本機檔案；
                    // 暫停已生效後重新核對指紋，已變更就改報衝突，不用雲端覆寫
                    // 剛保存的修改。（有 Pull 計畫就一定有暫停，故重驗後到寫入
                    // 之間不會再有並行寫入。）
                    let record = self.sync.record(file).clone();
                    if engine::local_changed(&path, &record)? {
                        self.sync_log(&format!(
                            "now {} pull abandoned: local changed after evaluation",
                            file.remote_name()
                        ));
                        outcome.conflicts.push(file.remote_name());
                    } else if self.pull_file(dav, file, &path)?.is_some() {
                        outcome.downloaded += 1;
                    }
                }
                Plan::Conflict => {
                    self.sync_log(&format!("now {} conflict", file.remote_name()));
                    outcome.conflicts.push(file.remote_name());
                }
            }
        }
        self.sync_log(&format!(
            "now done uploaded={} downloaded={} conflicts={}",
            outcome.uploaded,
            outcome.downloaded,
            outcome.conflicts.len()
        ));
        Ok(())
    }

    /// 下載單一檔案。
    ///
    /// 回傳 `None` 代表遠端沒有此檔；`Some(overwritten)` 代表已下載，
    /// `overwritten` 指出本機檔案是否確實被覆寫（否則內容相同、只更新記錄）。
    ///
    /// 覆寫後**立刻**立旗標 `sync_pulled`（在 `set_record` 之前）：之後無論
    /// `set_record` 或下一筆下載失敗，都由 [`Self::settle_sync`] 確保重新鎖定。
    /// 下載內容與本機相同時不算覆寫：只更新記錄，不強迫重新解鎖。
    fn pull_file(&mut self, dav: &WebDav, file: SyncFile, path: &Path) -> AppResult<Option<bool>> {
        let Some(pulled) = engine::pull(dav, file, path)? else {
            self.sync_log(&format!("pull {} remote absent", file.remote_name()));
            return Ok(None);
        };
        self.sync_log(&format!(
            "pull {} {} version={}",
            file.remote_name(),
            if pulled.overwritten {
                "downloaded"
            } else {
                "identical"
            },
            version_label(pulled.record.version.as_deref()),
        ));
        if pulled.overwritten {
            self.sync_pulled = true;
        }
        self.sync.set_record(file, pulled.record)?;
        Ok(Some(pulled.overwritten))
    }

    /// 下載型同步的收尾：覆寫過本機就重新鎖定，否則恢復任務服務寫入。
    ///
    /// **錯誤路徑同樣處理**——這正是修復的核心：`engine::pull` 覆寫本機後若後續
    /// 步驟失敗，記憶體內容已與磁碟不一致，不重新鎖定就會被舊內容反過來覆寫。
    /// 重新鎖定會丟棄任務金鑰，無需（也不該）恢復寫入；`paused` 由下次解鎖的
    /// `TaskStore::init` 重設。
    ///
    /// 回傳是否重新鎖定：呼叫端據此決定要不要保留「請重新解鎖」的訊息。
    fn settle_sync(&mut self, outcome: AppResult<()>, paused: bool) -> AppResult<bool> {
        let pulled = std::mem::take(&mut self.sync_pulled);
        if pulled {
            self.relock_after_pull();
        } else if paused {
            self.tasks.resume();
        }
        outcome.map(|()| pulled)
    }

    /// 自動同步（背景）：僅在「本機變更、遠端未變」時上傳。
    ///
    /// 其餘情況（無變更、遠端也變了、遠端較新）一律不動：自動模式絕不覆蓋
    /// 遠端，也不在本機狀態可能因此變舊時下載——需要下載或解決衝突時，留給
    /// 使用者在設定中按「立即同步」。背景失敗只留提示，不當成操作失敗。
    pub(super) fn sync_auto(&mut self) -> AppResult<()> {
        self.sync_log("auto start");
        if !self.sync.config().is_some_and(|config| config.auto_sync) {
            self.sync_log("auto skipped: auto_sync disabled");
            return Ok(());
        }
        if let Err(err) = self.run_auto_upload() {
            self.sync_log(&format!("auto failed: {err}"));
            self.emit(Event::Warning(format!("自动同步失败：{err}")));
        }
        Ok(())
    }

    /// 執行自動上傳（無變更時不動作）。
    ///
    /// 自動模式只上傳、從不下載，因此不需暫停任務服務。
    fn run_auto_upload(&mut self) -> AppResult<()> {
        let config = self.require_sync_config()?;
        let dav = self.webdav_for(&config);
        let mut uploaded = 0_u32;
        let mut conflicts: Vec<&'static str> = Vec::new();
        for (file, path) in self.sync_local.clone() {
            let record = self.sync.record(file).clone();
            let evaluation = engine::evaluate(&dav, file, &path, &record)?;
            self.log_evaluation("auto", file, &record, &evaluation);
            if evaluation.plan != Plan::Push {
                if evaluation.plan == Plan::Conflict {
                    conflicts.push(file.remote_name());
                }
                continue;
            }
            let precondition = evaluation.precondition(record.etag.as_deref());
            match engine::push(&dav, file, &path, precondition) {
                Ok(new) => {
                    self.sync_log(&format!(
                        "auto {} push ok version={}",
                        file.remote_name(),
                        version_label(new.version.as_deref()),
                    ));
                    self.sync.set_record(file, new)?;
                    uploaded += 1;
                }
                // 自動模式絕不覆蓋遠端：檢查後遠端被改動時改報衝突。
                Err(AppError::WebDavConflict) => {
                    self.sync_log(&format!("auto {} push conflict", file.remote_name()));
                    conflicts.push(file.remote_name());
                }
                Err(err) => return Err(err),
            }
        }
        if uploaded > 0 {
            self.emit(Event::SyncDone {
                summary: format!("已自动上传 {uploaded} 个文件"),
            });
        }
        // 衝突不能靜默：使用者以為自動同步會把變更送出去，實際上它永遠不會
        // 覆蓋雲端，必須由人選擇保留哪一邊。放在完成訊息之後，讓它留在畫面上。
        //
        // 同一組未解決的衝突只提示一次：自動同步會被每個任務事件觸發，重複
        // 提示只會洗版；集合改變（新增檔案或已解決）時才再回報。
        conflicts.sort_unstable();
        conflicts.dedup();
        if !conflicts.is_empty() && conflicts != self.reported_sync_conflicts {
            self.emit(Event::SyncConflict {
                message: format!(
                    "自动同步未上传：以下文件在本机与云端都被修改：{}（请在坚果云同步设置中选择上传本机或下载云端）",
                    conflicts.join("、")
                ),
            });
        }
        self.reported_sync_conflicts = conflicts;
        Ok(())
    }

    /// 以本機覆蓋遠端（強制；用於解決衝突）。
    pub(super) fn sync_push(&mut self) -> AppResult<()> {
        self.sync_log("force-push start");
        // 使用者主動解決衝突：下一次自動同步重新提示新的衝突集合。
        self.reported_sync_conflicts.clear();
        let config = self.require_sync_config()?;
        let dav = self.webdav_for(&config);
        let mut uploaded = 0_u32;
        for (file, path) in self.sync_local.clone() {
            if !path.is_file() {
                continue;
            }
            // 強制上傳：使用者主動要求以本機覆蓋遠端，故不帶條件請求。
            let new = engine::push(&dav, file, &path, Precondition::Any)?;
            self.sync_log(&format!(
                "force-push {} ok version={}",
                file.remote_name(),
                version_label(new.version.as_deref()),
            ));
            self.sync.set_record(file, new)?;
            uploaded += 1;
        }
        self.emit(Event::SyncDone {
            summary: format!("已上传 {uploaded} 个文件"),
        });
        Ok(())
    }

    /// 以遠端覆蓋本機（強制；用於解決衝突）。
    pub(super) fn sync_pull(&mut self) -> AppResult<()> {
        self.sync_log("force-pull start");
        // 使用者主動解決衝突：下一次自動同步重新提示新的衝突集合。
        self.reported_sync_conflicts.clear();
        let config = self.require_sync_config()?;
        let dav = self.webdav_for(&config);
        // 強制下載可能覆寫本機檔案（內容相同時不會）：先暫停任務服務寫入。
        self.pause_tasks_for_sync()?;
        let outcome = self.run_pull(&dav);
        self.settle_sync(outcome, true).map(|_| ())
    }

    /// 逐檔以遠端覆寫本機並回報下載數。
    fn run_pull(&mut self, dav: &WebDav) -> AppResult<()> {
        let mut downloaded = 0_u32;
        for (file, path) in self.sync_local.clone() {
            if self.pull_file(dav, file, &path)?.is_some() {
                downloaded += 1;
            }
        }
        self.emit(Event::SyncDone {
            summary: format!("已下载 {downloaded} 个文件"),
        });
        Ok(())
    }

    /// 下載已覆寫本機檔案：丟棄金鑰與會話，請介面回到解鎖畫面重新輸入口令。
    ///
    /// 記憶體中的憑證與任務清單仍是下載**前**的版本。不重建工作階段的話：
    ///
    /// - 任務服務的 `save()` 會用記憶體中的舊清單覆寫剛下載的 `tasks.vault`，
    ///   而緊接著的自動同步又會把舊清單上傳回雲端——兩邊的資料都被舊的蓋掉；
    /// - 憑證仍會沿用舊帳號，直到使用者自行重啟程式。
    ///
    /// 這裡把會話與任務／同步金鑰一併丟棄（任務內容仍在記憶體，但重新解鎖時
    /// `TaskStore::init` 會以磁碟上的新檔案完整覆寫）。重新解鎖同時是對下載
    /// 內容的驗證：口令不符或檔案不是本程式的容器都會當場回報，而不是安靜地
    /// 沿用舊狀態。
    fn relock_after_pull(&mut self) {
        // 重新解鎖後是新的會話：衝突提示要能重新出現。
        self.reported_sync_conflicts.clear();
        self.reset_session_for_unlock();
        // 憑證檔本身也剛被雲端內容取代：記憶體中的憑證必須一併丟棄，否則它會
        // 反過來覆寫下載結果（見 `set_sync_config` 對「下載後重新解鎖」的說明）。
        // `discard_pending_vault` 共用同一段清理時刻意保留憑證，因此這一行留在這裡。
        self.credentials = None;
        self.emit(Event::SyncRelocked);
    }

    /// 儲存連線設定：先測試連線，通過才保存（「測試連線通過才啟用」）。
    pub(super) fn set_sync_config(&mut self, mut config: SyncConfig) -> AppResult<()> {
        config::validate(&config)?;
        self.webdav_for(&config).check()?;
        // 編輯既有設定時沿用目前的自動同步偏好，避免被重設為關閉。
        if let Some(existing) = self.sync.config() {
            config.auto_sync = existing.auto_sync;
        }
        self.sync.set_config(config)?;
        // 換了目標（或重新設定）：舊的衝突提示不再代表現況。
        self.reported_sync_conflicts.clear();
        self.emit_sync_state();
        Ok(())
    }

    /// 切換自動同步。
    pub(super) fn set_sync_auto(&mut self, enabled: bool) -> AppResult<()> {
        self.sync.set_auto_sync(enabled)?;
        self.sync_log(&format!("set auto_sync={enabled}"));
        self.emit_sync_state();
        Ok(())
    }

    /// 清除同步設定與記錄（連同診斷日誌）。
    pub(super) fn clear_sync_config(&mut self) -> AppResult<()> {
        self.sync.clear()?;
        sync_debug::clear(self.sync.path());
        self.reported_sync_conflicts.clear();
        self.emit_sync_state();
        Ok(())
    }

    /// 回報同步結果或衝突。
    ///
    /// `relocked` 為真代表剛下載完、畫面已切回解鎖：此時只有衝突值得再覆蓋
    /// 底欄訊息，否則「請重新輸入加密口令」必須留著。
    fn finish_sync(&mut self, outcome: &SyncOutcome, relocked: bool) {
        if !outcome.conflicts.is_empty() {
            self.emit(Event::SyncConflict {
                message: format!(
                    "以下文件在本机与云端都被修改，未自动覆盖：{}（请在设置中选择上传或下载）",
                    outcome.conflicts.join("、")
                ),
            });
        } else if !relocked {
            self.emit(Event::SyncDone {
                summary: format!(
                    "同步完成（上传 {}，下载 {}）",
                    outcome.uploaded, outcome.downloaded
                ),
            });
        }
    }
}

/// 一次智慧同步的結果。
#[derive(Default)]
struct SyncOutcome {
    uploaded: u32,
    downloaded: u32,
    conflicts: Vec<&'static str>,
}

/// 受同步檔案對應的 AAD 前綴（與各自的存儲一致；驗證下載內容時使用）。
fn aad_prefix(file: SyncFile) -> &'static str {
    match file {
        SyncFile::Credentials => crate::credentials::vault::AAD_PREFIX,
        SyncFile::Tasks => crate::task::tasks::store::AAD_PREFIX,
    }
}

/// 診斷：同步記錄各欄位是否有值（只輸出有／無，不輸出值本身）。
fn record_summary(record: &FileRecord) -> String {
    format!(
        "version:{} etag:{} modified:{} hash:{}",
        usize::from(record.version.is_some()),
        usize::from(record.etag.is_some()),
        usize::from(record.last_modified.is_some()),
        usize::from(record.hash.is_some()),
    )
}

/// 診斷：版本識別只保留前 16 個字元（`ETag` 可能很長，且通常只需前綴即可比對）。
fn version_label(version: Option<&str>) -> String {
    let Some(value) = version else {
        return "-".to_owned();
    };
    let mut label: String = value.chars().take(16).collect();
    if value.chars().count() > 16 {
        label.push('…');
    }
    label
}

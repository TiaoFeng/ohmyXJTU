//! 私有檔案的讀寫：限制權限為 0600，並以「同目錄暫存檔 + rename」保證原子性。

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::error::{AppError, AppResult};

/// 讀取檔案內容。
pub fn read_private(path: &Path) -> AppResult<Vec<u8>> {
    Ok(fs::read(path)?)
}

/// 建立私有目錄（權限 0700）；目錄已存在時不變更其權限。
///
/// 目錄權限與檔案權限分開處理：檔案寫入會收緊為 0600（見
/// [`ensure_private`]），目錄則只在「由本程式建立」時設定 0700——已存在的
/// 目錄可能是使用者自己的安排，不由程式擅自修改。
///
/// 只設定**最終**目錄：上層目錄（例如 `~/.local/share`）不屬於本程式，不該
/// 被一併收緊。
pub fn create_private_dir(dir: &Path) -> AppResult<()> {
    if dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// 已寫好但尚未覆蓋目標的暫存檔（見 [`stage_private`]）。
pub struct StagedWrite {
    tmp: NamedTempFile,
    target: PathBuf,
}

/// 原子地覆寫檔案，並將權限限制為僅擁有者可讀寫。
///
/// 內容先寫入同目錄的暫存檔，`fsync` 後再 rename 覆蓋目標，
/// 因此寫入過程中失敗時，原有檔案內容不會被破壞。
///
/// 目標目錄不存在時一併建立為 0700（見 [`create_private_dir`]）：任何呼叫端
/// 都不會因為忘了先建目錄而留下權限過寬的目錄。
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> AppResult<()> {
    stage_private(path, bytes)?.commit()
}

/// 同步覆寫前保留的備份路徑：在完整檔名後附加 `.bak`。
///
/// 例如 `credentials.vault` → `credentials.vault.bak`。備份不會被同步：
/// 遠端檔名固定，`backup_path` 只用於本機。
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

/// 在覆寫 `path` 前保留上一份內容為 `path.bak`。
///
/// 已有備份時不再改寫：連續多次下載都拿到解不開的內容時，最早（通常仍
/// 可用）的版本不會被後來失敗的內容蓋掉。目標不存在時不建立備份。
///
/// 備份寫入失敗（磁碟已滿、權限不足、`.bak` 被目錄佔用等）時回錯，呼叫端
/// 必須放棄本次覆寫——保留原檔比完成同步更重要。回傳實際的備份路徑。
pub fn backup_private(path: &Path) -> AppResult<Option<PathBuf>> {
    let backup = backup_path(path);
    if backup.is_file() {
        return Ok(Some(backup));
    }
    let bytes = match read_private(path) {
        Ok(bytes) => bytes,
        Err(AppError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    write_private_atomic(&backup, &bytes)?;
    Ok(Some(backup))
}

/// 刪除 [`backup_private`] 建立的備份；備份不存在時視為成功。
///
/// 供解鎖成功後清理：目前檔案已證明能解開，不再需要上一份備份。
pub fn remove_backup(path: &Path) -> AppResult<()> {
    match fs::remove_file(backup_path(path)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::Io(err)),
    }
}

/// 階段一：把內容寫入目標同目錄的暫存檔並 `fsync`，但**不**覆蓋目標。
///
/// 供「多個檔案要一起更新」的呼叫端使用：先把所有目標 stage 成功，再逐一
/// [`StagedWrite::commit`]。磁碟已滿、權限等寫入失敗都集中在此階段，此時所有
/// 目標檔案都還維持原狀；落盤只剩同目錄 `rename` 這一段。
pub fn stage_private(path: &Path, bytes: &[u8]) -> AppResult<StagedWrite> {
    let dir = parent_dir(path)?;
    create_private_dir(dir)?;

    let mut tmp = NamedTempFile::new_in(dir)?;
    restrict_permissions(tmp.path())?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Ok(StagedWrite {
        tmp,
        target: path.to_owned(),
    })
}

impl StagedWrite {
    /// 階段二：`rename` 覆蓋目標、收緊權限，並盡力同步目錄項。
    ///
    /// `rename` 的結果要在中繼資料落盤後才保證可見；部分平台不支援對目錄開啟
    /// 檔案（例如 Windows），同步目錄失敗一律忽略。
    pub fn commit(self) -> AppResult<()> {
        let dir = parent_dir(&self.target)?.to_owned();
        let target = self.target;
        self.tmp
            .persist(&target)
            .map_err(|err| AppError::Io(err.error))?;
        restrict_permissions(&target)?;
        if let Ok(dir) = fs::File::open(dir) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

/// 確保檔案權限僅擁有者可讀寫。
///
/// 回傳 `true` 代表原本權限過寬、已收緊為 0600（呼叫端可據此提示使用者）；
/// `false` 代表本來就合乎要求，或平台不支援（非 Unix 一律為 `false`）。
pub fn ensure_private(path: &Path) -> AppResult<bool> {
    #[cfg(unix)]
    {
        if is_private(path)? {
            return Ok(false);
        }
        restrict_permissions(path)?;
        Ok(true)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(false)
    }
}

/// 將檔案權限收緊為 0600（僅 Unix 有效）。
pub fn restrict_permissions(path: &Path) -> AppResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 判斷檔案是否僅擁有者可讀寫。
#[cfg(unix)]
pub fn is_private(path: &Path) -> AppResult<bool> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(path)?.permissions().mode();
    Ok(mode & 0o077 == 0)
}

fn parent_dir(path: &Path) -> AppResult<&Path> {
    path.parent()
        .ok_or_else(|| AppError::config(format!("路径缺少父目录：{}", path.display())))
}

#[cfg(test)]
#[path = "tests/secure_file_test.rs"]
mod secure_file_test;

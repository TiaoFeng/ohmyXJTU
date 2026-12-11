//! 作業彙總。
//!
//! 規則（提交狀態以學生本人的有效提交為準）：
//!
//! - 有分數：標記「已评分」——評分是比提交更終態的資訊，優先於提交狀態（不論
//!   有沒有學生提交記錄：可能是線下交給老師、教師代為記分，或補交後才評分）。
//! - 沒有分數、學生提交數大於 0：補交（伺服器標記，或提交時間晚於截止）標
//!   「已补交」，否則「已完成」。
//! - 沒有分數、學生提交數為 0 且已過截止時間：補交窗口開着標「可补交」，
//!   否則「逾期」。
//! - 沒有分數、學生提交數為 0 且尚在期限內（或無截止時間）：標記「待提交」。
//! - 提交狀態無法確認且沒有分數：標記「待核实」，不得誤判為已提交或未提交。
//!
//! 線上測驗與作業共用同一份清單模型，但判定另有一套規則（見 [`judge_exam`]）：
//! 已交卷一律「已完成」（次數是否用盡由尾欄的 `3/3` 呈現，分數只放詳情），
//! 未交卷則依時間與開關狀態分為「未开放」「待作答」「逾期」；已交次數讀不到時
//! 同樣標「待核实」。
//!
//! 「未完成」＝待提交＋未开放＋可补交＋逾期。清單依分組（未完成 → 已完成 →
//! 待核實）與截止時間排序：同組內較早截止者在前、無截止時間者在最後，同鍵值
//! 再按課程、標題、活動 ID 穩定排序。

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone as _};

use crate::sites::lms::ActivityContent;
use crate::tone::Tone;

/// 校園時區（中國標準時間，UTC+8）相對 UTC 的偏移秒數。
pub(crate) const CAMPUS_UTC_OFFSET_SECS: i32 = 8 * 3600;

/// 作業狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeworkState {
    /// 尚未提交且未逾期（測驗為「待作答」）。
    Pending,
    /// 線上測驗尚未到開始時間。
    Upcoming,
    /// 已過截止，但補交窗口仍開着（仍可補交）。
    LateOpen,
    /// 尚未提交且已過截止時間（無法補交或無法確認）。
    Overdue,
    /// 已補交（逾期後提交）。
    LateSubmitted,
    /// 已有有效提交（不等同已評分）。
    Completed,
    /// 已有分數（不論是否有學生提交記錄；不一定已公布）。
    Graded,
    /// 無法確認提交狀態。
    Unknown,
}

impl HomeworkState {
    /// 簡體中文標籤。
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "待提交",
            Self::Upcoming => "未开放",
            Self::LateOpen => "可补交",
            Self::Overdue => "逾期",
            Self::LateSubmitted => "已补交",
            Self::Completed => "已完成",
            Self::Graded => "已评分",
            Self::Unknown => "待核实",
        }
    }

    /// 狀態語意色。
    pub fn tone(self) -> Tone {
        match self {
            Self::Pending | Self::Upcoming => Tone::Accent,
            Self::LateOpen => Tone::Warning,
            Self::Overdue => Tone::Danger,
            Self::LateSubmitted | Self::Completed | Self::Graded => Tone::Success,
            Self::Unknown => Tone::Warning,
        }
    }

    /// 所屬分組。
    pub fn group(self) -> HomeworkGroup {
        match self {
            Self::Pending | Self::Upcoming | Self::LateOpen | Self::Overdue => {
                HomeworkGroup::Unfinished
            }
            Self::LateSubmitted | Self::Completed | Self::Graded => HomeworkGroup::Completed,
            Self::Unknown => HomeworkGroup::Unknown,
        }
    }
}

/// 作業分組。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HomeworkGroup {
    /// 未完成（待提交與逾期）。
    Unfinished,
    /// 已完成（存在有效提交）。
    Completed,
    /// 待核實（無法確認提交狀態）。
    Unknown,
}

impl HomeworkGroup {
    /// 全部分組（顯示順序）。
    pub const ALL: [Self; 3] = [Self::Unfinished, Self::Completed, Self::Unknown];

    /// 簡體中文標籤。
    pub fn label(self) -> &'static str {
        match self {
            Self::Unfinished => "未完成",
            Self::Completed => "已完成",
            Self::Unknown => "待核实",
        }
    }

    /// 下一個分組（循環）。
    pub fn next(self) -> Self {
        match self {
            Self::Unfinished => Self::Completed,
            Self::Completed => Self::Unknown,
            Self::Unknown => Self::Unfinished,
        }
    }

    /// 上一個分組（循環）。
    pub fn previous(self) -> Self {
        match self {
            Self::Unfinished => Self::Unknown,
            Self::Completed => Self::Unfinished,
            Self::Unknown => Self::Completed,
        }
    }
}

/// 補交窗口的狀態（來源為補交記錄；未查詢時為 [`Self::NotApplicable`]）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MakeUpStatus {
    /// 未查詢，或沒有補交安排。
    #[default]
    NotApplicable,
    /// 補交窗口開着。
    Open,
    /// 補交窗口已關閉。
    Closed,
}

/// 線上測驗的補充事實（由站點層組裝）。
///
/// 與作業共用 [`HomeworkItem`] 的清單、分組與排序；測驗獨有的「還能不能作答」
/// 與限時等資訊集中在這裡。分數與最近交卷時間仍放在
/// [`SubmissionDetails::score`]／[`SubmissionDetails::latest_at`]，避免同一件事
/// 有兩個來源。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExamDetails {
    /// 開始時間（原始字串）。
    pub start_time: Option<String>,
    /// 已交次數；`None` 代表無法確認。
    pub attempts_used: Option<u32>,
    /// 允許的交卷次數；`None` 代表無法確認。
    pub attempts_max: Option<u32>,
    /// 伺服器標記是否已開始；`None` 代表缺少欄位（改以開始時間判斷）。
    pub is_started: Option<bool>,
    /// 伺服器標記是否已關閉。
    pub is_closed: Option<bool>,
    /// 是否已發布。
    pub published: Option<bool>,
    /// 限時（分鐘）。
    pub limit_minutes: Option<u64>,
    /// 分數是否已公布；`None` 代表無法確認。
    pub score_announced: Option<bool>,
}

impl ExamDetails {
    /// 剩餘作答次數：已交與上限都已知時才有值（下限為 0）。
    pub fn attempts_left(&self) -> Option<u32> {
        let used = self.attempts_used?;
        let max = self.attempts_max?;
        Some(max.saturating_sub(used))
    }

    /// 次數標籤（`1/3`）；讀不到的一側以 `?` 表示。
    pub fn attempts_label(&self) -> String {
        let used = self
            .attempts_used
            .map_or_else(|| "?".to_owned(), |value| value.to_string());
        let max = self
            .attempts_max
            .map_or_else(|| "?".to_owned(), |value| value.to_string());
        format!("{used}/{max}")
    }
}

/// 提交與評分的補充事實（由站點層組裝）。
///
/// 與 [`HomeworkInput::submission_count`] 分開：提交數決定「有沒有交」，這裡的
/// 事實決定「是不是補交」「有沒有分數」「還能不能補交」。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubmissionDetails {
    /// 最新學生提交的時間（原始字串）。
    pub latest_at: Option<String>,
    /// 是否有學生本人的有效提交（區分「已评分」是來自提交還是教師記分）。
    pub student_submitted: bool,
    /// 該提交是否為補交；`None` 代表無法確認。
    pub is_make_up: Option<bool>,
    /// 分數；`Some` 代表已評分。
    pub score: Option<f64>,
    /// 補交窗口狀態。
    pub make_up: MakeUpStatus,
    /// 補交截止時間（窗口開着時才有意義）。
    pub make_up_deadline: Option<String>,
    /// 線上測驗的補充事實；`Some` 代表這一項是測驗。
    ///
    /// 放在這裡而不是 [`HomeworkItem`] 的獨立欄位，是為了讓作業與測驗共用同一份
    /// 清單模型：有沒有測驗事實本身就是「這是作業還是測驗」的判據（見
    /// [`HomeworkItem::kind`]）。
    pub exam: Option<ExamDetails>,
}

/// 彙總輸入（由站點層組裝）。
#[derive(Debug, Clone, Default)]
pub struct HomeworkInput {
    /// 課程識別碼。
    pub course_id: String,
    /// 課程名稱。
    pub course_name: String,
    /// 活動識別碼。
    pub activity_id: String,
    /// 作業標題。
    pub title: String,
    /// 截止時間（原始字串）。
    pub end_time: Option<String>,
    /// 作業說明與附件（正文＋附件）；`None` 代表沒有可顯示的內容。
    pub description: Option<ActivityContent>,
    /// 是否以小組為單位提交；`None` 代表無法確認（詳情缺少該欄位）。
    pub submit_by_group: Option<bool>,
    /// 提交記錄數；`None` 代表無法確認。
    pub submission_count: Option<usize>,
    /// 提交與評分的補充事實。
    pub details: SubmissionDetails,
    /// 無法確認提交狀態時的原因（顯示於「待核实」項目）。
    pub note: Option<String>,
}

/// 任務頁項目的來源類型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HomeworkKind {
    /// 思源學堂作業。
    #[default]
    Homework,
    /// 思源學堂線上測驗。
    Exam,
}

impl HomeworkKind {
    /// 對應的活動類型（供說明區塊挑選標題文案）。
    pub fn activity_kind(self) -> crate::sites::lms::ActivityKind {
        match self {
            Self::Homework => crate::sites::lms::ActivityKind::Homework,
            Self::Exam => crate::sites::lms::ActivityKind::Exam,
        }
    }
}

/// 彙總輸出。
#[derive(Debug, Clone, PartialEq)]
pub struct HomeworkItem {
    /// 課程識別碼。
    pub course_id: String,
    /// 課程名稱。
    pub course_name: String,
    /// 活動識別碼。
    pub activity_id: String,
    /// 作業標題。
    pub title: String,
    /// 截止時間（原始字串）。
    pub end_time: Option<String>,
    /// 作業說明與附件（正文＋附件）；`None` 代表沒有可顯示的內容。
    pub description: Option<ActivityContent>,
    /// 是否以小組為單位提交；`None` 代表無法確認（詳情缺少該欄位）。
    pub submit_by_group: Option<bool>,
    /// 提交與評分的補充事實。
    pub details: SubmissionDetails,
    /// 判定狀態。
    pub state: HomeworkState,
    /// 無法確認提交狀態時的原因（顯示於「待核实」項目）。
    pub note: Option<String>,
}

impl HomeworkItem {
    /// 來源類型（有測驗事實即為測驗）。
    pub fn kind(&self) -> HomeworkKind {
        if self.details.exam.is_some() {
            HomeworkKind::Exam
        } else {
            HomeworkKind::Homework
        }
    }

    /// 列表與詳情顯示的狀態標籤。
    ///
    /// 測驗尚未開始作答時用「待作答」，與作業的「待提交」區分；其餘沿用
    /// [`HomeworkState::label`]。
    pub fn state_label(&self) -> &'static str {
        match (self.state, self.kind()) {
            (HomeworkState::Pending, HomeworkKind::Exam) => "待作答",
            _ => self.state.label(),
        }
    }

    /// 關鍵字是否符合（作業標題或課程名稱，不分大小寫）。
    pub fn matches(&self, keyword: &str) -> bool {
        let keyword = keyword.trim().to_lowercase();
        if keyword.is_empty() {
            return true;
        }
        self.title.to_lowercase().contains(&keyword)
            || self.course_name.to_lowercase().contains(&keyword)
    }
}

/// 判定單一線上測驗的狀態。
///
/// 規則（已交次數是唯一判據，次數讀不到時一律「待核实」）：
///
/// - 已交過至少一次：不論次數是否用盡都算「已完成」——用盡與否由列表尾欄的
///   `3/3` 呈現，不再另立狀態。
/// - 零次、已過截止或被教師關閉：「逾期」。
/// - 零次、尚未到開始時間（或未發布）：「未开放」。
/// - 零次、已開始且仍在期限內：「待作答」。
///
/// 測驗刻意不沿用「有分數即已评分」：測驗是自動判分，若以分數覆蓋狀態，
/// 「已交卷」這件事就永遠看不到。
pub fn judge_exam(
    exam: &ExamDetails,
    end_time: Option<&str>,
    now: DateTime<FixedOffset>,
) -> HomeworkState {
    let Some(attempts) = exam.attempts_used else {
        return HomeworkState::Unknown;
    };
    if attempts > 0 {
        return HomeworkState::Completed;
    }
    let past_deadline = parse_time(end_time).is_some_and(|deadline| deadline < now);
    if exam.is_closed == Some(true) || past_deadline {
        return HomeworkState::Overdue;
    }
    let started = exam
        .is_started
        .unwrap_or_else(|| match parse_time(exam.start_time.as_deref()) {
            Some(start) => start <= now,
            None => true,
        });
    if started && exam.published != Some(false) {
        HomeworkState::Pending
    } else {
        HomeworkState::Upcoming
    }
}

/// 判定單一作業的狀態。
pub fn judge(
    submission_count: Option<usize>,
    end_time: Option<&str>,
    details: &SubmissionDetails,
    now: DateTime<FixedOffset>,
) -> HomeworkState {
    let deadline = parse_time(end_time);
    let past_deadline = deadline.is_some_and(|deadline| deadline < now);

    // 評分是比提交更終態的資訊：有分數時一律標「已评分」，不論提交記錄是否存在
    //（教師可能代為記分，或補交後才評分）。
    if details.score.is_some() {
        return HomeworkState::Graded;
    }
    match submission_count {
        None => HomeworkState::Unknown,
        Some(0) => {
            if past_deadline {
                match details.make_up {
                    MakeUpStatus::Open => HomeworkState::LateOpen,
                    _ => HomeworkState::Overdue,
                }
            } else {
                HomeworkState::Pending
            }
        }
        Some(_) => {
            if submitted_late(details, deadline) {
                HomeworkState::LateSubmitted
            } else {
                HomeworkState::Completed
            }
        }
    }
}

/// 學生提交是否為補交：伺服器標記優先（截止時間可能被延期），缺失時比較時間。
fn submitted_late(details: &SubmissionDetails, deadline: Option<DateTime<FixedOffset>>) -> bool {
    match details.is_make_up {
        Some(flag) => flag,
        None => match (parse_time(details.latest_at.as_deref()), deadline) {
            (Some(submitted), Some(deadline)) => submitted > deadline,
            _ => false,
        },
    }
}

/// 彙總作業：依分組與截止時間穩定排序（無截止時間者排在同組最後）。
pub fn aggregate(items: &[HomeworkInput], now: DateTime<FixedOffset>) -> Vec<HomeworkItem> {
    let mut result: Vec<HomeworkItem> = items
        .iter()
        .map(|input| HomeworkItem {
            course_id: input.course_id.clone(),
            course_name: input.course_name.clone(),
            activity_id: input.activity_id.clone(),
            title: input.title.clone(),
            end_time: input.end_time.clone(),
            description: input.description.clone(),
            submit_by_group: input.submit_by_group,
            details: input.details.clone(),
            state: match input.details.exam.as_ref() {
                Some(exam) => judge_exam(exam, input.end_time.as_deref(), now),
                None => judge(
                    input.submission_count,
                    input.end_time.as_deref(),
                    &input.details,
                    now,
                ),
            },
            note: input.note.clone(),
        })
        .collect();

    result.sort_by(|left, right| sort_key(left).cmp(&sort_key(right)));
    result
}

/// 排序鍵：（分組、有無截止時間、截止時間、課程、標題、活動 ID）。
fn sort_key(item: &HomeworkItem) -> (HomeworkGroup, u8, i64, &str, &str, &str) {
    let (flag, timestamp) = match parse_time(item.end_time.as_deref()) {
        Some(time) => (0_u8, time.timestamp()),
        None => (1_u8, 0),
    };
    (
        item.state.group(),
        flag,
        timestamp,
        &item.course_name,
        &item.title,
        &item.activity_id,
    )
}

/// 解析思源學堂的時間字串。
///
/// 支援帶時區的 RFC3339、`YYYY-MM-DD HH:MM[:SS]`、`YYYY-MM-DDTHH:MM[:SS]`、
/// 只給日期的 `YYYY-MM-DD`（視為當日結束）以及未帶時區但含小數秒的形態
/// （`…:59.000`）。
/// 回傳的瞬間一律以校園時區（中國標準時間，+08:00）表示：帶時區者（如 API 的
/// UTC `Z`／`+00:00`）先換算，未帶時區者視為 +08:00。排序與逾期判定使用絕對
/// 瞬間（`timestamp()`／比較），不受顯示時區影響。
///
/// 格式涵蓋範圍刻意與 [`crate::domain::todo::parse_deadline_input`] 對齊：截止
/// 時間解析失敗會讓作業被當成「沒有截止時間」（不標逾期、排到最後），是不可見
/// 的錯誤結論，因此寧可多接受幾種寫法。解析失敗仍回 `None`。
pub fn parse_time(value: Option<&str>) -> Option<DateTime<FixedOffset>> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    let offset = FixedOffset::east_opt(CAMPUS_UTC_OFFSET_SECS)?;
    if let Ok(time) = DateTime::parse_from_rfc3339(value) {
        return Some(time.with_timezone(&offset));
    }

    for format in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(value, format) {
            return offset.from_local_datetime(&naive).single();
        }
    }
    // 只給日期時視為當日結束（與 [`crate::domain::todo::parse_deadline_input`]
    // 一致）。截止時間解析失敗會讓作業被當成「沒有截止時間」（不標逾期、排到
    // 最後），是不可見的錯誤結論，因此寧可多接受一種寫法。
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    offset
        .from_local_datetime(&date.and_hms_opt(23, 59, 59)?)
        .single()
}

#[cfg(test)]
#[path = "tests/homework_test.rs"]
mod homework_test;

//! 思源學堂的資料模型。
//!
//! 伺服器回傳的是 snake_case 欄位；列表項缺少必要欄位時由呼叫端跳過該項
//! （見 [`crate::sites::parse_lenient`]）。

use serde::Deserialize;

use super::super::{
    lenient_array, lenient_bool, optional_f64_lenient, optional_string_lenient,
    optional_string_or_number, optional_string_or_number_lenient, optional_u32_lenient,
    optional_u64_lenient, string_lenient, string_or_number,
};
use super::html;

/// 活動類型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivityKind {
    /// 作業。
    Homework,
    /// 教材。
    Material,
    /// 課程內容。
    Lesson,
    /// 直播。
    LectureLive,
    /// 線上測驗（`/api/courses/{id}/exams` 回傳的項目）。
    Exam,
    /// 其他或未知類型。
    #[default]
    Unknown,
}

impl ActivityKind {
    /// 由伺服器字串對應類型（去除前後空白、忽略大小寫）。
    pub fn from_server(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "homework" => Self::Homework,
            "material" => Self::Material,
            "lesson" => Self::Lesson,
            "lecture_live" => Self::LectureLive,
            "exam" => Self::Exam,
            _ => Self::Unknown,
        }
    }

    /// 簡體中文標籤。
    pub fn label(self) -> &'static str {
        match self {
            Self::Homework => "作业",
            Self::Material => "资料",
            Self::Lesson => "课程内容",
            Self::LectureLive => "直播",
            Self::Exam => "测验",
            Self::Unknown => "其他",
        }
    }
}

/// 學年。
#[derive(Debug, Clone, Deserialize)]
pub struct LmsAcademicYear {
    /// 識別碼。
    #[serde(default, deserialize_with = "optional_string_or_number")]
    pub id: Option<String>,
    /// 名稱，例如 `2026-2027`。
    #[serde(default)]
    pub name: Option<String>,
}

/// 學期。
#[derive(Debug, Clone, Deserialize)]
pub struct LmsSemester {
    /// 識別碼。
    #[serde(default, deserialize_with = "optional_string_or_number")]
    pub id: Option<String>,
    /// 學期代碼，形如 `2026-1`（起始學年-學期序）；課程與考勤學期的配對依賴此欄位。
    #[serde(default)]
    pub code: Option<String>,
    /// 名稱。
    #[serde(default)]
    pub name: Option<String>,
    /// 顯示名稱。
    #[serde(default)]
    pub real_name: Option<String>,
}

/// 授課教師。
#[derive(Debug, Clone, Deserialize)]
pub struct LmsInstructor {
    /// 識別碼。
    #[serde(default, deserialize_with = "optional_string_or_number")]
    pub id: Option<String>,
    /// 姓名。
    #[serde(default)]
    pub name: Option<String>,
}

/// 課程。
#[derive(Debug, Clone, Deserialize)]
pub struct LmsCourse {
    /// 課程識別碼。
    #[serde(deserialize_with = "string_or_number")]
    pub id: String,
    /// 課程名稱。
    pub name: String,
    /// 課程代碼。
    #[serde(default)]
    pub course_code: Option<String>,
    /// 授課教師。
    #[serde(default)]
    pub instructors: Vec<LmsInstructor>,
    /// 所屬學期。
    #[serde(default)]
    pub semester: Option<LmsSemester>,
    /// 所屬學年。
    #[serde(default)]
    pub academic_year: Option<LmsAcademicYear>,
}

impl LmsCourse {
    /// 授課教師姓名（以「、」串接）。
    pub fn instructor_names(&self) -> String {
        let names: Vec<&str> = self
            .instructors
            .iter()
            .filter_map(|instructor| instructor.name.as_deref())
            .collect();
        names.join("、")
    }

    /// 學期顯示名稱。
    pub fn semester_label(&self) -> String {
        let year = self
            .academic_year
            .as_ref()
            .and_then(|year| year.name.clone());
        let semester = self
            .semester
            .as_ref()
            .and_then(|semester| semester.real_name.clone().or_else(|| semester.name.clone()));
        match (year, semester) {
            (Some(year), Some(semester)) => format!("{year} {semester}"),
            (Some(year), None) => year,
            (None, Some(semester)) => semester,
            (None, None) => String::new(),
        }
    }
}

/// 活動詳情正文欄位的形態。
///
/// 用來分辨「沒有這個欄位」（這項活動本來就沒有正文，屬正常）與「欄位存在、卻
/// 因型別不符而讀不出來」（本程式對回應結構的假設與實際不符，必須讓使用者看見）。
enum BodyField<'a> {
    /// 欄位存在且是可用（去除空白後非空）的字串。
    Text(&'a str),
    /// 欄位不存在，或是空字串／`null`：視為沒有這段內容。
    Empty,
    /// 欄位存在但不是字串（數字、物件、陣列…）。
    Unreadable,
}

/// 正文來源欄位存在、卻讀不出內容時的原因（介面顯示於說明區塊）。
///
/// 這三則是**診斷**訊息：只在「確實看到來源欄位、但型別與預期不符」時出現，
/// 代表本程式的欄位假設與實際回應不一致；正常情況（這項活動沒有正文）不會顯示。
/// 只描述原因本身，措辭由介面統一組裝（見 `views::content::push_description`）。
pub const BODY_NOT_OBJECT_NOTE: &str = "正文来源字段（data）不是对象";
/// 見 [`BODY_NOT_OBJECT_NOTE`]。
pub const BODY_FIELD_TYPE_NOTE: &str = "正文来源字段（data.description／content）类型不符";
/// 見 [`BODY_NOT_OBJECT_NOTE`]。
pub const TOP_LEVEL_BODY_NOTE: &str = "正文在回应顶层（description），本版未读取";

/// 活動附件（老師上傳的檔案）。
///
/// 只保留終端顯示所需的欄位：附件內容勢必得在瀏覽器下載（TUI 不做檔案落地），
/// 因此識別碼、下載與預覽網址都不解析——參考實作的下載網址還是自行用識別碼拼接
/// 出來的，不在回應裡。伺服器欄位是活動詳情回應的頂層 `uploads` 陣列。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LmsUpload {
    /// 檔名；缺欄位或型別異常時為 `None`。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub name: Option<String>,
    /// 位元組數；缺欄位或型別異常時為 `None`。
    #[serde(default, deserialize_with = "optional_u64_lenient")]
    pub size: Option<u64>,
}

impl LmsUpload {
    /// 顯示用檔名：伺服器沒給名稱（或只有空白）時以「未命名附件」代替，
    /// 不讓附件因沒有檔名而從清單消失。
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("未命名附件")
    }

    /// 顯示用大小（`512 B`、`24 KB`、`1.2 MB`）；伺服器沒給大小時回 `None`。
    pub fn size_label(&self) -> Option<String> {
        /// 進位門檻（二進位單位，與參考實作一致）。
        const KB: u64 = 1024;
        const MB: u64 = 1024 * 1024;
        let size = self.size?;
        Some(if size < KB {
            format!("{size} B")
        } else if size < MB {
            format!("{} KB", size / KB)
        } else {
            format!("{:.1} MB", size as f64 / MB as f64)
        })
    }
}

/// 活動詳情可顯示的內容：說明正文、附件，或讀不到正文的原因。
///
/// 純文字不足以呈現整份正文：作業說明可能就是一張圖片、含有 `href` 目標的連結，
/// 或題目整個放在附件裡。因此除了正文，還回報 `has_media`／`has_links` 與
/// `attachments`，讓介面能標註並列出「要看完整內容得開網頁」的部分。
///
/// 反過來，「來源欄位存在卻讀不出正文」也不能與「沒有說明」混為一談：前者是
/// 本程式的欄位假設與實際回應不符，記在 [`Self::issue`] 讓介面顯示出來。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityContent {
    /// 純文字內容（沒有可見文字時為 `None`）。
    pub text: Option<String>,
    /// 是否含圖片、影片等無法以文字呈現的元素。
    pub has_media: bool,
    /// 是否含指向實際目標的連結（`href` 不會出現在純文字裡）。
    pub has_links: bool,
    /// 附件（老師上傳的檔案）；沒有一律為空 vec。
    pub attachments: Vec<LmsUpload>,
    /// 正文來源存在、卻讀不出內容時的原因（此時其餘欄位皆為空）。
    ///
    /// 純診斷用途：正常情況為 `None`。有值時代表本程式對回應結構的假設與實際
    /// 不符（見 [`BODY_NOT_OBJECT_NOTE`] 等常數），介面會顯示原因而不是看起來
    /// 「這項活動沒有說明」。
    pub issue: Option<&'static str>,
}

impl ActivityContent {
    /// 由 HTML 轉換結果組出內容（附件另外填入，見 [`LmsActivity::body`]）。
    fn from_text(extract: html::TextExtract) -> Self {
        Self {
            text: extract.text,
            has_media: extract.has_media,
            has_links: extract.has_links,
            attachments: Vec::new(),
            issue: None,
        }
    }

    /// 有沒有任何可顯示的內容（正文、圖片、連結、附件或讀取失敗的原因）。
    pub fn is_empty(&self) -> bool {
        self.text.is_none()
            && !self.has_media
            && !self.has_links
            && self.attachments.is_empty()
            && self.issue.is_none()
    }
}

/// 活動（作業、資料、課程內容…）。
///
/// 除了 `id`（本程式據以查詳情與提交記錄，讀不出來就無法處理該項），其餘欄位
/// 一律寬容讀取：清單與詳情都是**整項**解析，任何一個欄位型別異常都會讓整筆
/// 作業從任務頁消失（清單）或讓該課程的作業全部退回「待核实」（詳情）。伺服器
/// 對這些欄位的型別並不穩定（布林出現過 `0`／`"true"`，文字出現過數字），
/// 型別異常時只應損失該欄位。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LmsActivity {
    /// 活動識別碼。
    #[serde(deserialize_with = "string_or_number")]
    pub id: String,
    /// 所屬課程識別碼。
    #[serde(default, deserialize_with = "optional_string_or_number_lenient")]
    pub course_id: Option<String>,
    /// 活動類型字串（`type`）；讀不出來時為空字串（視為未知類型）。
    #[serde(rename = "type", default, deserialize_with = "string_lenient")]
    pub kind: String,
    /// 標題。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub title: Option<String>,
    /// 開始時間。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub start_time: Option<String>,
    /// 截止時間。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub end_time: Option<String>,
    /// 是否以小組為單位提交；型別異常時視同缺少（保持「待核实」，不猜成個人）。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub submit_by_group: Option<bool>,
    /// 小組識別碼（小組作業時使用）。
    #[serde(default, deserialize_with = "optional_string_or_number_lenient")]
    pub group_id: Option<String>,
    /// 活動正文區塊（`data`；只有詳情回應提供，列表項目為 `None`）。
    ///
    /// 作業與資料的說明放在 `data.description`，頁面型活動（課程簡介、教學進度…）
    /// 的正文放在 `data.content`；兩者都是 HTML。
    ///
    /// 刻意保留原始 JSON 而不直接反序列化：伺服器對此欄位的型別並不穩定（物件、
    /// 字串、數字都出現過），保留原始值才能在讀不出正文時分辨「沒有這個欄位」
    ///（這項活動本來就沒有正文）與「欄位存在但型別不符」（見 [`Self::body`]）。
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    /// 回應頂層的 `description`。
    ///
    /// 本版只讀 `data` 之下的正文；保留此欄位純為診斷——若實際回應把正文放在
    /// 頂層（本功能最初的解析目標），介面會提示「未讀取」，而不是靜默地看起來
    /// 「這項活動沒有說明」。
    #[serde(
        default,
        rename = "description",
        deserialize_with = "optional_string_lenient"
    )]
    pub top_level_description: Option<String>,
    /// 附件（老師上傳的檔案）。
    ///
    /// 只出現在活動詳情回應的頂層 `uploads`（不在 `data` 底下），列表項目不含
    /// 此欄位；參考實作同樣從頂層取用。
    #[serde(default, deserialize_with = "lenient_array")]
    pub uploads: Vec<LmsUpload>,
    /// 伺服器記錄的提交次數（接受數字與可解析的數字字串）。
    ///
    /// **僅供診斷統計，不得用來判定提交狀態**：實測會少算（補交與教師記分的
    /// 提交都不計入，明明列表有記錄卻回 0）。提交狀態一律以提交列表為準。
    #[serde(default, deserialize_with = "optional_u64_lenient")]
    pub user_submit_count: Option<u64>,
    /// 是否已發布。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub published: Option<bool>,
    /// 測驗已交次數（清單回應的 `exam_submissions`；內容是提交識別碼陣列，長度即次數）。
    ///
    /// 只有測驗才有此欄位；`Some(0)` 是「確實還沒交」，`None` 是「無法確認」，
    /// 兩者不可混為一談（見 [`Self::attempts_used`]）。
    #[serde(default, deserialize_with = "exam_attempts")]
    pub exam_submissions: Option<u32>,
    /// 測驗已交次數（詳情回應的 `submitted_times`）。
    #[serde(default, deserialize_with = "optional_u32_lenient")]
    pub submitted_times: Option<u32>,
    /// 測驗允許的交卷次數（`submit_times`）。
    #[serde(default, deserialize_with = "optional_u32_lenient")]
    pub submit_times: Option<u32>,
    /// 測驗是否已開始。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_started: Option<bool>,
    /// 測驗是否已（被教師）關閉。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_closed: Option<bool>,
    /// 測驗限時（分鐘）。
    #[serde(default, deserialize_with = "optional_u64_lenient")]
    pub limit_time: Option<u64>,
    /// 測驗分數是否已公布。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_announce_score_time_passed: Option<bool>,
    /// 測驗是否為練習模式。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_practice_mode: Option<bool>,
}

impl LmsActivity {
    /// 活動類型。
    pub fn kind(&self) -> ActivityKind {
        ActivityKind::from_server(&self.kind)
    }

    /// 測驗已交次數。
    ///
    /// 清單回應只給 `exam_submissions`（提交識別碼陣列），詳情回應只給
    /// `submitted_times`（數字）；兩者都缺時回 `None`，代表無法確認，呼叫端
    /// 必須維持「待核实」而不是當成零次。
    pub fn attempts_used(&self) -> Option<u32> {
        self.exam_submissions.or(self.submitted_times)
    }

    /// 測驗允許的交卷次數（`submit_times`）。
    pub fn attempts_max(&self) -> Option<u32> {
        self.submit_times
    }

    /// 標題（缺欄位時以型別代替）。
    pub fn display_title(&self) -> String {
        self.title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| self.kind().label().to_owned())
    }

    /// 讀取正文區塊中指定欄位的形態。
    ///
    /// `data` 不是物件時 `Value::get` 一律回 `None`，因此這種情形在這裡看起來
    /// 與「欄位不存在」相同——分辨兩者是 [`Self::body_issue`] 的職責。
    fn body_field(&self, key: &str) -> BodyField<'_> {
        let Some(value) = self.data.as_ref().and_then(|data| data.get(key)) else {
            return BodyField::Empty;
        };
        match value {
            serde_json::Value::String(text) if !text.trim().is_empty() => BodyField::Text(text),
            serde_json::Value::String(_) | serde_json::Value::Null => BodyField::Empty,
            _ => BodyField::Unreadable,
        }
    }

    /// 可顯示的正文 HTML：`data.description` 優先，空白時改用 `data.content`。
    ///
    /// 兩處都試一次是參考實作的做法：頁面型活動的 `description` 實測為空字串，
    /// 正文只在 `content`。
    pub fn body_html(&self) -> Option<&str> {
        ["description", "content"]
            .into_iter()
            .find_map(|key| match self.body_field(key) {
                BodyField::Text(html) => Some(html),
                BodyField::Empty | BodyField::Unreadable => None,
            })
    }

    /// 活動的可顯示內容（正文＋附件，或讀不到正文的原因）。
    ///
    /// 正文取自 `data`、附件取自頂層 `uploads`（都只有詳情回應才有）。讀不到
    /// 正文時 `issue` 帶著原因，讓「欄位假設與實際回應不符」變成看得見的提示；
    /// 這種情形下附件仍會照常列出，因此原因不因附件有無而省略。
    pub fn body(&self) -> Option<ActivityContent> {
        // 沒有正文時仍可能有附件，因此兩者分開取再合併。
        let mut content = self
            .body_html()
            .map(html::convert)
            .map(ActivityContent::from_text)
            .unwrap_or_default();
        content.attachments.clone_from(&self.uploads);
        content.issue = self.body_issue();
        (!content.is_empty()).then_some(content)
    }

    /// 正文來源存在、卻讀不出內容時的原因；正常情況為 `None`。
    ///
    /// 只在「看得到來源欄位、卻拿不到正文」時回報，因此不會讓每項沒有說明的活動
    /// 都出現提示：
    /// - 已取得正文：其他欄位的型別問題不影響顯示，不提示。
    /// - `data` 不存在：這項活動本來就沒有正文；但頂層 `description` 若真有內容，
    ///   代表本版讀錯了欄位（見 [`TOP_LEVEL_BODY_NOTE`]）。
    /// - `data` 存在但不是物件：型別假設與實際不符（見 [`BODY_NOT_OBJECT_NOTE`]）。
    /// - `data` 是物件、但 `description`／`content` 存在且不是字串：內容被丟棄
    ///   （見 [`BODY_FIELD_TYPE_NOTE`]）。
    fn body_issue(&self) -> Option<&'static str> {
        if self.body_html().is_some() {
            return None;
        }
        let Some(data) = self.data.as_ref() else {
            return self
                .top_level_description
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
                .then_some(TOP_LEVEL_BODY_NOTE);
        };
        if !data.is_object() {
            return Some(BODY_NOT_OBJECT_NOTE);
        }
        ["description", "content"]
            .into_iter()
            .any(|key| matches!(self.body_field(key), BodyField::Unreadable))
            .then_some(BODY_FIELD_TYPE_NOTE)
    }
}

/// 一筆提交記錄。
///
/// 所有欄位都採寬容讀取：提交記錄的**筆數**決定作業是「已完成」還是「未提交」，
/// 因此任何欄位讀不出來時只損失該欄位，不可讓整筆記錄被跳過（參考實作對這些
/// 欄位同樣以 `safeString`／`safeInt` 讀取，讀不到就給預設值）。
///
/// 判定提交狀態請用 [`Self::is_student_submission`]（教師代記錄的提交不算），
/// 判定是否已評分請看 [`Self::final_score`]。
#[derive(Debug, Clone, Deserialize)]
pub struct LmsSubmission {
    /// 提交識別碼；讀不出來時為 `None`（本程式不以此欄位判斷任何事）。
    #[serde(default, deserialize_with = "optional_string_or_number_lenient")]
    pub id: Option<String>,
    /// 提交時間。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub submitted_at: Option<String>,
    /// 建立時間。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub created_at: Option<String>,
    /// 是否為最新版本（寬容解析：布林、`0`/`1` 或字串）。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_latest_version: Option<bool>,
    /// 伺服器狀態碼（型別未定，保留原始值供後續脫敏樣本核實）。
    #[serde(default)]
    pub status: Option<serde_json::Value>,
    /// 是否為重新提交。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_resubmitted: Option<bool>,
    /// 是否為重做。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_redo: Option<bool>,
    /// 是否允許撤回（僅代表「可以」撤回，不代表已撤回）。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub can_retract: Option<bool>,
    /// 分數。
    #[serde(default)]
    pub score: Option<serde_json::Value>,
    /// 最終分數（教師評定）。
    ///
    /// 樣本中教師給的分數只出現在此欄位（`score` 為 `null`），因此「已評分」
    /// 的判定必須看它，而不是只看 [`Self::score`]。
    #[serde(default, deserialize_with = "optional_f64_lenient")]
    pub final_score: Option<f64>,
    /// 是否為補交。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_make_up: Option<bool>,
    /// 是否為草稿（草稿不是有效提交）。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_draft: Option<bool>,
    /// 是否由教師代為記錄提交／評分。
    ///
    /// 教師記分時建立的記錄不屬於「學生本人提交」：樣本中這種記錄的
    /// `marked_submitted` 為 `false`、沒有學生附件，只有 `final_score`。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub submit_by_instructor: Option<bool>,
    /// 學生端是否已標記提交（樣本中教師記錄為 `false`）。
    ///
    /// 供診斷／後備判據，目前不參與判定（學生提交的判據是
    /// [`Self::is_student_submission`] 的 `submit_by_instructor`）。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub marked_submitted: Option<bool>,
    /// 批註。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub comment: Option<String>,
}

impl LmsSubmission {
    /// 顯示用的提交時間。
    pub fn timestamp(&self) -> Option<&str> {
        self.submitted_at
            .as_deref()
            .or(self.created_at.as_deref())
            .filter(|value| !value.trim().is_empty())
    }

    /// 是否計入有效提交（排除非最新版本與草稿）。
    ///
    /// 「有效提交」的單一判據：作業清單的「已完成」與詳情頁的計數都必須
    /// 使用它。`is_latest_version` 缺失時無法證明是舊版本，仍計入（介面
    /// 另以「未知」標示）；`is_draft` 缺失時同理。草稿不是提交，`Some(true)`
    /// 時排除。
    pub fn is_effective(&self) -> bool {
        self.is_latest_version != Some(false) && self.is_draft != Some(true)
    }

    /// 是否為學生本人的有效提交。
    ///
    /// 教師代為記錄提交／評分時建立的記錄（`submit_by_instructor`）不算：
    /// 樣本中它沒有學生附件、`marked_submitted` 為 `false`，只有分數。把它
    /// 算成「已提交」會讓「未繳但有分數」的情形失去可區分的資訊。
    pub fn is_student_submission(&self) -> bool {
        self.is_effective() && self.submit_by_instructor != Some(true)
    }

    /// 顯示用的分數：優先教師評定的 [`Self::final_score`]，其次舊的 `score`。
    ///
    /// 伺服器對分數的型別並不統一（`90`、`"90"`、`90.5`、`null`），舊欄位的
    /// 字串值要去掉引號才看得懂。
    pub fn display_score(&self) -> Option<String> {
        if let Some(score) = self.final_score {
            return Some(score.to_string());
        }
        match self.score.as_ref()? {
            serde_json::Value::Null => None,
            serde_json::Value::String(text) => {
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_owned())
            }
            other => Some(other.to_string()),
        }
    }

    /// 數值化的分數（供是否已評分的判斷；顯示請用 [`Self::display_score`]）。
    fn numeric_score(&self) -> Option<f64> {
        self.final_score.or_else(|| match self.score.as_ref()? {
            serde_json::Value::Number(number) => number.as_f64(),
            serde_json::Value::String(text) => text.trim().parse().ok(),
            _ => None,
        })
    }
}

/// 提交記錄列表。
#[derive(Debug, Clone, Deserialize)]
pub struct LmsSubmissionList {
    /// 提交記錄。
    #[serde(default)]
    pub list: Vec<LmsSubmission>,
    /// 解析失敗而被跳過的記錄數（[`crate::sites::parse_lenient`] 的契約）。
    ///
    /// 不是伺服器欄位，而是解析結果的一部分：由查詢端在逐項解析後填入，
    /// 用於區分「真的沒有提交」與「有記錄但讀不出來」。
    #[serde(default)]
    pub skipped: usize,
}

impl LmsSubmissionList {
    /// 提交記錄數（不含被跳過的記錄）。
    pub fn count(&self) -> usize {
        self.list.len()
    }

    /// 學生本人的有效提交數。
    ///
    /// 判據為 [`LmsSubmission::is_student_submission`]（單一定義）；介面顯示必須
    /// 與此保持一致。被跳過的記錄不計入，因此有跳過時這個數字可能偏低——
    /// 需要「能否確認」的判斷請用 [`Self::confirmed_student_count`]。
    pub fn student_count(&self) -> usize {
        self.list
            .iter()
            .filter(|submission| submission.is_student_submission())
            .count()
    }

    /// 最新的學生有效提交（依提交時間；沒有時間者視為最舊）。
    ///
    /// 時間以原始字串比較：假設伺服器同一欄位的格式統一（樣本皆為 ISO 8601
    /// `Z`）。混用時區偏移時字典序不等於時間序，屆時再引入解析。
    pub fn latest_student(&self) -> Option<&LmsSubmission> {
        self.list
            .iter()
            .filter(|submission| submission.is_student_submission())
            .max_by(|left, right| left.timestamp().cmp(&right.timestamp()))
    }

    /// 最新一筆可讀的分數（取最新而非最大值：重新評分時舊的高分不該蓋過新分）。
    ///
    /// 時間比較的限制同 [`Self::latest_student`]。
    pub fn latest_score(&self) -> Option<f64> {
        self.list
            .iter()
            .filter(|submission| submission.is_effective() && submission.numeric_score().is_some())
            .max_by(|left, right| left.timestamp().cmp(&right.timestamp()))
            .and_then(LmsSubmission::numeric_score)
    }

    /// 可確認的學生有效提交數；`None` 代表無法確認（應顯示「待核实」）。
    ///
    /// 已有至少一筆學生提交時判定不受影響：多一筆讀不出來的記錄只會讓真實數字
    /// 更大，不會改變「已提交」。一筆學生提交都沒有、卻有記錄讀不出來時，讀不出來
    /// 的那筆可能才是有效提交，因此回 `None`——當成「零筆提交」會讓作業被誤判成
    /// 「未提交／逾期」（見 `domain::homework::judge` 的規則）。
    pub fn confirmed_student_count(&self) -> Option<usize> {
        let count = self.student_count();
        (count > 0 || self.skipped == 0).then_some(count)
    }

    /// 有記錄無法解析時的說明；沒有跳過任何記錄時為 `None`。
    ///
    /// 格式與 [`crate::sites::lms::submission_failure_note`] 一致（兩者都是
    /// 「無法確認提交狀態」的原因），供作業摘要與介面顯示。
    pub fn unreadable_note(&self) -> Option<String> {
        (self.skipped > 0)
            .then(|| format!("无法确认提交状态：有 {} 条提交记录无法解析", self.skipped))
    }
}

/// 補交記錄（`/api/homework/{id}/students/{uid}/make-up-record`）。
///
/// 回應為 `{"make_up_record": {...}}`；空物件代表沒有任何補交安排。這是網頁
/// 顯示「補繳」按鈕所用的同一個來源，因此「是否還能補交」以它為準，而不是
/// 活動詳情的 `need_make_up`（樣本中它在補交已關閉時仍為 `true`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct LmsMakeUpRecord {
    /// 是否已（補）提交（供診斷／後備，不參與判定）。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub has_submitted: Option<bool>,
    /// 補交窗口是否已關閉。
    #[serde(default, deserialize_with = "lenient_bool")]
    pub make_up_is_closed: Option<bool>,
    /// 補交截止時間。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub closed_time: Option<String>,
    /// 最後更新時間（供診斷，不參與判定）。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    pub last_updated_time: Option<String>,
}

/// 測驗成績摘要（`/api/exams/{id}/submissions`）。
///
/// 只取出顯示所需的分數與最近交卷時間：回應中的 `examinee_id`、`exam_id` 等
/// 身分欄位一律不解析、不保留。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LmsExamSummary {
    /// 測驗分數：教師評定的最終分數優先，其次為依 `score_rule` 匯總的分數。
    pub score: Option<f64>,
    /// 最近一次交卷時間（多為沒有時區的 ISO 字串，僅供顯示）。
    pub latest_submitted_at: Option<String>,
    /// 解析失敗而被跳過的答卷數（[`crate::sites::parse_lenient`] 的契約）。
    pub skipped: usize,
}

impl LmsExamSummary {
    /// 由 `/api/exams/{id}/submissions` 的回應組出摘要。
    ///
    /// 分數欄位的型別並不統一（數字、數字字串、`null`），一律以寬容規則讀取；
    /// 個別答卷解析失敗只影響「最近交卷時間」，不影響已讀到的分數。
    pub fn from_response(value: &serde_json::Value) -> Self {
        let score = ["exam_final_score", "exam_score"]
            .into_iter()
            .find_map(|key| value.get(key).and_then(number_from_value));
        let mut latest: Option<String> = None;
        let mut skipped = 0_usize;
        match value
            .get("submissions")
            .and_then(serde_json::Value::as_array)
        {
            Some(items) => {
                for item in items {
                    let parsed = serde_json::from_value::<LmsExamSubmission>(item.clone());
                    match parsed {
                        Ok(submission) => {
                            let at = submission.timestamp().map(str::to_owned);
                            if at.as_deref() > latest.as_deref() {
                                latest = at;
                            }
                        }
                        Err(_) => skipped += 1,
                    }
                }
            }
            None => skipped = 0,
        }
        Self {
            score,
            latest_submitted_at: latest,
            skipped,
        }
    }
}

/// 一筆測驗答卷（只保留時間，供摘要顯示）。
///
/// 與作業提交記錄分開定義：測驗答卷沒有附件、版本與補交概念，逐欄位比照作業的
/// [`LmsSubmission`] 只會帶來誤用。
#[derive(Debug, Clone, Deserialize)]
struct LmsExamSubmission {
    /// 交卷時間。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    submitted_at: Option<String>,
    /// 建立時間。
    #[serde(default, deserialize_with = "optional_string_lenient")]
    created_at: Option<String>,
}

impl LmsExamSubmission {
    /// 顯示用的交卷時間（交卷時間優先，其次建立時間）。
    fn timestamp(&self) -> Option<&str> {
        self.submitted_at
            .as_deref()
            .or(self.created_at.as_deref())
            .filter(|value| !value.trim().is_empty())
    }
}

/// JSON 數值（數字或可解析的數字字串）轉 `f64`。
fn number_from_value(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// 測驗已交次數：清單回應以提交識別碼陣列表示，陣列長度即次數。
///
/// `Some(0)`（空陣列）是「還沒交」，與缺欄位的 `None`（無法確認）不同。
fn exam_attempts<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Array(items)) => u32::try_from(items.len()).ok(),
        Some(serde_json::Value::Number(number)) => number
            .as_u64()
            .and_then(|number| u32::try_from(number).ok()),
        Some(serde_json::Value::String(text)) => text.trim().parse::<u32>().ok(),
        _ => None,
    })
}

//! 思源學堂客戶端。
//!
//! 端點對應參考實作 `ref/lms/lms.py`：課程清單為 `POST /api/my-courses`，
//! 課程活動為 `GET /api/courses/{id}/activities`，活動詳情為
//! `GET /api/activities/{id}`（作業會附帶提交記錄）。
//!
//! 線上測驗自成兩個端點：`GET /api/courses/{id}/exams`（清單，含已交次數）與
//! `GET /api/exams/{id}`（詳情），成績摘要另為
//! `GET /api/exams/{id}/submissions`。測驗與活動的欄位形態相近，因此清單一律
//! 解析成 [`LmsActivity`]，由 [`ActivityKind::Exam`] 區分類型。

mod html;
mod js_object;
pub mod models;

pub use models::{
    ActivityContent, ActivityKind, BODY_FIELD_TYPE_NOTE, BODY_NOT_OBJECT_NOTE, LmsActivity,
    LmsCourse, LmsExamSummary, LmsMakeUpRecord, LmsSubmission, LmsSubmissionList, LmsUpload,
    TOP_LEVEL_BODY_NOTE,
};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::http::{HttpRequest, HttpResponse};
use crate::session::{PostLogin, SessionManager, SiteAdapter, SiteKind, SiteLogin, SitePolicy};
use crate::sites::{ensure_authenticated, parse_json, parse_lenient};

/// 思源學堂網址。
pub const BASE_URL: &str = "https://lms.xjtu.edu.cn";
/// 站點入口。
pub const LOGIN_URL: &str = "https://lms.xjtu.edu.cn";

/// 存取策略：思源學堂為雲端服務，校外可直接連線，不必多繞一層 WebVPN。
pub const POLICY: SitePolicy = SitePolicy {
    login_url: LOGIN_URL,
    supports_webvpn: true,
    use_webvpn_when_off_campus: false,
};

/// 課程作業列表頁的前端網址（`o` 開啟作業用）。
///
/// 路由形態 `/course/<課程識別碼>/homework` 由外部維護中的開源工具核實
/// （其前端路由表為 `/course/<識別碼>/homework#/`）。這裡**刻意不帶 `#`
/// 片段**：同一工具的實測記錄指出，帶 hash 的啟動網址會讓 SPA 卡死，
/// 因此只使用不含 hash 的路徑。
///
/// 課程識別碼僅接受 URL 安全字元；無法安全拼接時回傳 `None`，由呼叫端
/// 決定替代目標。
pub fn course_homework_url(course_id: &str) -> Option<String> {
    let course_id = safe_identifier(course_id)?;
    Some(format!("{BASE_URL}/course/{course_id}/homework"))
}

/// 線上測驗的前端網址（`o` 開啟測驗用）。
///
/// 路由形態 `/course/<課程識別碼>/learning-activity#/exam/<測驗識別碼>` 由實際
/// 抓包核實（測驗詳情頁的位址列），與作業路徑刻意不帶 hash 的決定不同：這裡的
/// hash 是前端路由的一部分，拿掉反而進不到測驗頁。
///
/// 兩個識別碼僅接受 URL 安全字元；無法安全拼接時回傳 `None`。
pub fn course_exam_url(course_id: &str, exam_id: &str) -> Option<String> {
    let course_id = safe_identifier(course_id)?;
    let exam_id = safe_identifier(exam_id)?;
    Some(format!(
        "{BASE_URL}/course/{course_id}/learning-activity#/exam/{exam_id}"
    ))
}

/// 伺服器提供的識別碼是否可安全拼接進 API／前端路徑。
///
/// 只接受 URL 安全字元（ASCII 英數、`-`、`_`）：`?`、`#`、`/` 等字元會改變
/// 實際請求目標。主機固定為思源學堂，因此這是縱深防禦與一致性檢查。
fn safe_identifier(value: &str) -> Option<&str> {
    let value = value.trim();
    let safe = !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'));
    safe.then_some(value)
}

/// 檢查識別碼可安全拼接進路徑；失敗時回傳描述階段的協定錯誤（不含原值）。
fn checked_id<'a>(value: &'a str, what: &str) -> AppResult<&'a str> {
    safe_identifier(value).ok_or_else(|| AppError::protocol(what))
}

/// 取出回應中的清單欄位（缺欄位視為空清單、逐項寬容解析）。
///
/// 與 [`LmsApi::send_json_list`] 共用：批次抓取時請求與回應分開處理，
/// 解析必須能獨立於連線物件執行。
fn parse_json_list<T: DeserializeOwned>(
    response: &HttpResponse,
    what: &str,
    key: &str,
) -> AppResult<(Vec<T>, usize)> {
    let value: Value = parse_json(response, what)?;
    let items = value
        .get(key)
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    parse_lenient(items, what)
}

/// 站點擴充點。
#[derive(Debug, Default, Clone, Copy)]
pub struct LmsSite;

impl SiteAdapter for LmsSite {
    fn kind(&self) -> SiteKind {
        SiteKind::Lms
    }

    fn policy(&self) -> SitePolicy {
        POLICY
    }

    fn post_login(&self, context: &PostLogin<'_>) -> AppResult<SiteLogin> {
        let response = context.get(&format!("{BASE_URL}/user/index"))?;
        // 維護頁、被導回登入頁或 5xx 都不算登入成功：否則站點會被標記為已登入，
        // 後續查詢全部變成「待核实」，使用者卻只看到「登入成功」。
        ensure_authenticated(&response)?;
        Ok(SiteLogin {
            headers: Vec::new(),
            user_id: user_id_from_page(&response.text()),
        })
    }
}

/// 活動詳情與其提交記錄。
#[derive(Debug, Clone)]
pub struct ActivityDetail {
    /// 活動本身。
    pub activity: LmsActivity,
    /// 提交記錄；`None` 代表無法確認（顯示為「待核实」）。
    pub submissions: Option<LmsSubmissionList>,
    /// 無法取得提交記錄的原因（階段化；查詢成功或非作業時為 `None`）。
    pub note: Option<String>,
}

/// 作業提交摘要。
#[derive(Debug, Clone)]
pub struct SubmissionSummary {
    /// 是否以小組為單位提交（以活動詳情為準）；`None` 代表詳情缺少該欄位，
    /// 無法判定個人或小組。
    pub submit_by_group: Option<bool>,
    /// 學生本人的有效提交數；`None` 代表無法確認。
    pub count: Option<usize>,
    /// 最新學生提交的時間（原始字串）。
    pub latest_at: Option<String>,
    /// 該最新提交是否為補交；`None` 代表無法確認。
    pub is_make_up: Option<bool>,
    /// 分數；`Some` 代表已評分。
    pub score: Option<f64>,
    /// 補交窗口是否開着；`None` 代表未查詢或無法確認。
    pub make_up_open: Option<bool>,
    /// 補交截止時間（窗口開着時才有意義）。
    pub make_up_deadline: Option<String>,
    /// 無法確認的原因。
    pub note: Option<String>,
    /// 作業說明與附件（正文＋附件）；`None` 代表詳情沒有可顯示的內容。
    pub description: Option<ActivityContent>,
}

/// 活動詳情缺少 `submit_by_group` 時的說明。
///
/// 無法判定個人或小組時一律保持「待核实」且不發出提交查詢：猜測為個人作業
/// 可能把小組作業的提交記錄誤判為「已完成」（參考實作在詳情抽取時視此欄位
/// 為必填，缺失即整筆失敗，同樣不會靜默假設為個人）。
pub(crate) const MISSING_SUBMIT_BY_GROUP_NOTE: &str =
    "活动详情缺少提交单位字段（submit_by_group），无法确认提交状态";

/// 提交記錄回應中預期的欄位（任一存在即視為提交列表）。
///
/// 參考實作的 `extractSubmissionList` 同時讀 `list` 與 `uploads`，兩者都缺時
/// 代表這不是提交列表的回應（例如業務錯誤物件）；此時必須回報協定錯誤，
/// 而不是當成「零筆提交」——後者會讓作業顯示成「未提交／逾期」，違反
/// 「無法確認時標示待核实」的規則（見 `domain::homework::judge`）。
const SUBMISSION_LIST_KEYS: [&str; 2] = ["list", "uploads"];

/// 思源學堂 API。
pub struct LmsApi<'a> {
    session: &'a mut SessionManager,
}

impl<'a> LmsApi<'a> {
    /// 建立 API 物件。
    pub fn new(session: &'a mut SessionManager) -> Self {
        Self { session }
    }

    /// 送出請求並解析 JSON 回應（目標型別由呼叫端推斷）。
    fn send_json<T: DeserializeOwned>(&mut self, request: HttpRequest, what: &str) -> AppResult<T> {
        let response = self.session.send(SiteKind::Lms, request)?;
        parse_json(&response, what)
    }

    /// 送出請求並取出回應中的清單欄位（缺欄位視為空清單、逐項寬容解析）。
    fn send_json_list<T: DeserializeOwned>(
        &mut self,
        request: HttpRequest,
        what: &str,
        key: &str,
    ) -> AppResult<(Vec<T>, usize)> {
        let response = self.session.send(SiteKind::Lms, request)?;
        parse_json_list(&response, what, key)
    }

    /// 目前登入者的使用者 ID。
    ///
    /// 使用者資訊解析失敗時會記入站點狀態（負快取），避免逐項作業重複請求
    /// `/user/index`；重新登入或成功解析時自動清除。
    pub fn user_id(&mut self) -> AppResult<String> {
        if let Some(user_id) = self.session.site_user_id(SiteKind::Lms) {
            return Ok(user_id.to_owned());
        }
        if let Some(reason) = self.session.site_user_id_error(SiteKind::Lms) {
            return Err(AppError::protocol(reason.to_owned()));
        }

        let response = self.session.send(
            SiteKind::Lms,
            HttpRequest::get(format!("{BASE_URL}/user/index")),
        )?;
        match user_id_from_page(&response.text()) {
            Some(user_id) => {
                self.session
                    .set_site_user_id(SiteKind::Lms, user_id.clone());
                Ok(user_id)
            }
            None => {
                let reason = "思源学堂用户信息解析失败（/user/index 无法解析 globalData.user）";
                self.session
                    .set_site_user_id_error(SiteKind::Lms, reason.to_owned());
                Err(AppError::protocol(reason))
            }
        }
    }

    /// 我的課程（附帶被跳過的項目數）。
    pub fn my_courses(&mut self) -> AppResult<(Vec<LmsCourse>, usize)> {
        self.send_json_list(
            HttpRequest::post(format!("{BASE_URL}/api/my-courses")),
            "查询我的课程",
            "courses",
        )
    }

    /// 課程活動列表（附帶被跳過的項目數）。
    pub fn course_activities(&mut self, course_id: &str) -> AppResult<(Vec<LmsActivity>, usize)> {
        let request = Self::course_activities_request(course_id)?;
        let response = self.session.send(SiteKind::Lms, request)?;
        Self::parse_course_activities(&response)
    }

    /// 課程活動列表的請求（供批次抓取使用）。
    pub fn course_activities_request(course_id: &str) -> AppResult<HttpRequest> {
        let course_id = checked_id(course_id, "课程识别码不符合预期格式")?;
        Ok(HttpRequest::get(format!(
            "{BASE_URL}/api/courses/{course_id}/activities"
        )))
    }

    /// 解析課程活動列表的回應。
    pub fn parse_course_activities(
        response: &HttpResponse,
    ) -> AppResult<(Vec<LmsActivity>, usize)> {
        parse_json_list(response, "查询课程活动", "activities")
    }

    /// 課程測驗列表（附帶被跳過的項目數）。
    ///
    /// 測驗與活動是兩個端點，但回傳項目的欄位形態相近：這裡一律解析成
    /// [`LmsActivity`]，交由呼叫端依 [`ActivityKind::Exam`] 處理。
    pub fn course_exams(&mut self, course_id: &str) -> AppResult<(Vec<LmsActivity>, usize)> {
        let request = Self::course_exams_request(course_id)?;
        let response = self.session.send(SiteKind::Lms, request)?;
        Self::parse_course_exams(&response)
    }

    /// 課程測驗列表的請求（供批次抓取使用）。
    pub fn course_exams_request(course_id: &str) -> AppResult<HttpRequest> {
        let course_id = checked_id(course_id, "课程识别码不符合预期格式")?;
        Ok(HttpRequest::get(format!(
            "{BASE_URL}/api/courses/{course_id}/exams"
        )))
    }

    /// 解析課程測驗列表的回應。
    pub fn parse_course_exams(response: &HttpResponse) -> AppResult<(Vec<LmsActivity>, usize)> {
        parse_json_list(response, "查询课程测验", "exams")
    }

    /// 測驗成績摘要（分數與最近交卷時間）。
    pub fn exam_summary(&mut self, exam_id: &str) -> AppResult<LmsExamSummary> {
        let request = Self::exam_summary_request(exam_id)?;
        let response = self.session.send(SiteKind::Lms, request)?;
        Self::parse_exam_summary(&response)
    }

    /// 測驗成績摘要的請求。
    pub fn exam_summary_request(exam_id: &str) -> AppResult<HttpRequest> {
        let exam_id = checked_id(exam_id, "测验识别码不符合预期格式")?;
        Ok(HttpRequest::get(format!(
            "{BASE_URL}/api/exams/{exam_id}/submissions"
        )))
    }

    /// 解析測驗成績摘要的回應。
    pub fn parse_exam_summary(response: &HttpResponse) -> AppResult<LmsExamSummary> {
        let value: Value = parse_json(response, "查询测验成绩")?;
        Ok(LmsExamSummary::from_response(&value))
    }

    /// 測驗詳情（`/api/exams/{id}`）。
    ///
    /// 回應是測驗清單項目的超集，同樣以 [`LmsActivity`] 表示；`submitted_times`
    /// 是詳情才有的已交次數。
    pub fn fetch_exam_detail(&mut self, exam_id: &str) -> AppResult<LmsActivity> {
        let request = Self::exam_detail_request(exam_id)?;
        let response = self.session.send(SiteKind::Lms, request)?;
        Self::parse_exam_detail(&response)
    }

    /// 測驗詳情的請求。
    pub fn exam_detail_request(exam_id: &str) -> AppResult<HttpRequest> {
        let exam_id = checked_id(exam_id, "测验识别码不符合预期格式")?;
        Ok(HttpRequest::get(format!("{BASE_URL}/api/exams/{exam_id}")))
    }

    /// 解析測驗詳情的回應。
    pub fn parse_exam_detail(response: &HttpResponse) -> AppResult<LmsActivity> {
        parse_json(response, "查询测验详情")
    }

    /// 以既有詳情組出活動詳情（作業會一併抓取提交記錄）。
    pub fn activity_from(&mut self, activity: LmsActivity) -> AppResult<ActivityDetail> {
        let mut note = None;
        let submissions = if activity.kind() == ActivityKind::Homework {
            // 詳情中的 submit_by_group 是權威的小組判定（簡要列表常缺少此欄位）；
            // 詳情也缺少時無法判定個人或小組，保持「待核实」且不發出提交查詢。
            match activity.submit_by_group {
                None => {
                    note = Some(MISSING_SUBMIT_BY_GROUP_NOTE.to_owned());
                    None
                }
                Some(submit_by_group) => {
                    match self.submissions(
                        &activity.id,
                        submit_by_group,
                        activity.group_id.as_deref(),
                    ) {
                        Ok(list) => Some(list),
                        // 登入態失效必須向上傳播，交由統一重登流程處理。
                        Err(err) if err.needs_relogin() => return Err(err),
                        // 其他錯誤保持「待核实」，不可誤判為未提交。
                        Err(err) => {
                            note = Some(submission_failure_note(&err));
                            None
                        }
                    }
                }
            }
        } else {
            None
        };

        Ok(ActivityDetail {
            activity,
            submissions,
            note,
        })
    }

    /// 以既有詳情計算作業提交摘要。
    ///
    /// **一律查詢提交列表**：詳情的 `user_submit_count` 實測會少算（樣本中補交
    /// 與教師記分的記錄都不計入，明明列表有記錄卻回 0），不能再用來宣告「零筆
    /// 提交」；補交標記與分數也只有列表才有。
    ///
    /// `check_make_up` 為真（已過截止、沒有學生提交、也還沒有分數）時，另查
    /// 補交記錄：這是網頁顯示「補繳」按鈕所用的同一來源。查詢失敗只損失補交
    /// 提示，不影響已確認的提交狀態。
    ///
    /// 詳情缺少 `submit_by_group` 時無法判定個人或小組，一律回報「待核实」
    /// 且不發出任何提交查詢（含不查 `/user/index`）。說明欄位與提交狀態同源
    /// （同一次詳情請求），因此所有分支都一併帶上。
    pub fn submission_summary_for(
        &mut self,
        detail: &LmsActivity,
        check_make_up: bool,
    ) -> AppResult<SubmissionSummary> {
        let description = detail.body();

        let Some(submit_by_group) = detail.submit_by_group else {
            return Ok(SubmissionSummary {
                submit_by_group: None,
                count: None,
                latest_at: None,
                is_make_up: None,
                score: None,
                make_up_open: None,
                make_up_deadline: None,
                note: Some(MISSING_SUBMIT_BY_GROUP_NOTE.to_owned()),
                description,
            });
        };

        match self.submissions(&detail.id, submit_by_group, detail.group_id.as_deref()) {
            Ok(list) => {
                // 有記錄讀不出來且沒有任何已確認的學生提交時回報「待核实」：
                // 那些記錄可能才是這次提交（見 `confirmed_student_count`）。
                let count = list.confirmed_student_count();
                let note = if count.is_none() {
                    list.unreadable_note()
                } else {
                    None
                };
                let latest = list.latest_student();
                let latest_at =
                    latest.and_then(|submission| submission.timestamp().map(str::to_owned));
                let is_make_up = latest.and_then(|submission| submission.is_make_up);
                let score = list.latest_score();
                let (make_up_open, make_up_deadline) =
                    if check_make_up && count == Some(0) && score.is_none() {
                        match self.make_up_record(&detail.id) {
                            Ok(record) => (
                                record.make_up_is_closed.map(|closed| !closed),
                                record.closed_time,
                            ),
                            // 登入態失效必須向上傳播，交由統一重登流程處理。
                            Err(err) if err.needs_relogin() => return Err(err),
                            // 次要查詢失敗不影響已確認的提交狀態：只損失補交提示。
                            Err(_) => (None, None),
                        }
                    } else {
                        (None, None)
                    };
                Ok(SubmissionSummary {
                    submit_by_group: Some(submit_by_group),
                    count,
                    latest_at,
                    is_make_up,
                    score,
                    make_up_open,
                    make_up_deadline,
                    note,
                    description,
                })
            }
            // 登入態失效必須向上傳播，交由統一重登流程處理。
            Err(err) if err.needs_relogin() => Err(err),
            // 其他錯誤保持「待核实」，並保留階段化原因。
            Err(err) => Ok(SubmissionSummary {
                submit_by_group: Some(submit_by_group),
                count: None,
                latest_at: None,
                is_make_up: None,
                score: None,
                make_up_open: None,
                make_up_deadline: None,
                note: Some(submission_failure_note(&err)),
                description,
            }),
        }
    }

    /// 課程內容（lesson／直播）的播放器網址。
    ///
    /// 由伺服器回傳（附帶存取 token），不自行拼接前端路徑；
    /// 來源為參考實作的 `_get_lesson_player_url`。
    pub fn lesson_player_url(&mut self, activity_id: &str) -> AppResult<String> {
        let activity_id = checked_id(activity_id, "活动识别码不符合预期格式")?;
        let value: Value = self.send_json(
            HttpRequest::get(format!(
                "{BASE_URL}/api/lessons/{activity_id}/player-url?from_page=course"
            )),
            "查询播放地址",
        )?;
        value
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| !url.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| AppError::protocol("播放器接口未返回网址"))
    }

    /// 取得活動詳情（不含提交記錄）；供需要自行快取的呼叫端使用。
    pub fn fetch_activity_detail(&mut self, activity_id: &str) -> AppResult<LmsActivity> {
        let request = Self::activity_detail_request(activity_id)?;
        let response = self.session.send(SiteKind::Lms, request)?;
        Self::parse_activity_detail(&response)
    }

    /// 活動詳情的請求（供批次抓取使用）。
    pub fn activity_detail_request(activity_id: &str) -> AppResult<HttpRequest> {
        let activity_id = checked_id(activity_id, "活动识别码不符合预期格式")?;
        Ok(HttpRequest::get(format!(
            "{BASE_URL}/api/activities/{activity_id}"
        )))
    }

    /// 解析活動詳情的回應。
    pub fn parse_activity_detail(response: &HttpResponse) -> AppResult<LmsActivity> {
        parse_json(response, "查询活动详情")
    }

    /// 查詢個人或小組的提交記錄。
    pub fn submissions(
        &mut self,
        activity_id: &str,
        submit_by_group: bool,
        group_id: Option<&str>,
    ) -> AppResult<LmsSubmissionList> {
        let activity_id = checked_id(activity_id, "活动识别码不符合预期格式")?;
        let url = if submit_by_group {
            let group_id = group_id
                .and_then(|value| safe_identifier(value))
                .ok_or_else(|| AppError::protocol("小组作业缺少有效 group_id，无法查询提交记录"))?;
            format!("{BASE_URL}/api/activities/{activity_id}/groups/{group_id}/submission_list")
        } else {
            let user_id = self.user_id()?;
            let user_id = checked_id(&user_id, "思源学堂用户识别码不符合预期格式")?;
            format!("{BASE_URL}/api/activities/{activity_id}/students/{user_id}/submission_list")
        };

        let value: Value = self.send_json(HttpRequest::get(url), "查询作业提交记录")?;
        if !SUBMISSION_LIST_KEYS
            .iter()
            .any(|key| value.get(key).is_some())
        {
            return Err(AppError::protocol(
                "提交记录响应缺少清单字段（list/uploads），无法确认提交状态",
            ));
        }
        // 欄位存在但不是陣列（或個別項目解析失敗）一律回報或跳過：見
        // `parse_lenient` 的契約。被跳過的項目數必須保留：全部讀不出來時
        // 代表「無法確認提交狀態」，而不是「零筆提交」。
        let list = value
            .get("list")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let (list, skipped) = parse_lenient::<LmsSubmission>(list, "查询作业提交记录")?;
        Ok(LmsSubmissionList { list, skipped })
    }

    /// 查詢補交記錄（與網頁「補繳」按鈕同一來源）。
    ///
    /// 空物件代表沒有任何補交安排，不是錯誤；因此外層缺少
    /// `make_up_record` 時回傳預設值。
    pub fn make_up_record(&mut self, activity_id: &str) -> AppResult<LmsMakeUpRecord> {
        let activity_id = checked_id(activity_id, "活动识别码不符合预期格式")?;
        let user_id = self.user_id()?;
        let user_id = checked_id(&user_id, "思源学堂用户识别码不符合预期格式")?;
        let value: Value = self.send_json(
            HttpRequest::get(format!(
                "{BASE_URL}/api/homework/{activity_id}/students/{user_id}/make-up-record"
            )),
            "查询补交记录",
        )?;
        Ok(value
            .get("make_up_record")
            .and_then(|record| serde_json::from_value(record.clone()).ok())
            .unwrap_or_default())
    }
}

/// 「待核实」項目的原因文案（階段化、脫敏；供作業頁彙總顯示）。
pub fn submission_failure_note(err: &AppError) -> String {
    format!("无法确认提交状态：{err}")
}

/// 從 `/user/index` 頁面的 `globalData.user` 取出使用者 ID。
///
/// 真實頁面的 `globalData` 是 JavaScript 物件語法（鍵名可不加引號、
/// 以 `None` 表示空值、允許尾逗號）：先以寬容解析器讀取整個 `globalData`，
/// 失敗時再按參考實作的語義（`dept` 為邊界）單獨擷取 `user` 子物件。
fn user_id_from_page(html: &str) -> Option<String> {
    if let Some(global) = js_object::find_named_value(html, "globalData")
        && let Some(user) = global.get("user")
        && let Some(user_id) = user_id_from_value(user)
    {
        return Some(user_id);
    }
    let user = js_object::parse_js_object(html, "user", "dept")?;
    user_id_from_value(&user)
}

/// `user` 子物件中的 `id`（數字或字串皆可；空字串視為無效）。
fn user_id_from_value(user: &Value) -> Option<String> {
    match user.get("id") {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

#[cfg(test)]
#[path = "tests/lms_test.rs"]
mod lms_test;

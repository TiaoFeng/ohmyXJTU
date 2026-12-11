//! 課程資料快取：思源學堂（`LmsCache`）與課表（`ScheduleCache`）。
//!
//! `LmsCache` 只負責儲存（記憶體、有效期五分鐘）；`impl Worker` 的 `lms_*`
//! 方法是快取的前門：有效期內直接重用，`force`（使用者按 `r`）一律略過快取
//! 重新查詢。帳號或訪問模式變更時由調度核心呼叫 `LmsCache::clear`。
//!
//! `ScheduleCache` 保存整學期課表（合併後的時段與學期資訊）：課表端點一次
//! 回傳整學期課程，本週只是客戶端過濾的結果，因此切換週次只需重查該週的
//! 考勤記錄。它沒有有效期——使用者按 `r` 或帳號／訪問模式變更時重建
//!（`Worker::load_schedule`）。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::NaiveDate;

use crate::domain::schedule::CourseSlot;
use crate::error::{AppError, AppResult};
use crate::http::HttpRequest;
use crate::session::SiteKind;
use crate::sites::lms::{LmsActivity, LmsApi, LmsCourse, LmsExamSummary, SubmissionSummary};

use super::Worker;
use super::timing::Phase;

/// 思源學堂課程／活動快取的有效時間。
const LMS_CACHE_TTL: Duration = Duration::from_secs(5 * 60);

/// 單門課程的活動查詢結果（活動清單＋被跳過的項目數）。
pub(super) type ActivitiesOutcome = AppResult<(Vec<LmsActivity>, usize)>;

/// 單門課程的測驗查詢結果（測驗清單＋被跳過的項目數）。
pub(super) type ExamsOutcome = AppResult<(Vec<LmsActivity>, usize)>;

/// 單項活動詳情的查詢結果。
pub(super) type DetailOutcome = AppResult<LmsActivity>;

/// 單項測驗成績摘要的查詢結果。
pub(super) type ExamSummaryOutcome = AppResult<LmsExamSummary>;

/// 課表快取：整學期課程（合併後）與學期資訊。
///
/// 保存整學期課程後，切換週次只需重查該週的考勤記錄；`force`（使用者按
/// `r`）或帳號／訪問模式變更時重建（`Worker::load_schedule`）。
#[derive(Clone)]
pub(super) struct ScheduleCache {
    /// 學期顯示標籤（例如 `2026-2027-1`）。
    pub(super) label: String,
    /// 學期開始日（週次計算的錨點）。
    pub(super) start: NaiveDate,
    /// 合併後的課程時段。
    pub(super) slots: Vec<CourseSlot>,
    /// 因週次格式問題被跳過的課程筆數。
    pub(super) skipped: usize,
    /// 課程聲明的最大週次。
    pub(super) max_week: Option<u32>,
}

/// 思源學堂課程／活動快取（記憶體、有效期五分鐘）。
#[derive(Default)]
pub(super) struct LmsCache {
    courses: Option<(Vec<LmsCourse>, usize, Instant)>,
    activities: HashMap<String, (Vec<LmsActivity>, usize, Instant)>,
    details: HashMap<String, (LmsActivity, Instant)>,
    /// 課程測驗清單（與活動分開存放：兩者是不同的端點）。
    exams: HashMap<String, (Vec<LmsActivity>, usize, Instant)>,
    /// 測驗詳情（`/api/exams/{id}`）。
    exam_details: HashMap<String, (LmsActivity, Instant)>,
    /// 測驗成績摘要（`/api/exams/{id}/submissions`）。
    exam_summaries: HashMap<String, (LmsExamSummary, Instant)>,
    /// 提交摘要與「是否已嘗試查過補交窗口」（不論成功或失敗）：後者避免重用
    /// 不完整的結果。
    summaries: HashMap<String, (SubmissionSummary, bool, Instant)>,
}

impl LmsCache {
    /// 清空快取（帳號或訪問模式變更時呼叫）。
    pub(super) fn clear(&mut self) {
        self.courses = None;
        self.activities.clear();
        self.details.clear();
        self.exams.clear();
        self.exam_details.clear();
        self.exam_summaries.clear();
        self.summaries.clear();
    }

    /// 取課程快取（有效期內且非強制刷新時）。
    fn courses(&self, force: bool) -> Option<(Vec<LmsCourse>, usize)> {
        if force {
            return None;
        }
        let (courses, skipped, at) = self.courses.as_ref()?;
        (at.elapsed() < LMS_CACHE_TTL).then(|| (courses.clone(), *skipped))
    }

    /// 寫入課程快取。
    fn store_courses(&mut self, courses: &[LmsCourse], skipped: usize) {
        self.courses = Some((courses.to_vec(), skipped, Instant::now()));
    }

    /// 取活動快取（有效期內且非強制刷新時）。
    fn activities(&self, course_id: &str, force: bool) -> Option<(Vec<LmsActivity>, usize)> {
        if force {
            return None;
        }
        let (activities, skipped, at) = self.activities.get(course_id)?;
        (at.elapsed() < LMS_CACHE_TTL).then(|| (activities.clone(), *skipped))
    }

    /// 寫入活動快取。
    fn store_activities(&mut self, course_id: &str, activities: &[LmsActivity], skipped: usize) {
        self.activities.insert(
            course_id.to_owned(),
            (activities.to_vec(), skipped, Instant::now()),
        );
    }

    /// 取活動詳情快取（有效期內且非強制刷新時）。
    fn detail(&self, activity_id: &str, force: bool) -> Option<LmsActivity> {
        if force {
            return None;
        }
        let (detail, at) = self.details.get(activity_id)?;
        (at.elapsed() < LMS_CACHE_TTL).then(|| detail.clone())
    }

    /// 寫入活動詳情快取。
    fn store_detail(&mut self, activity_id: &str, detail: &LmsActivity) {
        self.details
            .insert(activity_id.to_owned(), (detail.clone(), Instant::now()));
    }

    /// 取課程測驗快取（有效期內且非強制刷新時）。
    fn exams(&self, course_id: &str, force: bool) -> Option<(Vec<LmsActivity>, usize)> {
        if force {
            return None;
        }
        let (exams, skipped, at) = self.exams.get(course_id)?;
        (at.elapsed() < LMS_CACHE_TTL).then(|| (exams.clone(), *skipped))
    }

    /// 寫入課程測驗快取。
    fn store_exams(&mut self, course_id: &str, exams: &[LmsActivity], skipped: usize) {
        self.exams.insert(
            course_id.to_owned(),
            (exams.to_vec(), skipped, Instant::now()),
        );
    }

    /// 取測驗詳情快取（有效期內且非強制刷新時）。
    fn exam_detail(&self, exam_id: &str, force: bool) -> Option<LmsActivity> {
        if force {
            return None;
        }
        let (detail, at) = self.exam_details.get(exam_id)?;
        (at.elapsed() < LMS_CACHE_TTL).then(|| detail.clone())
    }

    /// 寫入測驗詳情快取。
    fn store_exam_detail(&mut self, exam_id: &str, detail: &LmsActivity) {
        self.exam_details
            .insert(exam_id.to_owned(), (detail.clone(), Instant::now()));
    }

    /// 取測驗成績摘要快取（有效期內且非強制刷新時）。
    fn exam_summary(&self, exam_id: &str, force: bool) -> Option<LmsExamSummary> {
        if force {
            return None;
        }
        let (summary, at) = self.exam_summaries.get(exam_id)?;
        (at.elapsed() < LMS_CACHE_TTL).then(|| summary.clone())
    }

    /// 寫入測驗成績摘要快取。
    fn store_exam_summary(&mut self, exam_id: &str, summary: &LmsExamSummary) {
        self.exam_summaries
            .insert(exam_id.to_owned(), (summary.clone(), Instant::now()));
    }

    /// 取提交摘要快取（有效期內且非強制刷新時）。
    ///
    /// `needs_make_up` 為真而快取結果當時沒有查補交窗口時不得重用：那會讓
    /// 「可补交」在截止後的第一個快取週期內消失。
    fn summary(
        &self,
        activity_id: &str,
        force: bool,
        needs_make_up: bool,
    ) -> Option<SubmissionSummary> {
        if force {
            return None;
        }
        let (summary, attempted_make_up, at) = self.summaries.get(activity_id)?;
        if at.elapsed() >= LMS_CACHE_TTL {
            return None;
        }
        // 只有「真的需要補交資訊」的摘要才要求它已嘗試查詢：已有提交或分數時，
        // 補交窗口不影響判定，不該因此重查。
        let needs_check = needs_make_up && summary.count == Some(0) && summary.score.is_none();
        if needs_check && !attempted_make_up {
            return None;
        }
        Some(summary.clone())
    }

    /// 寫入提交摘要快取；`attempted_make_up` 表示這次是否嘗試查過補交窗口
    /// （查詢失敗也算，避免每次載入都重打同一個失敗的端點）。
    fn store_summary(
        &mut self,
        activity_id: &str,
        summary: &SubmissionSummary,
        attempted_make_up: bool,
    ) {
        self.summaries.insert(
            activity_id.to_owned(),
            (summary.clone(), attempted_make_up, Instant::now()),
        );
    }
}

impl Worker {
    /// 課程清單（含被跳過的項目數）；有效期內重用快取。
    pub(super) fn lms_courses(&mut self, force: bool) -> AppResult<(Vec<LmsCourse>, usize)> {
        if let Some(cached) = self.cache.courses(force) {
            self.timing.note_hit();
            return Ok(cached);
        }
        let session = self.session_mut()?;
        let mut api = LmsApi::new(session);
        let (courses, skipped) = api.my_courses()?;
        self.cache.store_courses(&courses, skipped);
        Ok((courses, skipped))
    }

    /// 課程活動（含被跳過的項目數）；有效期內重用快取。
    pub(super) fn lms_activities(
        &mut self,
        course_id: &str,
        force: bool,
    ) -> AppResult<(Vec<LmsActivity>, usize)> {
        if let Some(cached) = self.cache.activities(course_id, force) {
            self.timing.note_hit();
            return Ok(cached);
        }
        let session = self.session_mut()?;
        let mut api = LmsApi::new(session);
        let (activities, skipped) = api.course_activities(course_id)?;
        self.cache.store_activities(course_id, &activities, skipped);
        Ok((activities, skipped))
    }

    /// 一次取回多門課程的活動（併發；有效期內重用快取）。
    ///
    /// 回傳與 `course_ids` **同序**的結果。外層 `Err` 代表整批無法進行
    ///（例如登入態失效，交由呼叫端走統一重登）；內層 `Err` 只代表該門課程
    /// 失敗，呼叫端可以只略過那一門。
    ///
    /// 快取命中的課程不發請求；其餘以一批併發送出，因此這一輪只會佔用工作
    /// 執行緒一次往返的時間，而不是逐門累加。
    pub(super) fn lms_activities_batch(
        &mut self,
        course_ids: &[String],
        force: bool,
    ) -> AppResult<Vec<ActivitiesOutcome>> {
        let mut slots: Vec<Option<ActivitiesOutcome>> =
            (0..course_ids.len()).map(|_| None).collect();
        let mut pending: Vec<(usize, HttpRequest)> = Vec::new();

        for (index, course_id) in course_ids.iter().enumerate() {
            if let Some(cached) = self.cache.activities(course_id, force) {
                self.timing.note_hit();
                slots[index] = Some(Ok(cached));
                continue;
            }
            match LmsApi::course_activities_request(course_id) {
                Ok(request) => pending.push((index, request)),
                // 識別碼不合法：只影響這一門課程，不是整批失敗。
                Err(err) => slots[index] = Some(Err(err)),
            }
        }

        if !pending.is_empty() {
            let requests = pending.iter().map(|(_, request)| request.clone()).collect();
            let responses = self.session_mut()?.send_batch(SiteKind::Lms, requests)?;
            for ((index, _), response) in pending.iter().zip(responses) {
                let parsed =
                    response.and_then(|response| LmsApi::parse_course_activities(&response));
                if let Ok((activities, skipped)) = parsed.as_ref() {
                    self.cache
                        .store_activities(&course_ids[*index], activities, *skipped);
                }
                slots[*index] = Some(parsed);
            }
        }

        Ok(slots
            .into_iter()
            .map(|slot| slot.unwrap_or_else(|| Err(AppError::protocol("课程活动的查询结果不完整"))))
            .collect())
    }

    /// 課程測驗（含被跳過的項目數）；有效期內重用快取。
    pub(super) fn lms_exams(
        &mut self,
        course_id: &str,
        force: bool,
    ) -> AppResult<(Vec<LmsActivity>, usize)> {
        if let Some(cached) = self.cache.exams(course_id, force) {
            self.timing.note_hit();
            return Ok(cached);
        }
        let session = self.session_mut()?;
        let mut api = LmsApi::new(session);
        let (exams, skipped) = api.course_exams(course_id)?;
        self.cache.store_exams(course_id, &exams, skipped);
        Ok((exams, skipped))
    }

    /// 一次取回多門課程的測驗（併發；有效期內重用快取）。
    ///
    /// 與 [`Self::lms_activities_batch`] 同一契約：外層 `Err` 代表整批無法進行，
    /// 內層 `Err` 只代表該門課程失敗。
    pub(super) fn lms_exams_batch(
        &mut self,
        course_ids: &[String],
        force: bool,
    ) -> AppResult<Vec<ExamsOutcome>> {
        let mut slots: Vec<Option<ExamsOutcome>> = (0..course_ids.len()).map(|_| None).collect();
        let mut pending: Vec<(usize, HttpRequest)> = Vec::new();

        for (index, course_id) in course_ids.iter().enumerate() {
            if let Some(cached) = self.cache.exams(course_id, force) {
                self.timing.note_hit();
                slots[index] = Some(Ok(cached));
                continue;
            }
            match LmsApi::course_exams_request(course_id) {
                Ok(request) => pending.push((index, request)),
                // 識別碼不合法：只影響這一門課程，不是整批失敗。
                Err(err) => slots[index] = Some(Err(err)),
            }
        }

        if !pending.is_empty() {
            let requests = pending.iter().map(|(_, request)| request.clone()).collect();
            let responses = self.session_mut()?.send_batch(SiteKind::Lms, requests)?;
            for ((index, _), response) in pending.iter().zip(responses) {
                let parsed = response.and_then(|response| LmsApi::parse_course_exams(&response));
                if let Ok((exams, skipped)) = parsed.as_ref() {
                    self.cache.store_exams(&course_ids[*index], exams, *skipped);
                }
                slots[*index] = Some(parsed);
            }
        }

        Ok(slots
            .into_iter()
            .map(|slot| slot.unwrap_or_else(|| Err(AppError::protocol("课程测验的查询结果不完整"))))
            .collect())
    }

    /// 測驗詳情（`/api/exams/{id}`；記憶體內快取先行）。
    pub(super) fn lms_exam_detail(&mut self, exam_id: &str, force: bool) -> AppResult<LmsActivity> {
        if let Some(cached) = self.cache.exam_detail(exam_id, force) {
            self.timing.note_hit();
            return Ok(cached);
        }
        let session = self.session_mut()?;
        let mut api = LmsApi::new(session);
        let detail = api.fetch_exam_detail(exam_id)?;
        self.cache.store_exam_detail(exam_id, &detail);
        Ok(detail)
    }

    /// 測驗成績摘要（分數與最近交卷時間；記憶體內快取先行）。
    pub(super) fn lms_exam_summary(
        &mut self,
        exam_id: &str,
        force: bool,
    ) -> AppResult<LmsExamSummary> {
        if let Some(cached) = self.cache.exam_summary(exam_id, force) {
            self.timing.note_hit();
            return Ok(cached);
        }
        let started = self.timing.mark();
        let summary = {
            let session = self.session_mut()?;
            let mut api = LmsApi::new(session);
            api.exam_summary(exam_id)
        };
        self.timing.record(Phase::Submission, started, 1);
        let summary = summary?;
        self.cache.store_exam_summary(exam_id, &summary);
        Ok(summary)
    }
    /// 活動詳情（記憶體內快取先行）。
    pub(super) fn lms_activity_detail(
        &mut self,
        activity_id: &str,
        force: bool,
    ) -> AppResult<LmsActivity> {
        if let Some(cached) = self.cache.detail(activity_id, force) {
            self.timing.note_hit();
            return Ok(cached);
        }
        let session = self.session_mut()?;
        let mut api = LmsApi::new(session);
        let detail = api.fetch_activity_detail(activity_id)?;
        self.cache.store_detail(activity_id, &detail);
        Ok(detail)
    }

    /// 一次取回多項測驗的成績摘要（併發；有效期內重用快取）。
    ///
    /// 與 [`Self::lms_detail_batch`] 同一契約：外層 `Err` 代表整批無法進行，
    /// 內層 `Err` 只代表該項失敗。
    pub(super) fn lms_exam_summaries_batch(
        &mut self,
        exam_ids: &[String],
        force: bool,
    ) -> AppResult<Vec<ExamSummaryOutcome>> {
        let mut slots: Vec<Option<ExamSummaryOutcome>> =
            (0..exam_ids.len()).map(|_| None).collect();
        let mut pending: Vec<(usize, HttpRequest)> = Vec::new();

        for (index, exam_id) in exam_ids.iter().enumerate() {
            if let Some(cached) = self.cache.exam_summary(exam_id, force) {
                self.timing.note_hit();
                slots[index] = Some(Ok(cached));
                continue;
            }
            match LmsApi::exam_summary_request(exam_id) {
                Ok(request) => pending.push((index, request)),
                Err(err) => slots[index] = Some(Err(err)),
            }
        }

        if !pending.is_empty() {
            let requests = pending.iter().map(|(_, request)| request.clone()).collect();
            let responses = self.session_mut()?.send_batch(SiteKind::Lms, requests)?;
            for ((index, _), response) in pending.iter().zip(responses) {
                let parsed = response.and_then(|response| LmsApi::parse_exam_summary(&response));
                if let Ok(summary) = parsed.as_ref() {
                    self.cache.store_exam_summary(&exam_ids[*index], summary);
                }
                slots[*index] = Some(parsed);
            }
        }

        Ok(slots
            .into_iter()
            .map(|slot| slot.unwrap_or_else(|| Err(AppError::protocol("测验成绩的查询结果不完整"))))
            .collect())
    }

    /// 一次取回多項活動的詳情（併發；有效期內重用快取）。
    ///
    /// 回傳與 `activity_ids` **同序**的結果。外層 `Err` 代表整批無法進行
    ///（例如登入態失效，交由呼叫端走統一重登）；內層 `Err` 只代表該項失敗。
    pub(super) fn lms_detail_batch(
        &mut self,
        activity_ids: &[String],
        force: bool,
    ) -> AppResult<Vec<DetailOutcome>> {
        let mut slots: Vec<Option<DetailOutcome>> = (0..activity_ids.len()).map(|_| None).collect();
        let mut pending: Vec<(usize, HttpRequest)> = Vec::new();

        for (index, activity_id) in activity_ids.iter().enumerate() {
            if let Some(cached) = self.cache.detail(activity_id, force) {
                self.timing.note_hit();
                slots[index] = Some(Ok(cached));
                continue;
            }
            match LmsApi::activity_detail_request(activity_id) {
                Ok(request) => pending.push((index, request)),
                // 識別碼不合法：只影響這一項，不是整批失敗。
                Err(err) => slots[index] = Some(Err(err)),
            }
        }

        if !pending.is_empty() {
            let requests = pending.iter().map(|(_, request)| request.clone()).collect();
            let responses = self.session_mut()?.send_batch(SiteKind::Lms, requests)?;
            for ((index, _), response) in pending.iter().zip(responses) {
                let parsed = response.and_then(|response| LmsApi::parse_activity_detail(&response));
                if let Ok(detail) = parsed.as_ref() {
                    self.cache.store_detail(&activity_ids[*index], detail);
                }
                slots[*index] = Some(parsed);
            }
        }

        Ok(slots
            .into_iter()
            .map(|slot| slot.unwrap_or_else(|| Err(AppError::protocol("活动详情的查询结果不完整"))))
            .collect())
    }

    /// 作業提交摘要（快取先行；詳情已由呼叫端取得）。
    pub(super) fn lms_submission_summary_from_detail(
        &mut self,
        activity_id: &str,
        detail: &LmsActivity,
        force: bool,
        check_make_up: bool,
    ) -> AppResult<SubmissionSummary> {
        if let Some(cached) = self.cache.summary(activity_id, force, check_make_up) {
            self.timing.note_hit();
            return Ok(cached);
        }
        let started = self.timing.mark();
        let summary = self.fetch_submission_summary(detail, check_make_up);
        self.timing.record(Phase::Submission, started, 1);
        let summary = summary?;
        // 與 `submission_summary_for` 內的查詢條件一致：已嘗試查詢（不論成敗）
        // 就視為完整，查詢失敗時不重打同一個端點。
        let attempted_make_up =
            check_make_up && summary.count == Some(0) && summary.score.is_none();
        self.cache
            .store_summary(activity_id, &summary, attempted_make_up);
        Ok(summary)
    }

    /// 向伺服器查詢提交摘要（詳情已取得）。
    fn fetch_submission_summary(
        &mut self,
        detail: &LmsActivity,
        check_make_up: bool,
    ) -> AppResult<SubmissionSummary> {
        let session = self.session_mut()?;
        let mut api = LmsApi::new(session);
        api.submission_summary_for(detail, check_make_up)
    }
}

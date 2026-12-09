//! 任務頁詳情面板的內容：思源學堂作業與自訂義任務。
//!
//! 兩者都是「預先換行後的列」：詳情面板不做自動換行，列數必須在繪製前已知，
//! 捲動位移才夾得住（見內容區的 `scrolled_panel`）。

use chrono::{DateTime, FixedOffset};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::domain::homework::{ExamDetails, HomeworkItem, HomeworkState, MakeUpStatus};
use crate::domain::todo::Task;
use crate::tone::Tone;
use crate::tui::theme::THEME;

use super::super::{deadline_label, push_description, push_multiline, push_wrapped, score_label};

/// 作業詳情：標題／課程／截止／狀態／說明／作業描述。
pub(super) fn homework_lines(item: &HomeworkItem, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    push_wrapped(
        &mut lines,
        item.title.clone(),
        Style::default().fg(THEME.text).add_modifier(Modifier::BOLD),
        width,
    );
    push_wrapped(
        &mut lines,
        format!("课程：{}", item.course_name),
        THEME.muted_style(),
        width,
    );
    push_wrapped(
        &mut lines,
        format!("截止：{}", deadline_label(item.end_time.as_deref())),
        THEME.muted_style(),
        width,
    );
    // 狀態列由多個樣式組成（狀態色隨語意變），且短於最小面板寬度，因此不換行。
    // 詳情面板用的是無 `Wrap` 的 `Paragraph`：這一列一旦超寬就會被直接裁掉，
    // 故以下斷言鎖住「一定放得下」的假設（面板最小寬度見 `too_narrow`）。
    let status = Line::from(vec![
        Span::styled("状态：", THEME.muted_style()),
        Span::styled(item.state_label(), THEME.status_style(item.state.tone())),
        Span::styled(
            match item.submit_by_group {
                Some(true) => "　提交单位：小组",
                Some(false) => "　提交单位：个人",
                None => "　提交单位：未知",
            },
            THEME.muted_style(),
        ),
    ]);
    debug_assert!(
        status.width() <= width,
        "作业状态列宽度 {} 超过面板宽度 {width}",
        status.width()
    );
    lines.push(status);
    if let Some(exam) = &item.details.exam {
        push_exam_details(&mut lines, exam, item.details.score, width);
    } else {
        // 評分：有分數顯示分數；提交狀態讀不到時不可說成「未评分」。
        match item.details.score {
            Some(score) => push_wrapped(
                &mut lines,
                format!("评分：{} 分", score_label(score)),
                THEME.status_style(Tone::Success),
                width,
            ),
            None if item.state == HomeworkState::Unknown => {
                push_wrapped(&mut lines, "评分：未知", THEME.muted_style(), width)
            }
            None => push_wrapped(&mut lines, "评分：未评分", THEME.muted_style(), width),
        }
        // 補交窗口只在「尚未提交」的狀態下顯示：已提交／已評分時與補交無關，
        // 顯示「已关闭」只是噪音，窗口若仍開着還會誤導成「可补交」。
        if matches!(item.state, HomeworkState::LateOpen | HomeworkState::Overdue) {
            match item.details.make_up {
                MakeUpStatus::Open => {
                    let text = match item.details.make_up_deadline.as_deref() {
                        Some(deadline) => {
                            format!("补交：可补交（截止 {}）", deadline_label(Some(deadline)))
                        }
                        None => "补交：可补交".to_owned(),
                    };
                    push_wrapped(&mut lines, text, THEME.status_style(Tone::Warning), width);
                }
                MakeUpStatus::Closed => {
                    push_wrapped(&mut lines, "补交：已关闭", THEME.muted_style(), width);
                }
                MakeUpStatus::NotApplicable => {}
            }
        }
        // 補交資訊依提交事實顯示，不依狀態：已評分時狀態會被「已评分」蓋過，
        // 但補交仍應看得到。
        if item.details.is_make_up == Some(true)
            && let Some(at) = item.details.latest_at.as_deref()
        {
            push_wrapped(
                &mut lines,
                format!("提交：已补交（{}）", deadline_label(Some(at))),
                THEME.muted_style(),
                width,
            );
        }
        if item.state == HomeworkState::Graded && !item.details.student_submitted {
            push_wrapped(
                &mut lines,
                "说明：未读到学生提交记录，分数可能由教师录入（或为线下提交）",
                THEME.muted_style(),
                width,
            );
        }
    }
    if let Some(note) = &item.note {
        push_wrapped(
            &mut lines,
            format!("说明：{note}"),
            THEME.muted_style(),
            width,
        );
    }
    // 作業／測驗說明：讓使用者不必按 `o` 開網頁就能看完題目內容。
    if let Some(description) = &item.description {
        push_description(&mut lines, description, item.kind().activity_kind(), width);
    }
    lines
}

/// 測驗詳情：限時、開放時間、作答次數與得分。
fn push_exam_details(
    lines: &mut Vec<Line<'static>>,
    exam: &ExamDetails,
    score: Option<f64>,
    width: usize,
) {
    let limit = exam
        .limit_minutes
        .map_or_else(String::new, |minutes| format!("　限时 {minutes} 分钟"));
    push_wrapped(
        lines,
        format!("类型：线上测验{limit}"),
        THEME.muted_style(),
        width,
    );
    if exam.start_time.is_some() {
        push_wrapped(
            lines,
            format!("开放：{}", deadline_label(exam.start_time.as_deref())),
            THEME.muted_style(),
            width,
        );
    }
    let attempts = match exam.attempts_left() {
        Some(0) => format!("{}（已用完，无法再次作答）", exam.attempts_label()),
        Some(left) => format!("{}（还可作答 {left} 次）", exam.attempts_label()),
        None => exam.attempts_label(),
    };
    push_wrapped(
        lines,
        format!("答题次数：{attempts}"),
        THEME.muted_style(),
        width,
    );
    // 分數未公布或讀不到時不宣稱「未评分」：兩者都不是「沒分數」。
    if let Some(score) = score {
        push_wrapped(
            lines,
            format!("得分：{} 分", score_label(score)),
            THEME.status_style(Tone::Success),
            width,
        );
    } else if exam.score_announced == Some(false) {
        push_wrapped(lines, "得分：尚未公布", THEME.muted_style(), width);
    }
}

/// 任務詳情（`enter` 展開的內容）。
pub(super) fn task_lines(
    task: &Task,
    now: DateTime<FixedOffset>,
    width: usize,
) -> Vec<Line<'static>> {
    let state = task.state(now);
    let mut lines = Vec::new();
    push_wrapped(
        &mut lines,
        task.content.clone(),
        Style::default().fg(THEME.text).add_modifier(Modifier::BOLD),
        width,
    );
    // 狀態列由多個樣式組成（顏色隨語意變），且短於最小面板寬度，因此不換行。
    let status = Line::from(vec![
        Span::styled("状态：", THEME.muted_style()),
        Span::styled(state.label(), THEME.status_style(state.tone())),
        Span::styled("　优先级：", THEME.muted_style()),
        Span::styled(
            task.priority.label(),
            THEME.status_style(task.priority.tone()),
        ),
    ]);
    debug_assert!(
        status.width() <= width,
        "任务状态列宽度 {} 超过面板宽度 {width}",
        status.width()
    );
    lines.push(status);
    push_wrapped(
        &mut lines,
        format!("标签：{}", task.display_tag().unwrap_or("无")),
        THEME.muted_style(),
        width,
    );
    let deadline_raw = task.deadline.map(|deadline| deadline.to_rfc3339());
    push_wrapped(
        &mut lines,
        format!("截止：{}", deadline_label(deadline_raw.as_deref())),
        THEME.muted_style(),
        width,
    );
    match &task.description {
        Some(description) => {
            push_wrapped(&mut lines, "描述：", THEME.muted_style(), width);
            push_multiline(
                &mut lines,
                description,
                Style::default().fg(THEME.text),
                width,
            );
        }
        None => push_wrapped(&mut lines, "描述：无", THEME.muted_style(), width),
    }
    lines
}

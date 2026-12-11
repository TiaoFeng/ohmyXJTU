//! 思源學堂頁：課程 / 活動 / 詳情三層瀏覽。

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph};

use crate::domain::activity::ActivityGroup;
use crate::domain::course_list::{self, CourseRow};
use crate::model::{ActivityDetailView, ExamDetailView};
use crate::sites::lms::{ActivityKind, LmsActivity};
use crate::text::fit_display;
use crate::tone::Tone;
use crate::tui::app::{App, LmsLevel};
use crate::tui::theme::THEME;
use crate::tui::ui::render_list;

use super::columns::{GROUP_WIDTH, RowColumns, RowNeeds, activity_columns, activity_min_row_width};
use super::{
    deadline_cell, deadline_label, deadline_list_label, empty, empty_note, group_label,
    panel_width, push_description, push_wrapped, row_width, score_label, scrolled_panel,
    submission_time_label, title_suffix, too_narrow,
};

/// 詳情面板最多列出的提交記錄筆數（總數仍顯示於摘要行）。
const DETAIL_SUBMISSION_LIMIT: usize = 5;

/// 依目前資料繪製思源學堂頁（課程／活動／詳情三層）。
pub(super) fn draw(frame: &mut Frame, area: Rect, app: &mut App) {
    match app.lms.level {
        LmsLevel::Courses => {
            let title = app.lms.courses.ready().map_or_else(
                || "思源学堂".to_owned(),
                |courses| {
                    format!(
                        "思源学堂 · 课程 {} 门{}",
                        courses.len(),
                        title_suffix(app.updated_at.lms.as_ref(), app.lms.courses.is_loading())
                    )
                },
            );
            match app.lms.courses.ready() {
                None => empty(
                    frame,
                    area,
                    &title,
                    app.lms.courses.note(),
                    app.lms.courses.is_loading(),
                ),
                Some(courses) if courses.is_empty() => {
                    empty_note(frame, area, &title, "没有课程");
                }
                Some(_) => {
                    let rows = {
                        let Some(courses) = app.lms.courses.ready() else {
                            return;
                        };
                        course_list::course_rows(courses, app.lms.courses_term)
                    };
                    let items = rows.iter().map(course_row_item).collect::<Vec<_>>();
                    render_course_list(frame, area, &title, items, &mut app.course_state, &rows);
                }
            }
        }
        LmsLevel::Activities => {
            let course_name = app
                .lms
                .courses
                .ready()
                .and_then(|courses| courses.get(app.lms.course_index))
                .map_or_else(String::new, |course| course.name.clone());
            let title = format!(
                "{course_name} · 活动{}",
                title_suffix(app.updated_at.lms.as_ref(), app.lms.activities.is_loading())
            );

            match app.lms.activities.ready() {
                None => empty(
                    frame,
                    area,
                    &title,
                    app.lms.activities.note(),
                    app.lms.activities.is_loading(),
                ),
                Some(activities) if activities.is_empty() => {
                    empty_note(frame, area, &title, "该课程没有活动");
                }
                Some(_) => {
                    let width = row_width(area);
                    let needs = RowNeeds::of_activities(&app.lms_activities_in_group());
                    if let Some(columns) = activity_columns(width, needs) {
                        let tabs =
                            activity_tabs(&app.activity_group_counts(), app.lms.activity_group);
                        let items = app
                            .lms_activities_in_group()
                            .iter()
                            .map(|activity| activity_item(activity, columns))
                            .collect::<Vec<_>>();
                        activity_list(frame, area, &title, tabs, items, &mut app.activity_state);
                    } else {
                        too_narrow(frame, area, &title, activity_min_row_width(), width);
                    }
                }
            }
        }
        LmsLevel::Detail => {
            // 同作業頁：沒畫到詳情面板時不得沿用上一幀的視窗資訊。
            app.lms.detail_scroll.clear();
            let title = app.lms.detail.ready().map_or_else(
                || "活动详情".to_owned(),
                |detail| {
                    let label = if detail.kind == ActivityKind::Exam {
                        "测验详情"
                    } else {
                        "活动详情"
                    };
                    format!("{label} · {}", detail.title)
                },
            );
            match app.lms.detail.ready() {
                None => empty(
                    frame,
                    area,
                    &title,
                    app.lms.detail.note(),
                    app.lms.detail.is_loading(),
                ),
                Some(detail) => {
                    let lines = detail_lines(detail, panel_width(area));
                    scrolled_panel(frame, area, &title, lines, &mut app.lms.detail_scroll);
                }
            }
        }
    }
}

/// 課程列（歷史課程用較淺灰色，標題列不可選取）。
fn course_row_item(row: &CourseRow<'_>) -> ListItem<'static> {
    match row {
        CourseRow::Header(text) => ListItem::new(Line::from(Span::styled(
            format!("  {text}"),
            THEME.muted_style(),
        ))),
        CourseRow::Spacer => ListItem::new(Line::default()),
        CourseRow::Course {
            course, historical, ..
        } => {
            let name_style = if *historical {
                THEME.muted_style()
            } else {
                Style::default().fg(THEME.text).add_modifier(Modifier::BOLD)
            };
            ListItem::new(Line::from(vec![
                Span::styled(course.name.clone(), name_style),
                Span::styled(
                    format!("  {}", course.instructor_names()),
                    THEME.muted_style(),
                ),
                Span::styled(
                    format!("  {}", course.semester_label()),
                    THEME.muted_style(),
                ),
            ]))
        }
    }
}

/// 繪製課程清單：`state` 以「原始課程索引」為準，繪製時映射到含標題列的視覺位置。
///
/// 標題列不可選取；捲動位移沿用原 state 並在繪製後寫回。
fn render_course_list(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    items: Vec<ListItem<'static>>,
    state: &mut ListState,
    rows: &[CourseRow<'_>],
) {
    let mut visual = ListState::default();
    visual.select(
        state
            .selected()
            .and_then(|index| course_list::visual_index(rows, index)),
    );
    *visual.offset_mut() = state.offset();
    render_list(frame, area, title, items, &mut visual);
    *state.offset_mut() = visual.offset();
}

/// 活動列：類型／標題／截止時間／（小组或作答次數）。
fn activity_item(activity: &LmsActivity, columns: RowColumns) -> ListItem<'static> {
    let deadline = deadline_list_label(activity.end_time.as_deref(), columns.compact);
    let mut spans = vec![
        Span::styled(
            format!("{} ", fit_display(activity.kind().label(), columns.label)),
            THEME.muted_style(),
        ),
        Span::styled(
            format!("{} ", fit_display(&activity.display_title(), columns.title)),
            Style::default().fg(THEME.text),
        ),
        Span::styled(deadline_cell(&deadline, columns), THEME.muted_style()),
    ];
    if columns.group {
        let tail = if activity.kind() == ActivityKind::Exam {
            exam_attempts_label(activity)
        } else {
            group_label(activity.submit_by_group).to_owned()
        };
        spans.push(Span::styled(
            fit_display(&tail, GROUP_WIDTH),
            THEME.muted_style(),
        ));
    }
    ListItem::new(Line::from(spans))
}

/// 測驗作答次數（`1/3`）；讀不到的一側以 `?` 表示。
fn exam_attempts_label(activity: &LmsActivity) -> String {
    let used = activity
        .attempts_used()
        .map_or_else(|| "?".to_owned(), |value| value.to_string());
    let max = activity
        .attempts_max()
        .map_or_else(|| "?".to_owned(), |value| value.to_string());
    format!("{used}/{max}")
}

/// 活動分組標籤列（顯示各組計數，並以目前分組高亮）。
fn activity_tabs(counts: &[(ActivityGroup, usize)], current: ActivityGroup) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (index, (group, count)) in counts.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", THEME.muted_style()));
        }
        let style = if *group == current {
            THEME.accent_style().add_modifier(Modifier::BOLD)
        } else {
            THEME.muted_style()
        };
        spans.push(Span::styled(format!("{} {count}", group.label()), style));
    }
    Line::from(spans)
}

/// 繪製帶分組標籤列的活動清單；目前分組為空時顯示提示。
fn activity_list(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    tabs: Line<'static>,
    items: Vec<ListItem<'static>>,
    state: &mut ListState,
) {
    let block = THEME.block(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let [tabs_area, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    frame.render_widget(Paragraph::new(tabs).style(THEME.base_style()), tabs_area);

    if items.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "本组暂无活动（[ / ] 切换分组）",
                THEME.muted_style(),
            )))
            .style(THEME.base_style()),
            list_area,
        );
        return;
    }

    let list = List::new(items)
        .highlight_style(THEME.highlight_style())
        .highlight_symbol("▍")
        .style(THEME.base_style());
    frame.render_stateful_widget(list, list_area, state);
}

/// 測驗詳情：開放時間、作答次數、得分與最近交卷時間。
fn push_exam_detail_lines(lines: &mut Vec<Line<'static>>, exam: &ExamDetailView, width: usize) {
    if exam.start_time.is_some() {
        push_wrapped(
            lines,
            format!("开放：{}", deadline_label(exam.start_time.as_deref())),
            THEME.muted_style(),
            width,
        );
    }
    let used = exam
        .attempts_used
        .map_or_else(|| "?".to_owned(), |value| value.to_string());
    let max = exam
        .attempts_max
        .map_or_else(|| "?".to_owned(), |value| value.to_string());
    let left = match (exam.attempts_used, exam.attempts_max) {
        (Some(used), Some(max)) => Some(max.saturating_sub(used)),
        _ => None,
    };
    let attempts = match left {
        Some(0) => format!("{used}/{max}（已用完，无法再次作答）"),
        Some(left) => format!("{used}/{max}（还可作答 {left} 次）"),
        None => format!("{used}/{max}"),
    };
    push_wrapped(
        lines,
        format!("答题次数：{attempts}"),
        THEME.muted_style(),
        width,
    );
    if let Some(score) = exam.score {
        push_wrapped(
            lines,
            format!("得分：{} 分", score_label(score)),
            THEME.status_style(Tone::Success),
            width,
        );
    } else if exam.score_announced == Some(false) {
        push_wrapped(lines, "得分：尚未公布", THEME.muted_style(), width);
    }
    if let Some(at) = exam.latest_submitted_at.as_deref() {
        push_wrapped(
            lines,
            format!("最近交卷：{}", submission_time_label(Some(at))),
            THEME.muted_style(),
            width,
        );
    }
}

/// 活動詳情內容（已依面板寬度換行）。
fn detail_lines(detail: &ActivityDetailView, width: usize) -> Vec<Line<'static>> {
    let mut meta = format!(
        "类型：{}　截止：{}",
        detail.kind.label(),
        deadline_label(detail.end_time.as_deref())
    );
    if detail.kind == ActivityKind::Homework {
        meta.push_str(&format!(
            "　提交单位：{}",
            match detail.submit_by_group {
                Some(true) => "小组",
                Some(false) => "个人",
                None => "未知",
            }
        ));
    }
    if let Some(limit) = detail
        .exam
        .as_ref()
        .filter(|_| detail.kind == ActivityKind::Exam)
        .and_then(|exam| exam.limit_minutes)
    {
        meta.push_str(&format!("　限时 {limit} 分钟"));
    }

    let mut lines = Vec::new();
    push_wrapped(
        &mut lines,
        detail.title.clone(),
        Style::default().fg(THEME.text).add_modifier(Modifier::BOLD),
        width,
    );
    push_wrapped(&mut lines, meta, THEME.muted_style(), width);

    if detail.kind == ActivityKind::Exam
        && let Some(exam) = &detail.exam
    {
        push_exam_detail_lines(&mut lines, exam, width);
    }

    // 活動說明（作業／資料說明、頁面正文）；沒有可顯示內容時整個區塊不顯示。
    if let Some(description) = &detail.description {
        push_description(&mut lines, description, detail.kind, width);
    }

    // 提交狀態只適用於作業；其他類型不顯示「待核实」。
    if detail.kind == ActivityKind::Homework {
        match &detail.submissions {
            // 一筆有效提交都沒確認到、卻有記錄讀不出來：不能說「視為未提交」
            // （讀不出來的那筆可能才是有效提交）。
            Some(list) if list.confirmed_student_count().is_none() => {
                push_wrapped(
                    &mut lines,
                    format!("提交记录：无法确认（{} 条记录无法解析）", list.skipped),
                    THEME.status_style(Tone::Warning),
                    width,
                );
            }
            Some(list) if list.student_count() == 0 => {
                let text = match list.latest_score() {
                    Some(score) => format!("提交记录：无学生提交　评分：{score}"),
                    None => "提交记录：暂无（视为未提交）".to_owned(),
                };
                push_wrapped(&mut lines, text, THEME.status_style(Tone::Accent), width);
            }
            Some(list) => {
                // 與作業清單的「學生提交」語義保持一致（單一判據
                // `is_student_submission`）：計數只算學生本人的提交，其餘另計。
                let submitted = list.student_count();
                let history = list.count() - submitted;
                let (mut label, tone) = if submitted == 0 {
                    (
                        format!("提交记录：暂无学生提交（另有 {history} 条其他记录）"),
                        Tone::Accent,
                    )
                } else if history > 0 {
                    (
                        format!("提交记录：{submitted} 条有效（另有 {history} 条其他记录）"),
                        Tone::Success,
                    )
                } else {
                    (format!("提交记录：{submitted} 条有效"), Tone::Success)
                };
                if let Some(score) = list.latest_score() {
                    label.push_str(&format!("　评分：{score}"));
                }
                // 有讀不出來的記錄時補一句：上面的數字可能偏低。
                if list.skipped > 0 {
                    label.push_str(&format!("，另有 {} 条无法解析", list.skipped));
                }
                push_wrapped(&mut lines, label, THEME.status_style(tone), width);
                for submission in list.list.iter().take(DETAIL_SUBMISSION_LIMIT) {
                    let score = submission
                        .display_score()
                        .map_or(String::new(), |score| format!("　分数：{score}"));
                    push_wrapped(
                        &mut lines,
                        format!(
                            "· {}（最新版本：{}）{score}",
                            submission_time_label(submission.timestamp()),
                            match submission.is_latest_version {
                                Some(true) => "是",
                                Some(false) => "否",
                                None => "未知",
                            }
                        ),
                        THEME.muted_style(),
                        width,
                    );
                }
            }
            None => {
                push_wrapped(
                    &mut lines,
                    "提交记录：无法确认（待核实）",
                    THEME.status_style(Tone::Warning),
                    width,
                );
            }
        }
    }

    if let Some(note) = &detail.note {
        push_wrapped(&mut lines, note.clone(), THEME.error_style(), width);
    }
    lines
}

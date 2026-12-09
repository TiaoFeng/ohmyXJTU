//! 內容面板：課表、作業、考勤流水與思源學堂四個頁面。
//!
//! 各頁的繪製在子模組（`schedule`／`homework`／`flow`／`lms`），欄寬計算
//! 集中在 `columns`；本檔只做頁面分派，並保留跨頁共用的列繪製、空畫面與
//! 格式化工具。

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use crate::domain::homework::parse_time;
use crate::sites::lms::{ActivityContent, ActivityKind, LmsUpload};
use crate::text::{fit_display, wrap_display};
use crate::tone::Tone;
use crate::tui::app::{App, NavItem, ScrollState};
use crate::tui::theme::THEME;

mod columns;
mod flow;
mod homework;
mod lms;
mod schedule;

use columns::{DEADLINE_PREFIX, RowColumns};

/// 依目前頁面繪製內容。
pub fn draw(frame: &mut Frame, area: Rect, app: &mut App) {
    match app.nav {
        NavItem::Schedule => schedule::draw(frame, area, app),
        NavItem::Homework => homework::draw(frame, area, app),
        NavItem::Attendance => flow::draw(frame, area, app),
        NavItem::Lms => lms::draw(frame, area, app),
    }
}

// ── 共用 ─────────────────────────────────────────────

/// 清單列以外的固定佔用欄寬：外框左右欄線與選取列的高亮符號。
const ROW_CHROME_WIDTH: u16 = 3;

/// 詳情面板的預設高度（課表與流水頁；作業頁依內容區高度自行計算）。
const DETAIL_HEIGHT: u16 = 7;

/// 詳情框列出的附件數量上限（比照提交記錄的筆數上限）。
const ATTACHMENT_LIMIT: usize = 5;

/// 說明含無法以文字呈現的內容（圖片、連結、附件）時的提示。
///
/// 純圖片說明沒有任何文字可顯示；連結的文字雖保留，`href` 目標卻會遺失；附件的
/// 內容則要在瀏覽器下載。三者都建議使用者按 `o` 開網頁查看原文，因此依實際情形
/// 組句（只列出現的項目）。用詞刻意只寫「打开思源学堂后自行查看」：`o` 對資料等
/// 活動只開啟思源學堂首頁（見 `Worker::open_activity_url`），作業頁則開啟所屬
/// 課程的作業列表，都不是該活動的頁面，因此不承諾一鍵直達。
fn description_hint(content: &ActivityContent) -> Option<String> {
    let mut kinds = Vec::new();
    if content.has_media {
        kinds.push("图片");
    }
    if content.has_links {
        kinds.push("链接");
    }
    if !content.attachments.is_empty() {
        kinds.push("附件");
    }
    if kinds.is_empty() {
        return None;
    }
    Some(format!(
        "（说明含{}，按 o 打开思源学堂后自行查看）",
        kinds.join("、")
    ))
}

/// 說明區塊的標題：作業為「作业描述」，測驗為「测验说明」，其他活動為「内容」。
///
/// 由 [`push_description`] 依活動類型推導，呼叫端不必自行挑選文案，也就不會出現
/// 「類型是資料、標題卻寫作业描述」這種不一致。
fn description_label(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Homework => "作业描述：",
        ActivityKind::Exam => "测验说明：",
        _ => "内容：",
    }
}

/// 清單列的可用顯示寬度：扣除外框左右欄線與選取列的高亮符號。
///
/// [`crate::tui::ui::render_list`] 以 `▍` 作為高亮符號，ratatui 會為每一列
/// 保留該欄寬；欄寬計算若漏扣，最寬的內容會在最後一欄被裁掉。
fn row_width(area: Rect) -> usize {
    usize::from(area.width.saturating_sub(ROW_CHROME_WIDTH))
}

/// 終端過窄、清單無法完整顯示時顯示的提示。
///
/// `required` 與 `available` 都是列寬（顯示欄）；訊息換算成使用者看到的終端
/// 欄數（含側邊欄與外框），方便對照要放大到多寬。
fn too_narrow(frame: &mut Frame, area: Rect, title: &str, required: usize, available: usize) {
    // 側邊欄寬度＝畫面總寬 − 內容區寬度。
    let sidebar = usize::from(frame.area().width.saturating_sub(area.width));
    let chrome = sidebar + usize::from(ROW_CHROME_WIDTH);
    let message = format!(
        "终端过窄，无法完整显示列表：请放大窗口（当前 {} 栏，本页至少需要 {} 栏）",
        available + chrome,
        required + chrome
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(message, THEME.muted_style())))
            .block(THEME.block(title))
            .style(THEME.base_style())
            .wrap(Wrap { trim: true }),
        area,
    );
}

/// 詳情面板展開時，清單區域仍要保留的最小高度。
const LIST_MIN_HEIGHT: u16 = 6;

fn split_detail(area: Rect, open: bool, detail_height: u16) -> (Rect, Option<Rect>) {
    if !open {
        return (area, None);
    }
    let [list, detail] = Layout::vertical([
        Constraint::Min(LIST_MIN_HEIGHT),
        Constraint::Length(detail_height),
    ])
    .areas(area);
    (list, Some(detail))
}

/// 面板的可用文字寬度（扣除外框左右欄線）。
fn panel_width(area: Rect) -> usize {
    usize::from(area.width.saturating_sub(2))
}

/// 依顯示寬度把一段文字換行後加入內容列。
///
/// 需要精確控制捲動的內容一律預先換行：繪製端的 `Wrap` 無法回報實際列數，
/// 也就無法正確夾取捲動位移。
fn push_wrapped(
    lines: &mut Vec<Line<'static>>,
    text: impl Into<String>,
    style: Style,
    width: usize,
) {
    for line in wrap_display(&text.into(), width) {
        lines.push(Line::from(Span::styled(line, style)));
    }
}

/// 依顯示寬度把多行文字逐行換行後加入內容列。
///
/// `\n` 是來源切好的硬換行，必須逐行排版：`wrap_display` 會把 `\n` 當成一般
/// 空白，整段一次送進去會被折成一行。
pub(super) fn push_multiline(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    style: Style,
    width: usize,
) {
    for line in text.split('\n') {
        push_wrapped(lines, line, style, width);
    }
}

/// 加入說明與附件區塊：標題、正文、附件清單，以及無法呈現內容的提示。
///
/// 作業頁與思源學堂詳情頁共用同一套規則：標題一律顯示（整段可能只有圖片、
/// 連結或附件，標題是這些項目的歸屬）；附件逐項列出名稱與大小；圖片、連結與
/// 附件的目標都不在純文字裡，必須明講使用者才知道要開網頁（見 [`description_hint`]）。
/// 標題由 `kind` 推導（見 [`description_label`]），呼叫端不必自行挑選文案。
pub(super) fn push_description(
    lines: &mut Vec<Line<'static>>,
    content: &ActivityContent,
    kind: ActivityKind,
    width: usize,
) {
    push_wrapped(lines, description_label(kind), THEME.muted_style(), width);
    if let Some(text) = &content.text {
        push_multiline(lines, text, Style::default().fg(THEME.text), width);
    }
    if !content.attachments.is_empty() {
        push_attachments(lines, &content.attachments, width);
    }
    // 來源欄位存在卻讀不出正文：讓「欄位假設與實際回應不符」看得見，而不是
    // 看起來「這項活動沒有說明」。
    if let Some(issue) = content.issue {
        push_wrapped(
            lines,
            format!("（未取得说明正文：{issue}）"),
            THEME.status_style(Tone::Warning),
            width,
        );
    }
    if let Some(hint) = description_hint(content) {
        push_wrapped(lines, hint, THEME.muted_style(), width);
    }
}

/// 附件清單：標題＋逐項「· 檔名（大小）」。
///
/// 只列名稱與大小：內容要在瀏覽器下載，TUI 不做檔案落地。檔名過長時自然換行，
/// 數量過多時截斷並註明剩餘數量——這份清單是為了讓使用者判斷「要不要開網頁」，
/// 不是檔案管理器（提交記錄同樣有筆數上限）。
fn push_attachments(lines: &mut Vec<Line<'static>>, attachments: &[LmsUpload], width: usize) {
    push_wrapped(
        lines,
        format!("附件（{}）：", attachments.len()),
        THEME.muted_style(),
        width,
    );
    for attachment in attachments.iter().take(ATTACHMENT_LIMIT) {
        let mut item = format!("· {}", attachment.display_name());
        if let Some(size) = attachment.size_label() {
            item.push_str(&format!("（{size}）"));
        }
        push_wrapped(lines, item, Style::default().fg(THEME.text), width);
    }
    let rest = attachments.len().saturating_sub(ATTACHMENT_LIMIT);
    if rest > 0 {
        push_wrapped(
            lines,
            format!("…另有 {rest} 个"),
            THEME.muted_style(),
            width,
        );
    }
}

/// 繪製可捲動的內容面板。
///
/// 內容已預先換行；視窗高度與總列數由這裡統一回寫（見 [`ScrollState::sync`]），
/// 呼叫端不得自行計算——兩者不一致時捲動位移會夾不住。回寫後才取位移，因此
/// 內容變短時不會停在畫面外。
fn scrolled_panel(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    lines: Vec<Line<'static>>,
    scroll: &mut ScrollState,
) {
    // 外框上下各佔一列。
    let viewport = area.height.saturating_sub(2);
    scroll.sync(viewport, lines.len());
    let visible = lines
        .into_iter()
        .skip(usize::from(scroll.offset()))
        .take(usize::from(viewport))
        .collect::<Vec<_>>();
    frame.render_widget(
        Paragraph::new(visible)
            .block(THEME.block(title))
            .style(THEME.base_style()),
        area,
    );
}

fn detail_panel(frame: &mut Frame, area: Rect, title: &str, lines: Vec<Line<'static>>) {
    frame.render_widget(
        Paragraph::new(lines)
            .block(THEME.block(title))
            .style(THEME.base_style())
            .wrap(Wrap { trim: false }),
        area,
    );
}

/// 頁面狀態的空畫面：尚未載入（提示按 r）、載入中（muted）或載入失敗（error）。
///
/// 「載入成功但沒有資料」請用 [`empty_note`]：同一個 `Some` 說明搭配
/// `loading = false` 會被視為失敗訊息。
fn empty(frame: &mut Frame, area: Rect, title: &str, note: Option<&str>, loading: bool) {
    let line = match note {
        Some(note) if loading => Line::from(Span::styled(note.to_owned(), THEME.muted_style())),
        Some(note) => Line::from(Span::styled(
            format!("加载失败：{note}"),
            THEME.error_style(),
        )),
        None => Line::from(Span::styled(
            "按 r 重新加载".to_owned(),
            THEME.muted_style(),
        )),
    };
    frame.render_widget(
        Paragraph::new(line)
            .block(THEME.block(title))
            .style(THEME.base_style())
            .wrap(Wrap { trim: true }),
        area,
    );
}

/// 空結果提示：載入成功但沒有資料時使用（中性色）。
///
/// 「沒有資料」是正常結果；誤用 [`empty`] 會讓它看起來像載入失敗。
fn empty_note(frame: &mut Frame, area: Rect, title: &str, message: &str) {
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            message.to_owned(),
            THEME.muted_style(),
        )))
        .block(THEME.block(title))
        .style(THEME.base_style())
        .wrap(Wrap { trim: true }),
        area,
    );
}

/// 截止時間欄內容：可含「截止」前綴，後面還有欄位時補上間隔。
fn deadline_cell(deadline: &str, columns: RowColumns) -> String {
    let mut cell = String::new();
    if columns.deadline_prefix {
        cell.push_str(DEADLINE_PREFIX);
    }
    cell.push_str(&fit_display(deadline, columns.deadline));
    if columns.group {
        cell.push(' ');
    }
    cell
}

/// 提交單位欄文字（個人作業與未知皆留白，維持欄位寬度）。
fn group_label(submit_by_group: Option<bool>) -> &'static str {
    if submit_by_group == Some(true) {
        "小组"
    } else {
        ""
    }
}

/// 列表中顯示的截止時間（`compact` 為真時省略年份）。
fn deadline_list_label(value: Option<&str>, compact: bool) -> String {
    parse_time(value).map_or_else(
        || value.map_or_else(|| "无截止时间".to_owned(), |raw| raw.trim().to_owned()),
        |time| {
            time.format(if compact {
                "%m-%d %H:%M"
            } else {
                "%Y-%m-%d %H:%M"
            })
            .to_string()
        },
    )
}

/// 分數的顯示文字：最多一位小數，整數不帶小數點。
pub(super) fn score_label(score: f64) -> String {
    let rounded = (score * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded}")
    }
}

/// 提交記錄時間：解析後統一以校園時區（+08:00）顯示，解析失敗時回退原始字串。
fn submission_time_label(value: Option<&str>) -> String {
    parse_time(value).map_or_else(
        || value.map_or_else(|| "未知时间".to_owned(), |raw| raw.trim().to_owned()),
        |time| time.format("%Y-%m-%d %H:%M").to_string(),
    )
}

/// 完整截止時間文字（詳情面板用，列表請用 [`deadline_list_label`]）。
fn deadline_label(value: Option<&str>) -> String {
    deadline_list_label(value, false)
}

/// 標題後綴：更新時間與載入狀態。
fn title_suffix(updated: Option<&String>, loading: bool) -> String {
    let mut suffix = String::new();
    if let Some(at) = updated {
        suffix.push_str(" · 更新于 ");
        suffix.push_str(at);
    }
    if loading {
        suffix.push_str(" · 更新中…");
    }
    suffix
}

#[cfg(test)]
#[path = "tests/content_test.rs"]
mod content_test;

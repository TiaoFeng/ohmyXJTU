//! 作業彙總規則測試。

use chrono::{DateTime, FixedOffset};

use super::*;

fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("2026-09-28T12:00:00+08:00").expect("固定时间")
}

fn input(title: &str, end_time: Option<&str>, submission_count: Option<usize>) -> HomeworkInput {
    HomeworkInput {
        course_id: "42".to_owned(),
        course_name: "编译原理".to_owned(),
        activity_id: format!("a-{title}"),
        title: title.to_owned(),
        end_time: end_time.map(str::to_owned),
        description: None,
        submit_by_group: Some(false),
        submission_count,
        details: SubmissionDetails::default(),
        note: None,
    }
}

/// 以預設補充事實判定（多數測試只關心提交數與截止時間）。
fn judged(submission_count: Option<usize>, end_time: Option<&str>) -> HomeworkState {
    judge(
        submission_count,
        end_time,
        &SubmissionDetails::default(),
        now(),
    )
}

#[test]
fn completed_homework_is_included_as_completed() {
    assert_eq!(
        judged(Some(1), Some("2026-09-30 23:59:59")),
        HomeworkState::Completed
    );
    assert_eq!(judged(Some(3), None), HomeworkState::Completed);
    assert_eq!(HomeworkState::Completed.group(), HomeworkGroup::Completed);
    assert_eq!(HomeworkState::Completed.label(), "已完成");
}

#[test]
fn marks_overdue_only_when_deadline_passed() {
    assert_eq!(
        judged(Some(0), Some("2026-09-27T23:59:00+08:00")),
        HomeworkState::Overdue
    );
    assert_eq!(
        judged(Some(0), Some("2026-09-30T23:59:00+08:00")),
        HomeworkState::Pending
    );
    // 沒有截止時間時不標逾期。
    assert_eq!(judged(Some(0), None), HomeworkState::Pending);
    // 無法確認提交狀態時標「待核实」，且不受截止時間影響。
    assert_eq!(
        judged(None, Some("2026-09-01T00:00:00+08:00")),
        HomeworkState::Unknown
    );
}

#[test]
fn judges_overdue_by_instant_across_time_offsets() {
    // now 固定為 2026-09-28T12:00:00+08:00；UTC 截止時間以絕對瞬間比較。
    assert_eq!(
        judged(Some(0), Some("2026-09-28T15:59:00Z")),
        HomeworkState::Pending,
        "15:59Z 即 23:59+08:00，尚未逾期"
    );
    assert_eq!(
        judged(Some(0), Some("2026-09-28T01:00:00Z")),
        HomeworkState::Overdue,
        "01:00Z 即 09:00+08:00，已逾期"
    );
    assert_eq!(
        judged(Some(0), Some("2026-09-28T04:00:00Z")),
        HomeworkState::Pending,
        "与 now 同一瞬间（12:00+08:00）不算逾期"
    );
}

#[test]
fn aggregates_by_group_and_deadline() {
    // 混用 UTC（`Z`）與 +08:00 字串：排序依絕對瞬間。
    let items = vec![
        input("无截止时间", None, Some(0)),
        input("已提交", Some("2026-09-30T23:59:00+08:00"), Some(2)),
        input("逾期作业", Some("2026-09-26T15:59:00Z"), Some(0)),
        input("即将到期", Some("2026-09-29T15:59:00Z"), Some(0)),
        input("待核实作业", Some("2026-09-30T23:59:00+08:00"), None),
    ];

    let result = aggregate(&items, now());
    let titles: Vec<&str> = result.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(
        titles,
        vec!["逾期作业", "即将到期", "无截止时间", "已提交", "待核实作业"],
        "未完成在前（截止时间升序、无截止最后），其次已完成，最后待核实"
    );
    assert_eq!(result[0].state, HomeworkState::Overdue);
    assert_eq!(result[2].state, HomeworkState::Pending);
    assert_eq!(result[3].state, HomeworkState::Completed);
    assert_eq!(result[4].state, HomeworkState::Unknown);
    assert_eq!(result[4].state.label(), "待核实");
}

#[test]
fn ties_break_by_course_title_and_activity() {
    let mut first = input("同名作业", Some("2026-09-30T23:59:00+08:00"), Some(0));
    first.course_name = "编译原理".to_owned();
    let mut second = input("同名作业", Some("2026-09-30T23:59:00+08:00"), Some(0));
    second.course_name = "操作系统".to_owned();
    let result = aggregate(&[second, first], now());
    let courses: Vec<&str> = result
        .iter()
        .map(|item| item.course_name.as_str())
        .collect();
    assert_eq!(
        courses,
        vec!["操作系统", "编译原理"],
        "同截止时间按课程稳定排序"
    );

    let items = vec![
        input("B 作业", Some("2026-09-30T23:59:00+08:00"), Some(0)),
        input("A 作业", Some("2026-09-30T23:59:00+08:00"), Some(0)),
    ];
    let result = aggregate(&items, now());
    let titles: Vec<&str> = result.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, vec!["A 作业", "B 作业"], "再按标题稳定排序");
}

#[test]
fn carries_unknown_reason_note() {
    let mut item = input("待核实作业", None, None);
    item.note = Some("会话已过期".to_owned());
    let result = aggregate(&[item], now());
    assert_eq!(result[0].note.as_deref(), Some("会话已过期"));
}

#[test]
fn groups_cycle_in_display_order() {
    assert_eq!(HomeworkGroup::Unfinished.next(), HomeworkGroup::Completed);
    assert_eq!(HomeworkGroup::Completed.next(), HomeworkGroup::Unknown);
    assert_eq!(HomeworkGroup::Unknown.next(), HomeworkGroup::Unfinished);
    assert_eq!(HomeworkGroup::Unknown.previous(), HomeworkGroup::Completed);
    assert_eq!(HomeworkState::Overdue.group(), HomeworkGroup::Unfinished);
    assert_eq!(HomeworkGroup::ALL.len(), 3);
}

#[test]
fn parses_lms_time_formats() {
    let offset = CAMPUS_UTC_OFFSET_SECS;
    assert_eq!(
        parse_time(Some("2026-09-28T23:59:00+08:00")).map(|time| time.offset().local_minus_utc()),
        Some(offset)
    );
    assert_eq!(
        parse_time(Some("2026-09-28 23:59:00")).map(|time| time.offset().local_minus_utc()),
        Some(offset)
    );
    assert!(parse_time(Some("2026-09-28T23:59:00")).is_some());
    // 只給日期時視為當日結束（與 `todo::parse_deadline_input` 一致）。
    assert_eq!(
        parse_time(Some("2026-10-12")).map(|time| time.format("%Y-%m-%d %H:%M:%S").to_string()),
        Some("2026-10-12 23:59:59".to_owned())
    );
    assert_eq!(parse_time(Some("  ")), None);
    assert_eq!(parse_time(None), None);
    assert_eq!(parse_time(Some("看不懂的时间")), None);
}

#[test]
fn normalizes_utc_lms_times_to_school_offset() {
    // 思源學堂以 UTC（`Z` 或 `+00:00`）傳送時間；解析結果一律換算為 +08:00。
    for value in ["2026-10-12T15:59:59.000Z", "2026-10-12T15:59:59+00:00"] {
        let time = parse_time(Some(value)).expect("应可解析");
        assert_eq!(
            time.offset().local_minus_utc(),
            CAMPUS_UTC_OFFSET_SECS,
            "{value}"
        );
        assert_eq!(
            time.format("%Y-%m-%d %H:%M").to_string(),
            "2026-10-12 23:59",
            "{value}"
        );
    }
    // 有無毫秒、`Z` 或 `+00:00` 都不得改變瞬間。
    assert_eq!(
        parse_time(Some("2026-10-12T15:59:59Z")).map(|time| time.timestamp()),
        parse_time(Some("2026-10-12T15:59:59.000Z")).map(|time| time.timestamp())
    );
}

/// 分鐘精度與未帶時區的小數秒都要能解析。
///
/// 解析失敗會讓作業被當成「沒有截止時間」——不標逾期、排到最後，是錯得很安靜
/// 的結論；格式涵蓋範圍因此與 `todo::parse_deadline_input` 對齊。
#[test]
fn parses_minute_precision_and_fractional_seconds() {
    let expected = parse_time(Some("2026-10-12 15:59:00")).expect("基准时间");

    for value in [
        "2026-10-12 15:59",
        "2026-10-12T15:59",
        "2026-10-12 15:59:00.000",
        "2026-10-12T15:59:00.000",
        "2026-10-12T15:59:00.123456789",
    ] {
        assert_eq!(
            parse_time(Some(value)).map(|time| time.timestamp()),
            Some(expected.timestamp()),
            "{value}"
        );
        assert_eq!(
            parse_time(Some(value)).map(|time| time.offset().local_minus_utc()),
            Some(CAMPUS_UTC_OFFSET_SECS),
            "未带时区者视为校园时区：{value}"
        );
    }

    // 分鐘精度的截止時間在逾時後仍必須判為「逾期」（否則會顯示成「待提交」）。
    assert_eq!(
        judged(Some(0), Some("2026-01-01 23:59")),
        HomeworkState::Overdue
    );
}

/// 補交：有效提交是補交時標「已补交」，仍屬「已完成」。
#[test]
fn marks_make_up_submission_as_late_submitted() {
    let details = SubmissionDetails {
        latest_at: Some("2026-09-28T10:00:00Z".to_owned()),
        is_make_up: Some(true),
        ..SubmissionDetails::default()
    };
    assert_eq!(
        judge(Some(1), Some("2026-09-26T15:59:00Z"), &details, now()),
        HomeworkState::LateSubmitted
    );
    assert_eq!(
        HomeworkState::LateSubmitted.group(),
        HomeworkGroup::Completed
    );
    assert_eq!(HomeworkState::LateSubmitted.label(), "已补交");
}

/// 伺服器沒有補交標記時，以提交時間與截止時間比較。
#[test]
fn compares_submission_time_when_make_up_flag_missing() {
    let late = SubmissionDetails {
        latest_at: Some("2026-09-28T10:00:00+08:00".to_owned()),
        ..SubmissionDetails::default()
    };
    assert_eq!(
        judge(Some(1), Some("2026-09-27T23:59:00+08:00"), &late, now()),
        HomeworkState::LateSubmitted
    );
    let on_time = SubmissionDetails {
        latest_at: Some("2026-09-27T10:00:00+08:00".to_owned()),
        ..SubmissionDetails::default()
    };
    assert_eq!(
        judge(Some(1), Some("2026-09-27T23:59:00+08:00"), &on_time, now()),
        HomeworkState::Completed
    );
}

/// 沒有學生提交、卻有分數：標「已评分」，不得再標逾期（線下提交後教師記分）。
#[test]
fn graded_without_student_submission_is_completed() {
    let details = SubmissionDetails {
        score: Some(88.0),
        ..SubmissionDetails::default()
    };
    assert_eq!(
        judge(Some(0), Some("2026-09-01T00:00:00+08:00"), &details, now()),
        HomeworkState::Graded
    );
    assert_eq!(HomeworkState::Graded.group(), HomeworkGroup::Completed);
    assert_eq!(HomeworkState::Graded.label(), "已评分");
    // 提交數讀不到時，分數仍是完成的正向證據。
    assert_eq!(
        judge(None, Some("2026-09-01T00:00:00+08:00"), &details, now()),
        HomeworkState::Graded
    );
}

/// 已過截止但補交窗口開着：標「可补交」，仍屬「未完成」。
#[test]
fn marks_open_make_up_window_as_submittable() {
    let details = SubmissionDetails {
        make_up: MakeUpStatus::Open,
        ..SubmissionDetails::default()
    };
    assert_eq!(
        judge(Some(0), Some("2026-09-01T00:00:00+08:00"), &details, now()),
        HomeworkState::LateOpen
    );
    assert_eq!(HomeworkState::LateOpen.group(), HomeworkGroup::Unfinished);
    assert_eq!(HomeworkState::LateOpen.label(), "可补交");
    // 窗口已關閉或沒有補交安排時仍是逾期。
    for make_up in [MakeUpStatus::Closed, MakeUpStatus::NotApplicable] {
        let details = SubmissionDetails {
            make_up,
            ..SubmissionDetails::default()
        };
        assert_eq!(
            judge(Some(0), Some("2026-09-01T00:00:00+08:00"), &details, now()),
            HomeworkState::Overdue,
            "{make_up:?}"
        );
    }
}

/// 聚合時保留補充事實，供詳情顯示分數與補交資訊。
#[test]
fn aggregate_carries_submission_details() {
    let mut item = input("已交作业", Some("2026-09-30T23:59:00+08:00"), Some(1));
    item.details = SubmissionDetails {
        latest_at: Some("2026-09-29T10:00:00+08:00".to_owned()),
        student_submitted: true,
        is_make_up: Some(true),
        score: Some(95.5),
        make_up: MakeUpStatus::Closed,
        make_up_deadline: None,
        exam: None,
    };
    let result = aggregate(&[item], now());
    assert_eq!(result[0].details.score, Some(95.5));
    assert_eq!(result[0].details.make_up, MakeUpStatus::Closed);
    assert_eq!(result[0].state, HomeworkState::Graded);
}

/// 已評分優先於提交狀態：有提交也要顯示「已评分」，未評分才顯示提交結果。
#[test]
fn grading_takes_priority_over_submission_state() {
    let graded = SubmissionDetails {
        latest_at: Some("2026-09-27T10:00:00+08:00".to_owned()),
        student_submitted: true,
        score: Some(100.0),
        ..SubmissionDetails::default()
    };
    assert_eq!(
        judge(Some(1), Some("2026-09-30T23:59:00+08:00"), &graded, now()),
        HomeworkState::Graded,
        "按時提交且已評分"
    );
    assert_eq!(
        judge(Some(1), Some("2026-09-26T23:59:00+08:00"), &graded, now()),
        HomeworkState::Graded,
        "已評分時不顯示補交"
    );
    assert_eq!(
        judge(None, None, &graded, now()),
        HomeworkState::Graded,
        "提交數讀不到時，分數仍是完成的正向證據"
    );

    // 未評分：保留已补交／已完成的區分。
    let ungraded = SubmissionDetails {
        latest_at: Some("2026-09-27T10:00:00+08:00".to_owned()),
        student_submitted: true,
        ..SubmissionDetails::default()
    };
    assert_eq!(
        judge(Some(1), Some("2026-09-30T23:59:00+08:00"), &ungraded, now()),
        HomeworkState::Completed
    );
    let late = SubmissionDetails {
        is_make_up: Some(true),
        ..ungraded.clone()
    };
    assert_eq!(
        judge(Some(1), Some("2026-09-26T23:59:00+08:00"), &late, now()),
        HomeworkState::LateSubmitted
    );
}

// ── 線上測驗 ────────────────────────────────────────

/// 測驗事實：全部由呼叫端指定，未指定的欄位維持「無法確認」。
fn exam(attempts_used: Option<u32>, attempts_max: Option<u32>) -> ExamDetails {
    ExamDetails {
        attempts_used,
        attempts_max,
        ..ExamDetails::default()
    }
}

/// 已交卷的測驗一律「已完成」：次數是否用盡交給尾欄的 `3/3` 呈現。
#[test]
fn answered_exam_is_completed_even_after_using_every_attempt() {
    for used in [1, 2, 3] {
        let state = judge_exam(
            &exam(Some(used), Some(3)),
            Some("2026-10-01T23:59:00+08:00"),
            now(),
        );
        assert_eq!(state, HomeworkState::Completed, "已交 {used} 次");
        assert_eq!(state.group(), HomeworkGroup::Completed);
    }
    // 過了截止時間仍算已完成：已交卷是既成事實。
    assert_eq!(
        judge_exam(
            &exam(Some(1), Some(3)),
            Some("2026-09-01T00:00:00+08:00"),
            now()
        ),
        HomeworkState::Completed
    );
}

/// 未交卷的測驗：未到開始時間「未开放」、開放中「待作答」、已截止「逾期」。
#[test]
fn unanswered_exam_distinguishes_upcoming_pending_and_overdue() {
    let upcoming = ExamDetails {
        is_started: Some(false),
        ..exam(Some(0), Some(3))
    };
    assert_eq!(
        judge_exam(&upcoming, Some("2026-10-20T23:59:00+08:00"), now()),
        HomeworkState::Upcoming
    );
    assert_eq!(HomeworkState::Upcoming.group(), HomeworkGroup::Unfinished);

    let open = ExamDetails {
        is_started: Some(true),
        ..exam(Some(0), Some(3))
    };
    assert_eq!(
        judge_exam(&open, Some("2026-10-20T23:59:00+08:00"), now()),
        HomeworkState::Pending
    );

    assert_eq!(
        judge_exam(&open, Some("2026-09-01T00:00:00+08:00"), now()),
        HomeworkState::Overdue
    );
    // 教師提前關閉（截止時間還沒到）同樣視為逾期。
    let closed = ExamDetails {
        is_started: Some(true),
        is_closed: Some(true),
        ..exam(Some(0), Some(3))
    };
    assert_eq!(
        judge_exam(&closed, Some("2026-10-20T23:59:00+08:00"), now()),
        HomeworkState::Overdue
    );
}

/// 缺少 `is_started` 時以開始時間判斷；缺少已交次數時一律「待核实」。
#[test]
fn exam_falls_back_to_start_time_and_treats_missing_attempts_as_unknown() {
    let future = ExamDetails {
        start_time: Some("2026-10-01T08:00:00+08:00".to_owned()),
        ..exam(Some(0), Some(3))
    };
    assert_eq!(
        judge_exam(&future, Some("2026-10-20T23:59:00+08:00"), now()),
        HomeworkState::Upcoming
    );

    let unknown = judge_exam(&exam(None, Some(3)), None, now());
    assert_eq!(unknown, HomeworkState::Unknown);
    assert_eq!(unknown.group(), HomeworkGroup::Unknown);
}

/// 測驗的狀態標籤：未作答是「待作答」，與作業的「待提交」區分。
#[test]
fn exam_pending_uses_a_distinct_label() {
    let now = now();
    let input = HomeworkInput {
        title: "第 1 次测验".to_owned(),
        submission_count: Some(0),
        details: SubmissionDetails {
            exam: Some(ExamDetails {
                is_started: Some(true),
                ..exam(Some(0), Some(3))
            }),
            ..SubmissionDetails::default()
        },
        ..input("第 1 次测验", Some("2026-10-20T23:59:00+08:00"), Some(0))
    };
    let items = aggregate(&[input], now);
    assert_eq!(items[0].kind(), HomeworkKind::Exam);
    assert_eq!(items[0].state, HomeworkState::Pending);
    assert_eq!(items[0].state_label(), "待作答");
    assert_eq!(
        items[0]
            .details
            .exam
            .as_ref()
            .map(ExamDetails::attempts_label),
        Some("0/3".to_owned())
    );
}

/// 剩餘次數：已交與上限都已知才計算，用盡時為 0。
#[test]
fn exam_attempts_left_and_label() {
    assert_eq!(exam(Some(1), Some(3)).attempts_left(), Some(2));
    assert_eq!(exam(Some(3), Some(3)).attempts_left(), Some(0));
    assert_eq!(exam(Some(5), Some(3)).attempts_left(), Some(0));
    assert_eq!(exam(Some(1), None).attempts_left(), None);
    assert_eq!(exam(Some(1), None).attempts_label(), "1/?");
    assert_eq!(exam(None, Some(3)).attempts_label(), "?/3");
}

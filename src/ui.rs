//! Ratatui 렌더링. 디자인 시안(헤더 → 상태 카운터 → 2줄 Task 카드 → 선택 Task → 키 안내)을 따르되,
//! 좁은 패널(Herdr 분할)에서도 쓸 수 있도록 높이·너비에 따라 영역을 단계적으로 줄인다.

use chrono::{Local, TimeZone};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{App, read_tail};
use crate::model::{Task, TaskKind, TaskStatus};
use crate::state::Store;
use crate::text;

/// 화면에 표시할 모니터 상태.
pub struct UiInfo<'a> {
    pub files: usize,
    pub watching: bool,
    pub error: Option<&'a str>,
    /// 너비가 모호한(East Asian Ambiguous) 기호 대신 ASCII 사용.
    pub ascii: bool,
}

/// 항상 표시하는 카운터. KILL/UNK는 0보다 클 때만 추가한다.
const COUNTED: [TaskStatus; 4] = [
    TaskStatus::Running,
    TaskStatus::Completed,
    TaskStatus::Failed,
    TaskStatus::Stopped,
];
const EXTRA: [TaskStatus; 2] = [TaskStatus::Killed, TaskStatus::Unknown];

/// 높이 기준 레이아웃 단계.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    /// 30줄 이상: 시안 전체(부제, 2줄 카운터, 선택 Task 패널, 2줄 키 안내).
    Full,
    /// 16–29줄: 1줄 카운터, 패널은 24줄 이상일 때만.
    Compact,
    /// 16줄 미만: 헤더 1줄 + 1줄 목록 + 키 안내 1줄.
    Tiny,
}

fn tier(height: u16) -> Tier {
    if height >= 30 {
        Tier::Full
    } else if height >= 16 {
        Tier::Compact
    } else {
        Tier::Tiny
    }
}

const PANEL_H: u16 = 5;
const DIM: Color = Color::DarkGray;
const SELECTED_BG: Color = Color::Indexed(236);

pub fn status_color(s: TaskStatus) -> Color {
    match s {
        TaskStatus::Running => Color::LightBlue,
        TaskStatus::Completed => Color::LightGreen,
        TaskStatus::Failed => Color::LightRed,
        TaskStatus::Killed => Color::Magenta,
        TaskStatus::Stopped => Color::Yellow,
        TaskStatus::Unknown => Color::Gray,
    }
}

pub fn status_style(s: TaskStatus) -> Style {
    Style::new().fg(status_color(s))
}

/// 상태 기호. ●/■는 CJK 터미널에서 2칸으로 그려질 수 있어 --ascii 대체를 둔다.
pub fn glyph(s: TaskStatus, ascii: bool) -> &'static str {
    match (s, ascii) {
        (TaskStatus::Running, false) => "●",
        (TaskStatus::Running, true) => "*",
        (TaskStatus::Completed, false) => "✓",
        (TaskStatus::Completed, true) => "+",
        (TaskStatus::Failed, false) => "✗",
        (TaskStatus::Failed, true) => "x",
        (TaskStatus::Killed, false) => "✕",
        (TaskStatus::Killed, true) => "!",
        (TaskStatus::Stopped, false) => "■",
        (TaskStatus::Stopped, true) => "#",
        (TaskStatus::Unknown, _) => "?",
    }
}

fn kind_label(k: TaskKind) -> &'static str {
    match k {
        TaskKind::Agent => "AGENT",
        TaskKind::Bash => "BASH",
        TaskKind::Unknown => "?",
    }
}

#[derive(Clone, Copy)]
enum Part {
    Title,
    Subtitle,
    Rule,
    Stats,
    InlineStats,
    Body,
    Panel,
    Footer,
}

pub fn render(f: &mut Frame, app: &App, store: &Store, now_ms: i64, info: &UiInfo) {
    let area = f.area();
    let t = tier(area.height);
    let selected = app.selected_key().and_then(|k| store.get(k));
    let detail = app.detail && selected.is_some();
    let block_stats = area.width >= 40;

    let mut parts: Vec<(Part, u16)> = Vec::new();
    match t {
        Tier::Full => {
            parts.push((Part::Title, 1));
            parts.push((Part::Subtitle, 1));
            parts.push((Part::Rule, 1));
            if block_stats {
                parts.push((Part::Stats, 2));
            } else {
                parts.push((Part::InlineStats, 1));
            }
            parts.push((Part::Rule, 1));
            parts.push((Part::Body, 0));
            if !detail {
                parts.push((Part::Rule, 1));
                parts.push((Part::Panel, PANEL_H));
            }
            parts.push((Part::Rule, 1));
            parts.push((Part::Footer, 2));
        }
        Tier::Compact => {
            parts.push((Part::Title, 1));
            parts.push((Part::InlineStats, 1));
            parts.push((Part::Rule, 1));
            parts.push((Part::Body, 0));
            if !detail && area.height >= 24 {
                parts.push((Part::Rule, 1));
                parts.push((Part::Panel, PANEL_H));
            }
            parts.push((Part::Footer, 1));
        }
        Tier::Tiny => {
            parts.push((Part::Title, 1));
            parts.push((Part::Body, 0));
            parts.push((Part::Footer, 1));
        }
    }
    let constraints: Vec<Constraint> = parts
        .iter()
        .map(|(p, h)| match p {
            Part::Body => Constraint::Min(1),
            _ => Constraint::Length(*h),
        })
        .collect();
    let rects = Layout::vertical(constraints).split(area);

    let counts = count_statuses(app, store);
    let rule_style = Style::new().fg(DIM);
    for (&(part, _), &r) in parts.iter().zip(rects.iter()) {
        match part {
            Part::Title => render_title(f, r, app, &counts, info, t == Tier::Tiny),
            Part::Subtitle => render_subtitle(f, r, app, info),
            Part::Rule => {
                let ch = if info.ascii { "-" } else { "─" };
                f.render_widget(
                    Paragraph::new(ch.repeat(r.width as usize)).style(rule_style),
                    r,
                );
            }
            Part::Stats => render_stats_block(f, r, &counts),
            Part::InlineStats => render_stats_inline(f, r, app, &counts),
            Part::Body => {
                let two_line = t != Tier::Tiny;
                match selected.filter(|_| detail) {
                    Some(task) if r.height >= 12 => {
                        let list_h = (r.height / 3).max(4);
                        let [list, d] =
                            Layout::vertical([Constraint::Length(list_h), Constraint::Min(1)])
                                .areas(r);
                        render_list(f, list, app, store, now_ms, info, two_line);
                        render_detail(f, d, app, task, now_ms, rule_style);
                    }
                    Some(task) => render_detail(f, r, app, task, now_ms, rule_style),
                    None => render_list(f, r, app, store, now_ms, info, two_line),
                }
            }
            Part::Panel => render_panel(f, r, selected),
            Part::Footer => render_footer(f, r, app, info, detail),
        }
    }
}

/// 프로젝트/세션 범위 안의 상태별 개수(실행 중/종류 필터와 무관).
fn count_statuses(app: &App, store: &Store) -> [usize; 6] {
    let mut counts = [0usize; 6];
    for t in store.tasks().filter(|t| app.in_scope(t)) {
        counts[t.status() as usize] += 1;
    }
    counts
}

fn shown_statuses(counts: &[usize; 6]) -> Vec<TaskStatus> {
    let mut v = COUNTED.to_vec();
    v.extend(EXTRA.iter().copied().filter(|s| counts[*s as usize] > 0));
    v
}

fn live_badge(info: &UiInfo) -> Span<'static> {
    let dot = if info.ascii { "*" } else { "●" };
    let (label, color) = if info.error.is_some() {
        ("ERR", Color::LightRed)
    } else if info.watching {
        ("LIVE", Color::LightGreen)
    } else {
        ("POLL", Color::Yellow)
    };
    Span::styled(format!("{dot} {label} "), Style::new().fg(color))
}

fn render_title(
    f: &mut Frame,
    area: Rect,
    app: &App,
    counts: &[usize; 6],
    info: &UiInfo,
    tiny: bool,
) {
    let badge = live_badge(info);
    let bw = text::width(&badge.content) as u16;
    let [left, right] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(bw)]).areas(area);
    let title_style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let line = if tiny {
        let mut spans = vec![Span::styled(" CTM ", title_style)];
        spans.extend(stat_spans(counts, false));
        if app.filtered() {
            spans.push(Span::styled(
                format!("· {}", scope_label(app)),
                Style::new().fg(DIM),
            ));
        }
        Line::from(spans)
    } else {
        let title = if area.width >= 30 {
            " CLAUDE TASK MONITOR"
        } else {
            " CTM"
        };
        Line::from(Span::styled(title, title_style))
    };
    f.render_widget(Paragraph::new(line), left);
    f.render_widget(Paragraph::new(Line::from(badge)), right);
}

/// 현재 범위/필터 설명. 예: "PROJECT demo · SESSION 1e461d7d · ACTIVE · BASH".
pub fn scope_label(app: &App) -> String {
    let mut parts = vec![match &app.project {
        Some(p) => format!("PROJECT {p}"),
        None => "ALL PROJECTS".to_string(),
    }];
    if let Some(s) = &app.session {
        parts.push(format!("SESSION {}", text::short_session(s)));
    }
    if app.active_only {
        parts.push("ACTIVE".into());
    }
    if let Some(k) = app.kind {
        parts.push(kind_label(k).into());
    }
    if parts.len() == 1 {
        parts.push("AUTO REFRESH".into());
    }
    parts.join(" · ")
}

fn render_subtitle(f: &mut Frame, area: Rect, app: &App, info: &UiInfo) {
    let right = format!("{} files ", info.files);
    let avail = (area.width as usize).saturating_sub(text::width(&right) + 1);
    let left = text::pad(&format!(" {}", scope_label(app)), avail);
    let line = Line::from(vec![
        Span::styled(left, Style::new().fg(Color::Gray)),
        Span::raw(" "),
        Span::styled(right, Style::new().fg(DIM)),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

fn render_stats_block(f: &mut Frame, area: Rect, counts: &[usize; 6]) {
    let shown = shown_statuses(counts);
    let n = shown.len() as u32;
    let cols = Layout::horizontal(shown.iter().map(|_| Constraint::Ratio(1, n))).split(area);
    for (s, r) in shown.iter().zip(cols.iter()) {
        let lines = vec![
            Line::from(Span::styled(
                format!(" {}", s.short()),
                Style::new().fg(Color::Gray),
            )),
            Line::from(Span::styled(
                format!(" {}", counts[*s as usize]),
                status_style(*s).add_modifier(Modifier::BOLD),
            )),
        ];
        f.render_widget(Paragraph::new(lines), *r);
    }
}

fn stat_spans(counts: &[usize; 6], lead: bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if lead {
        spans.push(Span::raw(" "));
    }
    for s in shown_statuses(counts) {
        spans.push(Span::styled(format!("{} ", s.short()), status_style(s)));
        spans.push(Span::styled(
            format!("{}  ", counts[s as usize]),
            status_style(s).add_modifier(Modifier::BOLD),
        ));
    }
    spans
}

fn render_stats_inline(f: &mut Frame, area: Rect, app: &App, counts: &[usize; 6]) {
    let mut spans = stat_spans(counts, true);
    if app.filtered() {
        spans.push(Span::styled(
            format!("· {}", scope_label(app)),
            Style::new().fg(DIM),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// 경과 시간 표기: 실행 중이면 현재까지, 종료면 실행 시간.
fn elapsed(t: &Task, now_ms: i64) -> String {
    t.elapsed_ms(now_ms)
        .map(text::clock)
        .unwrap_or_else(|| "-".into())
}

/// 왼쪽 span들과 오른쪽 문자열을 주어진 너비에 맞춰 한 줄로 만든다.
fn justify(mut left: Vec<Span<'static>>, right: String, width: usize) -> Line<'static> {
    let lw: usize = left.iter().map(|s| text::width(&s.content)).sum();
    let rw = text::width(&right) + 1;
    let gap = width.saturating_sub(lw + rw);
    left.push(Span::raw(" ".repeat(gap)));
    left.push(Span::styled(
        format!("{right} "),
        Style::new().fg(Color::Gray),
    ));
    Line::from(left)
}

fn render_list(
    f: &mut Frame,
    area: Rect,
    app: &App,
    store: &Store,
    now_ms: i64,
    info: &UiInfo,
    two_line: bool,
) {
    if app.visible.is_empty() {
        let mut lines = vec![Line::from(Span::styled(
            " No tasks",
            Style::new().fg(Color::Gray),
        ))];
        if app.filtered() {
            lines.push(Line::from(Span::styled(
                format!(" {} · Esc clears filters", scope_label(app)),
                Style::new().fg(DIM),
            )));
        }
        f.render_widget(Paragraph::new(lines), area);
        return;
    }
    let w = area.width as usize;
    let narrow = w < 40;
    let items: Vec<ListItem> = app
        .visible
        .iter()
        .filter_map(|k| store.get(k))
        .map(|t| {
            let st = t.status();
            let kind = if narrow {
                &kind_label(t.kind)[..1]
            } else {
                kind_label(t.kind)
            };
            let kind_w = if narrow { 2 } else { 7 };
            let mut meta = vec![
                Span::styled(
                    format!(" {} {}", glyph(st, info.ascii), text::pad(st.short(), 5)),
                    status_style(st),
                ),
                Span::styled(text::pad(kind, kind_w), Style::new().fg(Color::Gray)),
            ];
            let el = elapsed(t, now_ms);
            let title = text::one_line(&t.title());
            let title = if title.is_empty() {
                "-".to_string()
            } else {
                title
            };
            let used = 1 + 2 + 5 + kind_w + text::width(&el) + 2;
            if two_line {
                // 전체 프로젝트를 볼 때는 같은 제목을 구분할 수 있도록 프로젝트를 보여준다.
                if app.project.is_none()
                    && let Some(p) = &t.project
                {
                    let pw = w.saturating_sub(used);
                    if pw >= 4 {
                        meta.push(Span::styled(text::truncate(p, pw), Style::new().fg(DIM)));
                    }
                }
                let title_line = Line::from(Span::raw(format!(
                    " {}",
                    text::truncate(&title, w.saturating_sub(2))
                )));
                ListItem::new(vec![justify(meta, el, w), title_line])
            } else {
                meta.push(Span::raw(text::truncate(&title, w.saturating_sub(used))));
                ListItem::new(justify(meta, el, w))
            }
        })
        .collect();
    let list =
        List::new(items).highlight_style(Style::new().bg(SELECTED_BG).add_modifier(Modifier::BOLD));
    let mut state = ListState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(list, area, &mut state);
}

/// 선택 Task 패널의 마지막 줄. 종료 요약 → Bash 출력 마지막 줄 → 상태 설명 순.
pub fn panel_summary(t: &Task) -> (&'static str, String) {
    if let Some(s) = t.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        return ("Summary", text::one_line(s));
    }
    if t.kind == TaskKind::Bash
        && let Some(p) = &t.output_file
        && let Some(tail) = read_tail(p, 2048)
        && let Some(last) = text::strip_ansi(&tail)
            .lines()
            .rev()
            .map(text::one_line)
            .find(|l| !l.is_empty())
    {
        return ("Output", last);
    }
    match t.status() {
        TaskStatus::Running => ("Summary", "Waiting for completion event".into()),
        TaskStatus::Unknown => (
            "Summary",
            t.unknown_reason
                .map(|r| r.describe().to_string())
                .unwrap_or_else(|| "-".into()),
        ),
        _ => ("Summary", "-".into()),
    }
}

fn render_panel(f: &mut Frame, area: Rect, task: Option<&Task>) {
    let w = area.width as usize;
    let label = Style::new().fg(Color::Gray);
    let row = |k: &str, v: String, style: Style| {
        let head = format!(" {k}: ");
        let room = w.saturating_sub(text::width(&head));
        Line::from(vec![
            Span::styled(head, label),
            Span::styled(text::truncate(&v, room), style),
        ])
    };
    let mut lines = vec![Line::from(Span::styled(
        " SELECTED TASK",
        Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
    ))];
    match task {
        None => lines.push(Line::from(Span::styled(" -", Style::new().fg(DIM)))),
        Some(t) => {
            let plain = Style::new();
            lines.push(row(
                "Project",
                t.project.clone().unwrap_or_else(|| "-".into()),
                plain,
            ));
            lines.push(row(
                "Model",
                t.model.clone().unwrap_or_else(|| "-".into()),
                plain,
            ));
            lines.push(row(
                "ID",
                format!(
                    "{} · session {}",
                    t.key.task_id,
                    text::short_session(&t.key.session)
                ),
                plain,
            ));
            let (k, v) = panel_summary(t);
            lines.push(row(k, v, Style::new().fg(Color::Gray)));
        }
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn render_footer(f: &mut Frame, area: Rect, app: &App, info: &UiInfo, detail: bool) {
    let dim = Style::new().fg(DIM);
    let notice = if let Some(e) = info.error {
        Some(Span::styled(
            text::truncate(&format!(" {}", text::one_line(e)), area.width as usize),
            Style::new().fg(Color::LightRed),
        ))
    } else {
        app.message
            .as_ref()
            .map(|m| Span::styled(format!(" {m}"), Style::new().fg(Color::Yellow)))
    };
    let (l1, l2) = if detail {
        (
            " Esc Close | PgUp/PgDn Scroll",
            " ↑↓ Select | r Refresh | q Quit",
        )
    } else {
        (
            " ↑↓ Select | a Active | p Project | t Type",
            " Tab Session | Enter Detail | r Refresh | q Quit",
        )
    };
    let w = area.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    if area.height >= 2 {
        lines.push(match notice {
            Some(n) => Line::from(n),
            None => Line::from(Span::styled(text::truncate(l1, w), dim)),
        });
        lines.push(Line::from(Span::styled(text::truncate(l2, w), dim)));
    } else {
        let joined = format!("{l1} |{l2}");
        let one = if w >= text::width(&joined) {
            joined
        } else if detail {
            " Esc PgUp/PgDn ↑↓ r q".to_string()
        } else {
            " ↑↓ a p t Tab Enter r q".to_string()
        };
        lines.push(match notice {
            Some(n) => Line::from(n),
            None => Line::from(Span::styled(text::truncate(&one, w), dim)),
        });
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn fmt_time(ms: Option<i64>) -> String {
    ms.and_then(|m| Local.timestamp_millis_opt(m).single())
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "-".into())
}

fn field<'a>(label: &'a str, value: String, style: Style) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{label}: "), Style::new().fg(Color::DarkGray)),
        Span::styled(value, style),
    ])
}

fn section(title: &str) -> Line<'_> {
    Line::from(Span::styled(
        format!("── {title} "),
        Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
    ))
}

/// 상세 보기 라인을 만든다(테스트 가능하도록 분리).
pub fn detail_lines(t: &Task, now_ms: i64) -> Vec<Line<'static>> {
    let st = t.status();
    let plain = Style::new();
    let mut lines = Vec::new();
    let mut status = st.to_string();
    if let Some(r) = t.unknown_reason.filter(|_| st == TaskStatus::Unknown) {
        status.push_str(&format!(" ({})", r.describe()));
    }
    lines.push(field("Status", status, status_style(st)));
    let mut kind = t.kind.label().to_string();
    if let Some(s) = &t.subagent_type {
        kind.push_str(&format!(" ({s})"));
    }
    lines.push(field("Kind", kind, plain));
    lines.push(field("Task ID", t.key.task_id.clone(), plain));
    lines.push(field("Session", t.key.session.clone(), plain));
    lines.push(field(
        "Project",
        t.project.clone().unwrap_or_else(|| "-".into()),
        plain,
    ));
    if let Some(c) = &t.cwd {
        lines.push(field("Cwd", c.clone(), plain));
    }
    if let Some(m) = &t.model {
        lines.push(field("Model", m.clone(), plain));
    }
    lines.push(field("Started", fmt_time(t.started_at), plain));
    lines.push(field("Ended", fmt_time(t.ended_at), plain));
    lines.push(field(
        "Elapsed",
        t.elapsed_ms(now_ms)
            .map(text::duration)
            .unwrap_or_else(|| "-".into()),
        plain,
    ));
    if let Some(tu) = &t.tool_use_id {
        lines.push(field("ToolUse ID", tu.clone(), plain));
    }
    if let Some(p) = &t.output_file {
        let exists = if p.exists() { "" } else { " (missing)" };
        lines.push(field(
            "Output file",
            format!("{}{exists}", p.display()),
            plain,
        ));
    }
    if t.notification_count > 1 {
        lines.push(field(
            "Notifications",
            t.notification_count.to_string(),
            plain,
        ));
    }
    if let Some(d) = &t.description {
        lines.push(field("Description", d.clone(), plain));
    }
    if let Some(c) = &t.command {
        lines.push(section("Command"));
        lines.extend(c.lines().map(|l| Line::from(l.to_string())));
    }
    if let Some(s) = &t.stop_message {
        lines.push(field("Stop", s.clone(), status_style(TaskStatus::Stopped)));
    }
    if let Some(s) = &t.summary {
        lines.push(section("Summary"));
        lines.extend(s.lines().map(|l| Line::from(l.to_string())));
    }
    if let Some(r) = &t.result {
        lines.push(section("Result"));
        lines.extend(r.lines().map(|l| Line::from(text::strip_ansi(l))));
    }
    if t.kind == TaskKind::Bash
        && let Some(p) = &t.output_file
        && let Some(tail) = read_tail(p, 4096)
    {
        let clean = text::strip_ansi(&tail);
        let all: Vec<&str> = clean.lines().collect();
        let start = all.len().saturating_sub(30);
        lines.push(section("Output (tail)"));
        if all.is_empty() {
            lines.push(Line::from(Span::styled(
                "(empty)",
                Style::new().fg(Color::DarkGray),
            )));
        }
        lines.extend(all[start..].iter().map(|l| Line::from(l.to_string())));
    }
    lines
}

fn render_detail(f: &mut Frame, area: Rect, app: &App, t: &Task, now_ms: i64, rule: Style) {
    let lines = detail_lines(t, now_ms);
    let max_scroll = (lines.len() as u16).saturating_sub(1);
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(rule)
        .title(format!(
            " Detail: {} · Esc close · PgUp/PgDn scroll ",
            t.key.task_id
        ));
    let p = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((app.detail_scroll.min(max_scroll), 0));
    f.render_widget(p, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TaskKey;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn buffer_text(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            let mut x = 0;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                s.push_str(sym);
                // 전각 문자 뒤의 연속 칸은 건너뛴다.
                x += text::width(sym).max(1) as u16;
            }
            s.push('\n');
        }
        s
    }

    fn sample_store() -> Store {
        use crate::parser::{Event, StartInfo};
        let mut st = Store::new(10);
        st.apply(
            Event::Started(StartInfo {
                kind: TaskKind::Agent,
                session: "1e461d7d-aaaa".into(),
                task_id: "ab2f6aae8681ef95f".into(),
                tool_use_id: Some("toolu_1".into()),
                ts: Some(0),
                description: Some("리뷰 점수탭 페이징 건수 수정 작업 아주 긴 설명".into()),
                model: Some("claude-opus-5-5".into()),
                output_file: None,
                output_authoritative: false,
                cwd: Some("/home/user/프로젝트".into()),
                project: Some("프로젝트".into()),
            }),
            "1e461d7d-aaaa",
        );
        st
    }

    fn draw(app: &App, st: &Store, w: u16, h: u16, now: i64, ascii: bool) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let info = UiInfo {
            files: 3,
            watching: true,
            error: None,
            ascii,
        };
        term.draw(|f| render(f, app, st, now, &info)).unwrap();
        buffer_text(&term)
    }

    #[test]
    fn renders_in_narrow_and_wide_panels() {
        let st = sample_store();
        let mut app = App::new();
        app.rebuild(&st);
        for (w, h) in [
            (30u16, 8u16),
            (50, 14),
            (80, 20),
            (80, 26),
            (100, 40),
            (140, 30),
        ] {
            let s = draw(&app, &st, w, h, 65_000, false);
            assert!(s.contains("RUN"), "{w}x{h}:\n{s}");
            assert!(s.contains("01:05"), "{w}x{h}:\n{s}");
            assert!(s.contains("LIVE"), "{w}x{h}:\n{s}");
        }
    }

    #[test]
    fn full_layout_matches_design_sections() {
        let st = sample_store();
        let mut app = App::new();
        app.rebuild(&st);
        let s = draw(&app, &st, 90, 34, 65_000, false);
        for want in [
            "CLAUDE TASK MONITOR",
            "ALL PROJECTS · AUTO REFRESH",
            "DONE",
            "STOP",
            "● RUN",
            "AGENT",
            "SELECTED TASK",
            "Project: 프로젝트",
            "Model: claude-opus-5-5",
            "ID: ab2f6aae8681ef95f",
            "Summary: Waiting for completion event",
            "Tab Session | Enter Detail",
        ] {
            assert!(s.contains(want), "missing {want:?}:\n{s}");
        }
        // KILL/UNK는 0이면 숨긴다.
        assert!(!s.contains("KILL"), "{s}");
    }

    #[test]
    fn compact_and_tiny_drop_sections() {
        let st = sample_store();
        let mut app = App::new();
        app.rebuild(&st);
        let compact = draw(&app, &st, 80, 20, 65_000, false);
        assert!(!compact.contains("SELECTED TASK"), "{compact}");
        assert!(compact.contains("RUN 1"), "{compact}");
        let with_panel = draw(&app, &st, 80, 26, 65_000, false);
        assert!(with_panel.contains("SELECTED TASK"), "{with_panel}");
        let tiny = draw(&app, &st, 50, 10, 65_000, true);
        assert!(tiny.contains("CTM"), "{tiny}");
        assert!(tiny.contains("* RUN"), "{tiny}");
        assert!(!tiny.contains('●'), "{tiny}");
    }

    #[test]
    fn scope_label_reflects_filters() {
        let st = sample_store();
        let mut app = App::new();
        app.rebuild(&st);
        assert_eq!(scope_label(&app), "ALL PROJECTS · AUTO REFRESH");
        app.project = Some("demo".into());
        app.session = Some("1e461d7d-aaaa".into());
        app.active_only = true;
        app.kind = Some(TaskKind::Bash);
        assert_eq!(
            scope_label(&app),
            "PROJECT demo · SESSION 1e461d7d · ACTIVE · BASH"
        );
    }

    #[test]
    fn detail_view_shows_fields() {
        let st = sample_store();
        let mut app = App::new();
        app.rebuild(&st);
        app.detail = true;
        let s = draw(&app, &st, 60, 30, 1000, false);
        assert!(s.contains("ab2f6aae8681ef95f"), "{s}");
        assert!(s.contains("Esc Close"), "{s}");
        let t = st
            .get(&TaskKey::new("1e461d7d-aaaa", "ab2f6aae8681ef95f"))
            .unwrap();
        let lines = detail_lines(t, 1000);
        assert!(
            lines
                .iter()
                .any(|l| l.to_string().contains("claude-opus-5-5"))
        );
    }
}

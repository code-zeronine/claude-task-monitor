//! TUI 상태(범위/필터, 선택, 상세 보기)와 키 처리.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::model::{Task, TaskKey, TaskKind};
use crate::state::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    Refresh,
}

pub struct App {
    /// 실행 중 Task만 표시(`a`).
    pub active_only: bool,
    /// 종류 필터(`t`): None = 전체.
    pub kind: Option<TaskKind>,
    /// 프로젝트 범위(`p`): None = 전체 프로젝트.
    pub project: Option<String>,
    /// 세션 범위(`Tab`): None = 전체 세션. 프로젝트 범위 안에서 순환한다.
    pub session: Option<String>,
    /// 순환 후보(rebuild 때 갱신). 프로젝트는 이름순, 세션은 최근 시작 순.
    pub projects: Vec<String>,
    pub sessions: Vec<String>,
    pub visible: Vec<TaskKey>,
    pub selected: usize,
    selected_key: Option<TaskKey>,
    /// 선택이 맨 위(최신) Task를 따라가는지. 사용자가 다른 항목을 고르면 끄고,
    /// 맨 위로 돌아오거나 필터를 바꾸면 다시 켠다.
    /// 끄지 않으면 새 Task가 위에 쌓일 때 예전 선택을 보이게 하려고 목록이 스크롤되어
    /// 최신 Task가 화면 위로 밀려 보이지 않는다.
    follow: bool,
    pub detail: bool,
    pub detail_scroll: u16,
    pub message: Option<String>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

/// None → list[0] → … → list[n-1] → None 순으로 순환한다.
fn cycle(cur: &Option<String>, list: &[String], forward: bool) -> Option<String> {
    if list.is_empty() {
        return None;
    }
    let n = list.len() as isize;
    // None을 위치 -1로 본다. 목록에서 사라진 값도 None처럼 처음부터 순환.
    let pos = cur
        .as_ref()
        .and_then(|c| list.iter().position(|v| v == c))
        .map(|i| i as isize)
        .unwrap_or(-1);
    let next = if forward { pos + 1 } else { pos - 1 };
    let next = if next < -1 { n - 1 } else { next };
    if next == -1 || next >= n {
        None
    } else {
        Some(list[next as usize].clone())
    }
}

impl App {
    pub fn new() -> Self {
        App {
            active_only: false,
            kind: None,
            project: None,
            session: None,
            projects: Vec::new(),
            sessions: Vec::new(),
            visible: Vec::new(),
            selected: 0,
            selected_key: None,
            follow: true,
            detail: false,
            detail_scroll: 0,
            message: None,
        }
    }

    /// 프로젝트/세션 범위에 드는지(카운터 집계 기준).
    pub fn in_scope(&self, t: &Task) -> bool {
        self.project
            .as_ref()
            .is_none_or(|p| t.project.as_deref() == Some(p.as_str()))
            && self.session.as_ref().is_none_or(|s| &t.key.session == s)
    }

    /// 범위 + 실행 중/종류 필터를 모두 통과하는지(목록 표시 기준).
    pub fn matches(&self, t: &Task) -> bool {
        self.in_scope(t)
            && (!self.active_only || t.is_running())
            && self.kind.is_none_or(|k| t.kind == k)
    }

    /// 필터가 하나라도 걸려 있는지.
    pub fn filtered(&self) -> bool {
        self.active_only || self.kind.is_some() || self.project.is_some() || self.session.is_some()
    }

    /// 필터/정렬을 적용해 표시 목록을 다시 만든다. 선택된 Task는 가능한 유지한다.
    /// 정렬: 실행 중(최근 시작 순) → 나머지(최근 종료/활동 순).
    pub fn rebuild(&mut self, store: &Store) {
        let mut projects: Vec<String> = store.tasks().filter_map(|t| t.project.clone()).collect();
        projects.sort();
        projects.dedup();
        self.projects = projects;

        // 세션별 최근 시작 시각(내림차순), 프로젝트 범위 안에서만.
        let mut latest: Vec<(String, i64)> = Vec::new();
        for t in store.tasks().filter(|t| {
            self.project
                .as_ref()
                .is_none_or(|p| t.project.as_deref() == Some(p.as_str()))
        }) {
            let ts = t.started_at.unwrap_or_else(|| t.sort_time());
            match latest.iter_mut().find(|(s, _)| s == &t.key.session) {
                Some(e) => e.1 = e.1.max(ts),
                None => latest.push((t.key.session.clone(), ts)),
            }
        }
        latest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.sessions = latest.into_iter().map(|(s, _)| s).collect();

        let mut items: Vec<&Task> = store.tasks().filter(|t| self.matches(t)).collect();
        items.sort_by(|a, b| {
            b.is_running()
                .cmp(&a.is_running())
                .then_with(|| {
                    if a.is_running() {
                        b.started_at.cmp(&a.started_at)
                    } else {
                        b.sort_time().cmp(&a.sort_time())
                    }
                })
                .then_with(|| a.key.cmp(&b.key))
        });
        self.visible = items.into_iter().map(|t| t.key.clone()).collect();
        // 상세 보기 중에는 보고 있는 Task를 바꾸지 않는다.
        if self.follow && !self.detail && !self.visible.is_empty() {
            self.selected = 0;
            self.selected_key = Some(self.visible[0].clone());
            return;
        }
        if let Some(k) = &self.selected_key
            && let Some(i) = self.visible.iter().position(|v| v == k)
        {
            self.selected = i;
            return;
        }
        if self.visible.is_empty() {
            self.selected = 0;
            self.selected_key = None;
        } else {
            self.selected = self.selected.min(self.visible.len() - 1);
            self.selected_key = Some(self.visible[self.selected].clone());
        }
    }

    pub fn selected_key(&self) -> Option<&TaskKey> {
        self.selected_key.as_ref()
    }

    fn select(&mut self, idx: usize) {
        if self.visible.is_empty() {
            return;
        }
        let idx = idx.min(self.visible.len() - 1);
        if idx != self.selected {
            self.detail_scroll = 0;
        }
        self.selected = idx;
        self.selected_key = Some(self.visible[idx].clone());
        self.follow = idx == 0;
    }

    /// 필터 변경 후 기존 선택이 사라지면 맨 위로(선택 유지는 rebuild가 처리).
    fn filter_changed(&mut self) {
        self.selected = 0;
        self.follow = true;
    }

    fn cycle_project(&mut self, forward: bool) {
        self.project = cycle(&self.project, &self.projects, forward);
        // 세션 후보는 프로젝트에 따라 달라지므로 초기화.
        self.session = None;
        self.filter_changed();
    }

    fn cycle_session(&mut self, forward: bool) {
        self.session = cycle(&self.session, &self.sessions, forward);
        self.filter_changed();
    }

    fn cycle_kind(&mut self) {
        self.kind = match self.kind {
            None => Some(TaskKind::Agent),
            Some(TaskKind::Agent) => Some(TaskKind::Bash),
            Some(_) => None,
        };
        self.filter_changed();
    }

    fn clear_filters(&mut self) {
        self.active_only = false;
        self.kind = None;
        self.project = None;
        self.session = None;
        self.filter_changed();
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
            return Action::Quit;
        }
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Char('r') => return Action::Refresh,
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.select(self.selected + 1),
            KeyCode::Home | KeyCode::Char('g') => self.select(0),
            KeyCode::End | KeyCode::Char('G') => self.select(usize::MAX),
            KeyCode::Tab => self.cycle_session(true),
            KeyCode::BackTab => self.cycle_session(false),
            KeyCode::Char('p') => self.cycle_project(true),
            KeyCode::Char('P') => self.cycle_project(false),
            KeyCode::Char('t') => self.cycle_kind(),
            KeyCode::Char('a') => {
                self.active_only = !self.active_only;
                self.filter_changed();
            }
            KeyCode::Enter => {
                self.detail = !self.detail;
                self.detail_scroll = 0;
            }
            KeyCode::Esc => {
                if self.detail {
                    self.detail = false;
                } else {
                    self.clear_filters();
                }
            }
            KeyCode::PageDown => self.detail_scroll = self.detail_scroll.saturating_add(5),
            KeyCode::PageUp => self.detail_scroll = self.detail_scroll.saturating_sub(5),
            _ => {}
        }
        Action::None
    }
}

/// 출력 파일 끝부분(최대 `max_bytes`)을 읽는다. 파일이 없으면 None.
pub fn read_tail(path: &Path, max_bytes: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.take(max_bytes).read_to_end(&mut buf).ok()?;
    let mut s = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        // 잘린 첫 줄은 버린다.
        if let Some(i) = s.find('\n') {
            s.drain(..=i);
        }
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TaskStatus;
    use crate::parser::{EndInfo, Event, StartInfo};
    use ratatui::crossterm::event::KeyEvent;

    fn start(st: &mut Store, session: &str, id: &str, kind: TaskKind, ts: i64, project: &str) {
        st.apply(
            Event::Started(StartInfo {
                kind,
                session: session.into(),
                task_id: id.into(),
                tool_use_id: None,
                ts: Some(ts),
                description: None,
                model: None,
                output_file: None,
                output_authoritative: false,
                cwd: None,
                project: Some(project.into()),
            }),
            session,
        );
    }

    fn store() -> Store {
        let mut st = Store::new(100);
        start(&mut st, "s", "a1", TaskKind::Agent, 100, "alpha");
        start(&mut st, "s", "b1", TaskKind::Bash, 200, "alpha");
        start(&mut st, "s", "b2", TaskKind::Bash, 300, "alpha");
        st.apply(
            Event::Ended(EndInfo {
                session: "s".into(),
                task_id: "b2".into(),
                tool_use_id: None,
                ts: Some(400),
                status: TaskStatus::Completed,
                summary: None,
                result: None,
                output_file: None,
                stop_message: None,
                task_type: None,
                command: None,
                from_notification: true,
            }),
            "s",
        );
        st
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn ids(app: &App) -> Vec<&str> {
        app.visible.iter().map(|k| k.task_id.as_str()).collect()
    }

    #[test]
    fn filters_and_sorting() {
        let st = store();
        let mut app = App::new();
        app.rebuild(&st);
        assert_eq!(ids(&app), ["b1", "a1", "b2"]);
        app.on_key(key(KeyCode::Char('a')));
        app.rebuild(&st);
        assert_eq!(app.visible.len(), 2);
        app.on_key(key(KeyCode::Char('t')));
        app.rebuild(&st);
        assert_eq!(app.kind, Some(TaskKind::Agent));
        assert_eq!(ids(&app), ["a1"]);
        app.on_key(key(KeyCode::Char('t')));
        app.rebuild(&st);
        assert_eq!(ids(&app), ["b1"]);
        app.on_key(key(KeyCode::Char('t')));
        assert_eq!(app.kind, None);
        app.on_key(key(KeyCode::Esc));
        app.rebuild(&st);
        assert!(!app.filtered());
        assert_eq!(app.visible.len(), 3);
    }

    #[test]
    fn project_and_session_cycle() {
        let mut st = store();
        start(&mut st, "s2", "x1", TaskKind::Bash, 500, "beta");
        start(&mut st, "s3", "y1", TaskKind::Agent, 600, "alpha");
        let mut app = App::new();
        app.rebuild(&st);
        assert_eq!(app.projects, ["alpha", "beta"]);
        // 최근 시작 순.
        assert_eq!(app.sessions, ["s3", "s2", "s"]);

        app.on_key(key(KeyCode::Char('p')));
        app.rebuild(&st);
        assert_eq!(app.project.as_deref(), Some("alpha"));
        assert_eq!(app.sessions, ["s3", "s"]);
        assert_eq!(app.visible.len(), 4);

        app.on_key(key(KeyCode::Tab));
        app.rebuild(&st);
        assert_eq!(app.session.as_deref(), Some("s3"));
        assert_eq!(ids(&app), ["y1"]);
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.session, None);
        app.on_key(key(KeyCode::BackTab));
        assert_eq!(app.session.as_deref(), Some("s"));

        // 프로젝트를 바꾸면 세션 범위는 초기화된다.
        app.on_key(key(KeyCode::Char('p')));
        app.rebuild(&st);
        assert_eq!(app.project.as_deref(), Some("beta"));
        assert_eq!(app.session, None);
        assert_eq!(ids(&app), ["x1"]);
        app.on_key(key(KeyCode::Char('p')));
        assert_eq!(app.project, None);
        app.on_key(key(KeyCode::Char('P')));
        assert_eq!(app.project.as_deref(), Some("beta"));
    }

    #[test]
    fn selection_and_quit() {
        let st = store();
        let mut app = App::new();
        app.rebuild(&st);
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected_key().unwrap().task_id, "a1");
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected, 2);
        app.on_key(key(KeyCode::Enter));
        assert!(app.detail);
        app.on_key(key(KeyCode::Esc));
        assert!(!app.detail);
        assert_eq!(app.on_key(key(KeyCode::Char('q'))), Action::Quit);
        assert_eq!(
            app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
        assert_eq!(app.on_key(key(KeyCode::Char('r'))), Action::Refresh);
    }

    #[test]
    fn selection_follows_newest_until_user_picks() {
        let mut st = store();
        let mut app = App::new();
        app.rebuild(&st);
        assert_eq!(app.selected_key().unwrap().task_id, "b1");
        // 새 Task가 위에 추가되면 선택도 맨 위를 따라간다.
        // (예전 선택에 고정되면 좁은 패널에서 최신 Task가 화면 위로 밀려 보이지 않았다.)
        start(&mut st, "s", "b3", TaskKind::Bash, 500, "alpha");
        app.rebuild(&st);
        assert_eq!(app.selected, 0);
        assert_eq!(app.selected_key().unwrap().task_id, "b3");
        // 사용자가 직접 고르면 그 Task를 유지한다.
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected_key().unwrap().task_id, "b1");
        start(&mut st, "s", "b4", TaskKind::Bash, 600, "alpha");
        app.rebuild(&st);
        assert_eq!(app.selected_key().unwrap().task_id, "b1");
        // 맨 위로 돌아가면 다시 따라간다.
        app.on_key(key(KeyCode::Home));
        start(&mut st, "s", "b5", TaskKind::Bash, 700, "alpha");
        app.rebuild(&st);
        assert_eq!(app.selected_key().unwrap().task_id, "b5");
        // 상세 보기 중에는 보고 있는 Task를 바꾸지 않고, 닫으면 다시 따라간다.
        app.on_key(key(KeyCode::Enter));
        start(&mut st, "s", "b6", TaskKind::Bash, 800, "alpha");
        app.rebuild(&st);
        assert_eq!(app.selected_key().unwrap().task_id, "b5");
        app.on_key(key(KeyCode::Esc));
        app.rebuild(&st);
        assert_eq!(app.selected_key().unwrap().task_id, "b6");
        // 필터를 바꾸면 맨 위부터 다시 따라간다.
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Char('t')));
        app.rebuild(&st);
        assert_eq!(app.selected_key().unwrap().task_id, "a1");
    }
}

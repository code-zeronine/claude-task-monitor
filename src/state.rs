//! 이벤트 병합 및 상태 관리.
//!
//! 규칙 요약
//! - 키: (Session ID, Task ID). ToolUse ID가 같으면 같은 Task로 연결한다.
//! - 종료가 시작보다 먼저 도착해도 이후 시작 정보와 병합한다.
//! - 중복 종료 알림은 최초(가장 이른) 종료 시각을 덮어쓰지 않는다.
//! - TaskStop(Stopped)은 뒤따르는 killed 알림보다 우선한다.
//! - 종료 이벤트가 없는 Task는 활동 증거가 있을 때만 Running으로 본다.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::model::{Task, TaskKey, TaskKind, TaskStatus, UnknownReason};
use crate::parser::{EndInfo, Event, StartInfo, ToolCall};

/// 파일 시스템 조회 추상화(테스트 대체용).
pub trait FsProbe {
    /// 파일 수정 시각(epoch ms). 파일이 없으면 None.
    fn mtime_ms(&self, path: &Path) -> Option<i64>;
}

/// 실제 파일 시스템.
pub struct RealFs;

impl FsProbe for RealFs {
    fn mtime_ms(&self, path: &Path) -> Option<i64> {
        let meta = std::fs::metadata(path).ok()?;
        let t = meta.modified().ok()?;
        let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(d.as_millis() as i64)
    }
}

/// 상태 판정 파라미터.
#[derive(Debug, Clone, Copy)]
pub struct Liveness {
    /// 이 시간 동안 활동이 없으면 Unknown 처리.
    pub stale_ms: i64,
    /// 시작 직후 출력 파일이 아직 없을 수 있는 유예 시간.
    pub grace_ms: i64,
}

impl Default for Liveness {
    fn default() -> Self {
        Liveness {
            stale_ms: 60 * 60 * 1000,
            grace_ms: 30 * 1000,
        }
    }
}

/// `tasks/{id}.output` 파일 관찰 결과.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputSeen {
    /// 경로의 세션 디렉터리.
    pub session: String,
    pub task_id: String,
    pub path: PathBuf,
    /// 파일 생성 시각(없으면 수정 시각) epoch ms = 실제 시작 시각 근사.
    pub created_ms: i64,
}

/// 출력 파일만 있는 Task를 보여주기 전 최소 경과 시간.
/// 포그라운드 명령도 실행 중에는 출력 파일을 만들므로 짧은 명령은 걸러낸다.
pub const PROVISIONAL_MIN_AGE_MS: i64 = 3000;

/// 출력 파일만으로 감지된 Task의 설명(로그가 기록되면 실제 명령으로 바뀐다).
pub const PROVISIONAL_TITLE: &str = "(백그라운드 명령 · 로그 기록 대기)";

const MAX_CALLS: usize = 50_000;
const MAX_EVICTED: usize = 10_000;

pub struct Store {
    tasks: HashMap<TaskKey, Task>,
    by_tool_use: HashMap<String, TaskKey>,
    calls: HashMap<String, ToolCall>,
    evicted: HashSet<TaskKey>,
    evicted_order: VecDeque<TaskKey>,
    session_activity: HashMap<String, i64>,
    /// Agent ID → (전사 파일 첫 레코드 시각, 마지막 레코드 시각)
    agent_activity: HashMap<String, (i64, i64)>,
    /// 세션 → 프로젝트 이름(출력 파일로만 감지된 Task 표시용).
    session_project: HashMap<String, String>,
    max_finished: usize,
    /// 종료(또는 Unknown) 후 이 시간(ms)이 지난 Task는 제외한다. None이면 제한 없음.
    keep_finished_ms: Option<i64>,
    generation: u64,
}

impl Store {
    pub fn new(max_finished: usize) -> Self {
        Store {
            tasks: HashMap::new(),
            by_tool_use: HashMap::new(),
            calls: HashMap::new(),
            evicted: HashSet::new(),
            evicted_order: VecDeque::new(),
            session_activity: HashMap::new(),
            agent_activity: HashMap::new(),
            session_project: HashMap::new(),
            max_finished,
            keep_finished_ms: None,
            generation: 0,
        }
    }

    /// 종료 Task 보관 시간(ms)을 정한다. None이면 시간 제한 없음(개수 한도만 적용).
    pub fn set_keep_finished(&mut self, ms: Option<i64>) {
        self.keep_finished_ms = ms;
    }

    pub fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.tasks.values()
    }

    pub fn get(&self, key: &TaskKey) -> Option<&Task> {
        self.tasks.get(key)
    }

    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// 변경될 때마다 증가하는 세대 번호.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// JSONL 파일 활동(수정 시각)을 세션 단위로 기록한다.
    pub fn note_activity(&mut self, file_session: &str, mtime_ms: i64) {
        let e = self
            .session_activity
            .entry(file_session.to_string())
            .or_insert(mtime_ms);
        if mtime_ms > *e {
            *e = mtime_ms;
        }
    }

    /// Agent 전사 파일(`subagents/agent-{id}.jsonl`)의 레코드 시각 범위를 기록한다.
    /// REPL 모드에서는 `async_launched` 결과가 turn 종료 시각으로 늦게 기록되므로,
    /// 전사 파일의 첫 레코드를 실제 시작 시각으로 사용한다.
    pub fn note_agent_activity(&mut self, agent_id: &str, first: i64, last: i64) {
        let e = self
            .agent_activity
            .entry(agent_id.to_string())
            .or_insert((first, last));
        e.0 = e.0.min(first);
        e.1 = e.1.max(last);
        let first = e.0;
        for t in self.tasks.values_mut() {
            if t.kind == TaskKind::Agent && t.key.task_id == agent_id {
                t.started_at = Some(t.started_at.map_or(first, |s| s.min(first)));
                self.generation += 1;
            }
        }
    }

    /// 세션의 프로젝트 이름을 기록한다(이미 있으면 유지).
    pub fn note_session_project(&mut self, session: &str, project: &str) {
        if project.is_empty() || self.session_project.contains_key(session) {
            return;
        }
        self.session_project
            .insert(session.to_string(), project.to_string());
        for t in self.tasks.values_mut() {
            if t.provisional && t.project.is_none() && t.key.session == session {
                t.project = Some(project.to_string());
                self.generation += 1;
            }
        }
    }

    /// Task 출력 파일 관찰을 반영한다.
    ///
    /// - 이미 아는 Task: 파일 생성 시각으로 시작 시각을 보정한다(REPL 모드에서는 시작 레코드가
    ///   turn 종료 시각으로 늦게 기록되어 경과 시간이 짧게 보인다).
    /// - 모르는 Bash Task(`b…`): 로그가 기록되기 전이므로 임시(provisional) Running Task로 만든다.
    ///   Agent는 `subagents/*.meta.json`으로 이미 감지하므로 만들지 않는다.
    pub fn note_output(&mut self, o: OutputSeen, now_ms: i64) {
        let key = self.resolve(&o.session, &o.task_id, None);
        if self.evicted.contains(&key) {
            return;
        }
        if let Some(task) = self.tasks.get_mut(&key) {
            let mut changed = false;
            if task.kind != TaskKind::Agent && task.started_at.is_none_or(|s| o.created_ms < s) {
                task.started_at = Some(o.created_ms);
                changed = true;
            }
            if !task.output_authoritative {
                task.output_file = Some(o.path);
                task.output_authoritative = true;
                changed = true;
            }
            if changed {
                self.generation += 1;
            }
            return;
        }
        if !o.task_id.starts_with('b') || now_ms - o.created_ms < PROVISIONAL_MIN_AGE_MS {
            return;
        }
        let mut task = Task::new(key.clone(), TaskKind::Bash);
        task.provisional = true;
        task.description = Some(PROVISIONAL_TITLE.to_string());
        task.started_at = Some(o.created_ms);
        task.output_file = Some(o.path);
        task.output_authoritative = true;
        task.project = self.session_project.get(&o.session).cloned();
        self.tasks.insert(key, task);
        self.generation += 1;
    }

    /// 이벤트 하나를 반영한다. `file_session`은 이벤트가 기록된 파일의 세션.
    pub fn apply(&mut self, ev: Event, file_session: &str) {
        match ev {
            Event::Started(s) => self.apply_start(s, file_session),
            Event::Ended(e) => self.apply_end(e, file_session),
            Event::Call(c) => self.apply_call(c),
        }
    }

    fn resolve(&self, session: &str, task_id: &str, tool_use_id: Option<&str>) -> TaskKey {
        if let Some(k) = tool_use_id.and_then(|t| self.by_tool_use.get(t)) {
            return k.clone();
        }
        let exact = TaskKey::new(session, task_id);
        if self.tasks.contains_key(&exact) || self.evicted.contains(&exact) {
            return exact;
        }
        // 세션이 다르게 기록된 경우: 같은 Task ID가 하나뿐이면 그것과 병합.
        let mut same = self.tasks.keys().filter(|k| k.task_id == task_id);
        if let (Some(k), None) = (same.next(), same.next()) {
            return k.clone();
        }
        exact
    }

    fn touch_seen(task: &mut Task, file_session: &str) {
        if !task.seen_in.iter().any(|s| s == file_session) {
            task.seen_in.push(file_session.to_string());
        }
    }

    fn apply_start(&mut self, s: StartInfo, file_session: &str) {
        let key = self.resolve(&s.session, &s.task_id, s.tool_use_id.as_deref());
        if self.evicted.contains(&key) {
            return;
        }
        let call = s
            .tool_use_id
            .as_ref()
            .and_then(|t| self.calls.get(t))
            .cloned();
        if let Some(p) = &s.project
            && !self.session_project.contains_key(&s.session)
        {
            self.session_project.insert(s.session.clone(), p.clone());
        }
        let task = self
            .tasks
            .entry(key.clone())
            .or_insert_with(|| Task::new(key.clone(), s.kind));
        task.kind = s.kind;
        if task.provisional {
            // 임시 Task의 추정값보다 로그 기록을 우선한다.
            task.provisional = false;
            task.description = None;
            if s.project.is_some() {
                task.project = s.project.clone();
            }
        }
        task.started_at = match (task.started_at, s.ts) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if task.kind == TaskKind::Agent
            && let Some((first, _)) = self.agent_activity.get(&task.key.task_id)
        {
            task.started_at = Some(task.started_at.map_or(*first, |s| s.min(*first)));
        }
        fill(&mut task.description, s.description);
        // resolvedModel(실제 모델)이 호출 인자의 model 별칭보다 우선한다.
        if s.model.is_some() {
            task.model = s.model;
        }
        fill(&mut task.cwd, s.cwd);
        fill(&mut task.project, s.project);
        // 로그에 직접 기록된(공식) 경로가 추정 경로보다 우선한다.
        if !task.output_authoritative
            && (s.output_authoritative || task.output_file.is_none())
            && let Some(p) = s.output_file
        {
            task.output_file = Some(p);
            task.output_authoritative = s.output_authoritative;
        }
        if let Some(t) = &s.tool_use_id {
            fill(&mut task.tool_use_id, Some(t.clone()));
            self.by_tool_use.insert(t.clone(), key.clone());
        }
        if let Some(c) = call {
            merge_call(task, &c);
        }
        Self::touch_seen(task, file_session);
        self.generation += 1;
    }

    fn apply_end(&mut self, e: EndInfo, file_session: &str) {
        let key = self.resolve(&e.session, &e.task_id, e.tool_use_id.as_deref());
        if self.evicted.contains(&key) {
            return;
        }
        let kind = guess_kind(&e);
        let task = self
            .tasks
            .entry(key.clone())
            .or_insert_with(|| Task::new(key.clone(), kind));
        if task.kind == TaskKind::Unknown {
            task.kind = kind;
        }
        if task.provisional {
            task.provisional = false;
            task.description = None;
        }
        if e.from_notification {
            task.notification_count += 1;
        }
        let new_status = e.status;
        match (task.ended_at, task.end_status) {
            (_, None) => {
                task.ended_at = e.ts;
                task.end_status = Some(new_status);
            }
            (prev_ts, Some(prev)) => {
                let earlier = matches!((e.ts, prev_ts), (Some(n), Some(p)) if n < p)
                    || (prev_ts.is_none() && e.ts.is_some());
                if earlier {
                    task.ended_at = e.ts;
                }
                task.end_status = Some(
                    if prev == TaskStatus::Stopped || new_status == TaskStatus::Stopped {
                        TaskStatus::Stopped
                    } else if earlier {
                        new_status
                    } else {
                        prev
                    },
                );
            }
        }
        fill(&mut task.summary, e.summary);
        fill(&mut task.result, e.result);
        fill(&mut task.stop_message, e.stop_message);
        fill(&mut task.command, e.command);
        if task.command.is_none() {
            task.command = task.summary.as_deref().and_then(command_from_summary);
        }
        if let Some(p) = e.output_file
            && !task.output_authoritative
        {
            task.output_file = Some(p);
            task.output_authoritative = true;
        }
        if let Some(t) = &e.tool_use_id {
            fill(&mut task.tool_use_id, Some(t.clone()));
            self.by_tool_use.insert(t.clone(), key.clone());
            if let Some(c) = self.calls.get(t) {
                merge_call(task, c);
            }
        }
        Self::touch_seen(task, file_session);
        self.generation += 1;
        self.enforce_cap();
    }

    fn apply_call(&mut self, c: ToolCall) {
        if let Some(key) = self.by_tool_use.get(&c.tool_use_id)
            && let Some(task) = self.tasks.get_mut(key)
        {
            merge_call(task, &c);
            self.generation += 1;
        }
        if self.calls.len() >= MAX_CALLS {
            self.calls.clear();
        }
        self.calls.insert(c.tool_use_id.clone(), c);
    }

    /// 종료 이벤트가 없는 Task의 생존 여부를 다시 판정하고 보관 한도를 적용한다.
    pub fn refresh(&mut self, now_ms: i64, live: Liveness, fs: &dyn FsProbe) {
        // 출력 파일이 사라진 임시 Task는 포그라운드 명령(끝나면 출력 파일이 삭제됨)이었으므로 버린다.
        let before = self.tasks.len();
        self.tasks.retain(|_, t| {
            !t.provisional
                || t.output_file
                    .as_deref()
                    .is_some_and(|p| fs.mtime_ms(p).is_some())
        });
        if self.tasks.len() != before {
            self.generation += 1;
        }
        for task in self.tasks.values_mut() {
            if task.end_status.is_some() {
                task.unknown_reason = None;
                continue;
            }
            let Some(start) = task.started_at else {
                task.live = false;
                task.unknown_reason = Some(UnknownReason::NoStart);
                continue;
            };
            let mut last = start;
            for s in &task.seen_in {
                if let Some(a) = self.session_activity.get(s) {
                    last = last.max(*a);
                }
            }
            if task.kind == TaskKind::Agent
                && let Some((_, a)) = self.agent_activity.get(&task.key.task_id)
            {
                last = last.max(*a);
            }
            let out_mtime = task.output_file.as_deref().and_then(|p| fs.mtime_ms(p));
            if let Some(m) = out_mtime {
                last = last.max(m);
            }
            task.last_activity = Some(last);
            let (alive, reason) = if task.output_authoritative
                && task.output_file.is_some()
                && out_mtime.is_none()
                && now_ms - start > live.grace_ms
            {
                (false, Some(UnknownReason::OutputMissing))
            } else if now_ms - last > live.stale_ms {
                (false, Some(UnknownReason::Stale))
            } else {
                (true, None)
            };
            if alive != task.live || reason != task.unknown_reason {
                self.generation += 1;
            }
            task.live = alive;
            task.unknown_reason = reason;
        }
        self.expire_finished(now_ms);
        self.enforce_cap();
    }

    /// 종료(또는 Unknown) 후 보관 시간이 지난 Task를 제외한다. 실행 중 Task는 유지한다.
    fn expire_finished(&mut self, now_ms: i64) {
        let Some(keep) = self.keep_finished_ms else {
            return;
        };
        let expired: Vec<TaskKey> = self
            .tasks
            .values()
            .filter(|t| !t.is_running() && now_ms - t.sort_time() > keep)
            .map(|t| t.key.clone())
            .collect();
        if expired.is_empty() {
            return;
        }
        for key in expired {
            self.evict(key);
        }
        self.trim_evicted();
        self.generation += 1;
    }

    /// Task를 제거하고, 이후 같은 Task의 늦은(중복) 이벤트를 무시하도록 기록한다.
    fn evict(&mut self, key: TaskKey) {
        if let Some(t) = self.tasks.remove(&key)
            && let Some(tu) = t.tool_use_id
        {
            self.by_tool_use.remove(&tu);
        }
        if self.evicted.insert(key.clone()) {
            self.evicted_order.push_back(key);
        }
    }

    fn trim_evicted(&mut self) {
        while self.evicted_order.len() > MAX_EVICTED {
            if let Some(k) = self.evicted_order.pop_front() {
                self.evicted.remove(&k);
            }
        }
    }

    /// 종료(또는 Unknown) Task가 한도를 넘으면 오래된 것부터 제거한다.
    fn enforce_cap(&mut self) {
        let mut finished: Vec<(i64, TaskKey)> = self
            .tasks
            .values()
            .filter(|t| !t.is_running())
            .map(|t| (t.sort_time(), t.key.clone()))
            .collect();
        if finished.len() <= self.max_finished {
            return;
        }
        finished.sort();
        let excess = finished.len() - self.max_finished;
        for (_, key) in finished.into_iter().take(excess) {
            self.evict(key);
        }
        self.trim_evicted();
        self.generation += 1;
    }
}

fn fill<T>(slot: &mut Option<T>, v: Option<T>) {
    if slot.is_none() {
        *slot = v;
    }
}

fn merge_call(task: &mut Task, c: &ToolCall) {
    fill(&mut task.command, c.command.clone());
    fill(&mut task.description, c.description.clone());
    fill(&mut task.subagent_type, c.subagent_type.clone());
    fill(&mut task.model, c.model.clone());
}

/// `Background command "..." completed` 요약에서 명령을 추출한다.
fn command_from_summary(s: &str) -> Option<String> {
    let rest = s.strip_prefix("Background command \"")?;
    let end = rest.rfind('"')?;
    let cmd = rest[..end].trim();
    (!cmd.is_empty()).then(|| cmd.to_string())
}

fn guess_kind(e: &EndInfo) -> TaskKind {
    if let Some(t) = &e.task_type {
        if t.contains("bash") {
            return TaskKind::Bash;
        }
        if t.contains("agent") {
            return TaskKind::Agent;
        }
    }
    if let Some(s) = &e.summary {
        if s.starts_with("Agent ") {
            return TaskKind::Agent;
        }
        if s.starts_with("Background command") {
            return TaskKind::Bash;
        }
    }
    match e.task_id.chars().next() {
        Some('a') => TaskKind::Agent,
        Some('b') => TaskKind::Bash,
        _ => TaskKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct FakeFs(HashMap<PathBuf, i64>);
    impl FsProbe for FakeFs {
        fn mtime_ms(&self, p: &Path) -> Option<i64> {
            self.0.get(p).copied()
        }
    }

    fn start(kind: TaskKind, sess: &str, id: &str, tu: &str, ts: i64) -> Event {
        Event::Started(StartInfo {
            kind,
            session: sess.into(),
            task_id: id.into(),
            tool_use_id: Some(tu.into()),
            ts: Some(ts),
            description: Some(format!("desc {id}")),
            model: None,
            output_file: Some(PathBuf::from(format!("/o/{id}.output"))),
            output_authoritative: kind == TaskKind::Agent,
            cwd: None,
            project: Some("proj".into()),
        })
    }

    fn end(sess: &str, id: &str, tu: Option<&str>, ts: i64, status: TaskStatus) -> Event {
        Event::Ended(EndInfo {
            session: sess.into(),
            task_id: id.into(),
            tool_use_id: tu.map(Into::into),
            ts: Some(ts),
            status,
            summary: Some(format!("{status}")),
            result: None,
            output_file: None,
            stop_message: None,
            task_type: None,
            command: None,
            from_notification: status != TaskStatus::Stopped,
        })
    }

    fn key(s: &str, id: &str) -> TaskKey {
        TaskKey::new(s, id)
    }

    fn seen(sess: &str, id: &str, created: i64) -> OutputSeen {
        OutputSeen {
            session: sess.into(),
            task_id: id.into(),
            path: PathBuf::from(format!("/o/{id}.output")),
            created_ms: created,
        }
    }

    #[test]
    fn output_file_alone_shows_running_bash() {
        // REPL 모드: 로그 기록 전에는 출력 파일만 존재한다.
        let mut st = Store::new(100);
        st.note_session_project("s1", "proj");
        // 막 생긴 파일(짧은 포그라운드 명령일 수 있음)은 아직 보이지 않는다.
        st.note_output(seen("s1", "b1", 1000), 2000);
        assert!(st.is_empty());
        st.note_output(seen("s1", "b1", 1000), 5000);
        // Agent 출력 파일은 meta.json으로 감지하므로 무시한다.
        st.note_output(seen("s1", "a1", 1000), 5000);
        let fs = FakeFs(HashMap::from([(PathBuf::from("/o/b1.output"), 1500)]));
        st.refresh(5000, Liveness::default(), &fs);
        assert_eq!(st.len(), 1);
        let t = st.get(&key("s1", "b1")).unwrap();
        assert!(t.provisional);
        assert_eq!(t.status(), TaskStatus::Running);
        assert_eq!(t.project.as_deref(), Some("proj"));
        assert_eq!(t.elapsed_ms(5000), Some(4000));
        assert_eq!(t.title(), PROVISIONAL_TITLE);

        // turn 종료 후 늦게 기록된 시작 레코드와 병합되고, 시작 시각은 파일 생성 시각을 유지한다.
        st.apply(start(TaskKind::Bash, "s1", "b1", "tu1", 9000), "s1");
        let t = st.get(&key("s1", "b1")).unwrap();
        assert!(!t.provisional);
        assert_eq!(t.started_at, Some(1000));
        assert_eq!(t.description.as_deref(), Some("desc b1"));
    }

    #[test]
    fn provisional_dropped_when_output_deleted() {
        // 포그라운드 명령도 출력 파일을 만들지만 끝나면 삭제된다.
        let mut st = Store::new(100);
        st.note_output(seen("s1", "b1", 1000), 5000);
        assert_eq!(st.len(), 1);
        st.refresh(6000, Liveness::default(), &FakeFs(HashMap::new()));
        assert!(st.is_empty());
        // 로그로 확인된 Task는 출력 파일이 없어도 제거하지 않는다.
        st.apply(start(TaskKind::Bash, "s1", "b2", "tu2", 1000), "s1");
        st.note_output(seen("s1", "b2", 500), 5000);
        assert_eq!(st.get(&key("s1", "b2")).unwrap().started_at, Some(500));
        st.refresh(2000, Liveness::default(), &FakeFs(HashMap::new()));
        assert_eq!(st.len(), 1);
    }

    #[test]
    fn end_before_start_merges() {
        let mut st = Store::new(100);
        st.apply(
            end("other", "b1", Some("tu1"), 2000, TaskStatus::Completed),
            "f",
        );
        st.apply(start(TaskKind::Bash, "s1", "b1", "tu1", 1000), "f");
        assert_eq!(st.len(), 1);
        let t = st.tasks().next().unwrap();
        assert_eq!(t.status(), TaskStatus::Completed);
        assert_eq!(t.started_at, Some(1000));
        assert_eq!(t.description.as_deref(), Some("desc b1"));
        assert_eq!(t.elapsed_ms(0), Some(1000));
    }

    #[test]
    fn end_without_tool_use_merges_by_task_id() {
        let mut st = Store::new(100);
        st.apply(end("pathsess", "b1", None, 2000, TaskStatus::Failed), "f");
        st.apply(start(TaskKind::Bash, "s1", "b1", "tu1", 1000), "f");
        assert_eq!(st.len(), 1);
    }

    #[test]
    fn duplicate_notifications_keep_first_end() {
        let mut st = Store::new(100);
        st.apply(start(TaskKind::Agent, "s1", "a1", "tu1", 1000), "f");
        st.apply(
            end("s1", "a1", Some("tu1"), 5000, TaskStatus::Completed),
            "f",
        );
        st.apply(end("s1", "a1", Some("tu1"), 9000, TaskStatus::Failed), "f");
        let t = st.get(&key("s1", "a1")).unwrap();
        assert_eq!(t.ended_at, Some(5000));
        assert_eq!(t.status(), TaskStatus::Completed);
        assert_eq!(t.notification_count, 2);
        // 더 이른 종료가 나중에 읽혀도 최초 시각으로 정정된다.
        st.apply(
            end("s1", "a1", Some("tu1"), 3000, TaskStatus::Completed),
            "f",
        );
        assert_eq!(st.get(&key("s1", "a1")).unwrap().ended_at, Some(3000));
    }

    #[test]
    fn stop_wins_over_killed() {
        let mut st = Store::new(100);
        st.apply(start(TaskKind::Bash, "s1", "b1", "tu1", 1000), "f");
        st.apply(end("s1", "b1", None, 2000, TaskStatus::Stopped), "f");
        st.apply(end("s1", "b1", Some("tu1"), 2100, TaskStatus::Killed), "f");
        let t = st.get(&key("s1", "b1")).unwrap();
        assert_eq!(t.status(), TaskStatus::Stopped);
        assert_eq!(t.ended_at, Some(2000));
    }

    #[test]
    fn tool_call_fills_command_regardless_of_order() {
        let mut st = Store::new(100);
        let call = |id: &str| {
            Event::Call(ToolCall {
                tool_use_id: id.into(),
                name: "Bash".into(),
                command: Some(format!("cmd {id}")),
                description: None,
                subagent_type: None,
                model: None,
            })
        };
        st.apply(call("tu1"), "f");
        st.apply(start(TaskKind::Bash, "s1", "b1", "tu1", 1000), "f");
        st.apply(start(TaskKind::Bash, "s1", "b2", "tu2", 1000), "f");
        st.apply(call("tu2"), "f");
        assert_eq!(
            st.get(&key("s1", "b1")).unwrap().command.as_deref(),
            Some("cmd tu1")
        );
        assert_eq!(
            st.get(&key("s1", "b2")).unwrap().command.as_deref(),
            Some("cmd tu2")
        );
    }

    #[test]
    fn liveness_rules() {
        let now = 10_000_000;
        let live = Liveness {
            stale_ms: 60_000,
            grace_ms: 1_000,
        };
        let mut st = Store::new(100);
        // 오래된 시작 기록 + 활동 없음 → Unknown
        st.apply(
            start(TaskKind::Bash, "s1", "b_old", "t1", now - 3_600_000),
            "old",
        );
        // 최근 세션 활동 → Running
        st.apply(
            start(TaskKind::Bash, "s2", "b_act", "t2", now - 3_600_000),
            "active",
        );
        st.note_activity("active", now - 1_000);
        // 출력 파일 최근 수정 → Running
        st.apply(
            start(TaskKind::Bash, "s3", "b_out", "t3", now - 3_600_000),
            "old",
        );
        // Agent 출력 파일 없음(공식 경로) → Unknown
        st.apply(
            start(TaskKind::Agent, "s4", "a_gone", "t4", now - 10_000),
            "active",
        );
        let fs = FakeFs(HashMap::from([(
            PathBuf::from("/o/b_out.output"),
            now - 500,
        )]));
        st.refresh(now, live, &fs);
        let s = |id: &str| st.tasks().find(|t| t.key.task_id == id).unwrap().status();
        assert_eq!(s("b_old"), TaskStatus::Unknown);
        assert_eq!(s("b_act"), TaskStatus::Running);
        assert_eq!(s("b_out"), TaskStatus::Running);
        assert_eq!(s("a_gone"), TaskStatus::Unknown);
    }

    #[test]
    fn cap_evicts_oldest_finished_and_ignores_late_dupes() {
        let mut st = Store::new(2);
        for i in 0..4 {
            let id = format!("b{i}");
            st.apply(start(TaskKind::Bash, "s", &id, &format!("t{i}"), 100), "f");
            st.apply(
                end(
                    "s",
                    &id,
                    Some(&format!("t{i}")),
                    1000 + i,
                    TaskStatus::Completed,
                ),
                "f",
            );
        }
        assert_eq!(st.len(), 2);
        assert!(st.get(&key("s", "b0")).is_none());
        assert!(st.get(&key("s", "b3")).is_some());
        st.apply(end("s", "b0", None, 5000, TaskStatus::Completed), "f");
        assert!(st.get(&key("s", "b0")).is_none());
    }

    #[test]
    fn agent_transcript_gives_real_start_and_activity() {
        let mut st = Store::new(10);
        // REPL 모드: 종료 알림(5000)이 시작 레코드(6000)보다 먼저 기록됨
        st.apply(
            end("s", "a1", Some("tu1"), 5000, TaskStatus::Completed),
            "f",
        );
        st.apply(start(TaskKind::Agent, "s", "a1", "tu1", 6000), "f");
        st.note_agent_activity("a1", 1000, 4900);
        let t = st.get(&key("s", "a1")).unwrap();
        assert_eq!(t.started_at, Some(1000));
        assert_eq!(t.elapsed_ms(0), Some(4000));

        // 전사 파일을 먼저 읽은 경우 + 실행 중 Agent의 활동 판정
        st.note_agent_activity("a2", 100, 9_000_000);
        st.apply(start(TaskKind::Agent, "s", "a2", "tu2", 500), "old");
        let live = Liveness {
            stale_ms: 60_000,
            grace_ms: i64::MAX,
        };
        st.refresh(9_010_000, live, &FakeFs(HashMap::new()));
        let t = st.get(&key("s", "a2")).unwrap();
        assert_eq!(t.started_at, Some(100));
        assert_eq!(t.status(), TaskStatus::Running);
    }

    #[test]
    fn resolved_model_wins_over_call_alias() {
        let mut st = Store::new(10);
        st.apply(
            Event::Call(ToolCall {
                tool_use_id: "tu1".into(),
                name: "Agent".into(),
                command: None,
                description: None,
                subagent_type: None,
                model: Some("sonnet".into()),
            }),
            "f",
        );
        let Event::Started(mut s) = start(TaskKind::Agent, "s", "a1", "tu1", 1) else {
            unreachable!()
        };
        s.model = Some("claude-sonnet-5-5".into());
        st.apply(Event::Started(s), "f");
        assert_eq!(
            st.get(&key("s", "a1")).unwrap().model.as_deref(),
            Some("claude-sonnet-5-5")
        );
    }

    #[test]
    fn notification_only_task_is_unknown_kind_guess() {
        let mut st = Store::new(10);
        st.apply(end("s", "a123", None, 1, TaskStatus::Completed), "f");
        let t = st.get(&key("s", "a123")).unwrap();
        assert_eq!(t.kind, TaskKind::Agent);
        assert_eq!(t.status(), TaskStatus::Completed);
        assert_eq!(t.elapsed_ms(0), None);
    }

    #[test]
    fn finished_tasks_expire_after_keep_window() {
        let now = 10_000_000;
        let live = Liveness {
            stale_ms: i64::MAX / 4,
            grace_ms: i64::MAX / 4,
        };
        let mut st = Store::new(100);
        st.set_keep_finished(Some(5 * 60_000));
        // 6분 전에 끝남 → 제외
        st.apply(
            start(TaskKind::Bash, "s", "b_old", "t1", now - 600_000),
            "f",
        );
        st.apply(
            end(
                "s",
                "b_old",
                Some("t1"),
                now - 360_000,
                TaskStatus::Completed,
            ),
            "f",
        );
        // 1분 전에 끝남 → 유지
        st.apply(
            start(TaskKind::Bash, "s", "b_new", "t2", now - 600_000),
            "f",
        );
        st.apply(
            end("s", "b_new", Some("t2"), now - 60_000, TaskStatus::Failed),
            "f",
        );
        // 오래 전에 시작했지만 실행 중 → 유지
        st.apply(
            start(TaskKind::Bash, "s", "b_run", "t3", now - 3_600_000),
            "f",
        );
        st.note_activity("f", now - 1_000);
        st.refresh(now, live, &FakeFs(HashMap::new()));
        let mut ids: Vec<&str> = st.tasks().map(|t| t.key.task_id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["b_new", "b_run"]);
        // 제외된 Task의 늦은 중복 알림은 다시 살아나지 않는다.
        st.apply(
            end(
                "s",
                "b_old",
                Some("t1"),
                now - 350_000,
                TaskStatus::Completed,
            ),
            "f",
        );
        assert!(st.get(&key("s", "b_old")).is_none());
        // 시간이 지나면 남은 종료 Task도 빠진다.
        st.refresh(now + 5 * 60_000, live, &FakeFs(HashMap::new()));
        assert!(st.get(&key("s", "b_new")).is_none());
        // None이면 시간 제한 없음.
        let mut st = Store::new(100);
        st.apply(end("s", "b_x", None, 1, TaskStatus::Completed), "f");
        st.refresh(now, live, &FakeFs(HashMap::new()));
        assert_eq!(st.len(), 1);
    }
}

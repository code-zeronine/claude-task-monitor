//! JSONL 파일 탐색, notify 기반 변경 감시, 증분 처리.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::parser::{LineContext, agent_meta_events, parse_line, quick_cwd, quick_timestamp};
use crate::state::{OutputSeen, Store};
use crate::tailer::Tailer;

/// 데이터 소스 설정.
#[derive(Debug, Clone)]
pub struct SourceConfig {
    /// `{config}/projects`
    pub projects_root: PathBuf,
    /// `/tmp/claude-{uid}`
    pub tmp_root: PathBuf,
    /// 이 시각(epoch ms) 이전 이벤트와 그 이전에 마지막으로 수정된 파일은 무시.
    pub cutoff_ms: i64,
}

struct Tracked {
    tailer: Tailer,
    ctx: LineContext,
    /// Agent 전사 파일의 첫 레코드(시작 시각·cwd).
    first_record: Option<(Option<i64>, Option<String>)>,
    /// meta.json 처리 완료 여부(메타가 아직 없으면 다음 변경 때 재시도).
    meta_done: bool,
    /// 세션 프로젝트(cwd) 기록 완료 여부.
    cwd_done: bool,
}

/// 출력 파일 재탐색 주기. 디렉터리 몇 단계만 훑으므로 가볍다.
const OUTPUT_SCAN_MS: u128 = 1000;

pub struct Monitor {
    cfg: SourceConfig,
    files: HashMap<PathBuf, Tracked>,
    dirty: HashSet<PathBuf>,
    rx: Receiver<notify::Result<notify::Event>>,
    tx: mpsc::Sender<notify::Result<notify::Event>>,
    watcher: Option<RecommendedWatcher>,
    need_discover: bool,
    last_output_scan: Option<std::time::Instant>,
    pub last_error: Option<String>,
}

impl Monitor {
    pub fn new(cfg: SourceConfig) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut m = Monitor {
            cfg,
            files: HashMap::new(),
            dirty: HashSet::new(),
            rx,
            tx,
            watcher: None,
            need_discover: true,
            last_output_scan: None,
            last_error: None,
        };
        m.ensure_watcher();
        m
    }

    pub fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn is_watching(&self) -> bool {
        self.watcher.is_some()
    }

    /// notify 감시자를 (재)설치한다. 루트가 없으면 다음 재탐색 때 다시 시도한다.
    pub fn ensure_watcher(&mut self) {
        if self.watcher.is_some() || !self.cfg.projects_root.is_dir() {
            return;
        }
        let tx = self.tx.clone();
        let result = notify::recommended_watcher(tx).and_then(|mut w| {
            w.watch(&self.cfg.projects_root, RecursiveMode::Recursive)?;
            Ok(w)
        });
        match result {
            Ok(w) => {
                self.watcher = Some(w);
                self.last_error = None;
            }
            Err(e) => self.last_error = Some(format!("watch 실패(폴링으로 동작): {e}")),
        }
    }

    /// notify 이벤트를 비동기 없이 모두 꺼내 dirty 집합에 반영한다.
    pub fn drain_notify(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(Ok(ev)) => {
                    if matches!(ev.kind, EventKind::Access(_)) {
                        continue;
                    }
                    for p in ev.paths {
                        if is_jsonl(&p) {
                            if self.files.contains_key(&p) {
                                self.dirty.insert(p);
                            } else {
                                self.need_discover = true;
                            }
                        } else if matches!(ev.kind, EventKind::Create(_)) && p.is_dir() {
                            // 새 프로젝트/세션 디렉터리. 그 외 파일(tool-results 등)은 무시.
                            self.need_discover = true;
                        }
                    }
                }
                Ok(Err(e)) => {
                    self.last_error = Some(format!("watch 오류: {e}"));
                    // 오버플로 등으로 이벤트를 놓쳤을 수 있으므로 전체 크기 점검.
                    self.need_discover = true;
                    self.mark_grown();
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.watcher = None;
                    break;
                }
            }
        }
        if self.need_discover {
            self.discover();
        }
    }

    /// 프로젝트 루트를 재귀 탐색해 새 JSONL 파일을 등록한다.
    pub fn discover(&mut self) {
        self.need_discover = false;
        self.ensure_watcher();
        let mut found = Vec::new();
        walk_jsonl(&self.cfg.projects_root, &mut found, 0);
        let live: HashSet<&PathBuf> = found.iter().map(|(p, _)| p).collect();
        self.files.retain(|p, _| live.contains(p));
        for (path, mtime) in found {
            if self.files.contains_key(&path) {
                continue;
            }
            if mtime < self.cfg.cutoff_ms {
                continue;
            }
            let Some(ctx) = context_for(&self.cfg, &path) else {
                continue;
            };
            self.files.insert(
                path.clone(),
                Tracked {
                    tailer: Tailer::new(path.clone()),
                    meta_done: ctx.agent_id.is_none(),
                    cwd_done: ctx.agent_id.is_some(),
                    ctx,
                    first_record: None,
                },
            );
            self.dirty.insert(path);
        }
    }

    /// 등록된 파일 중 크기가 바뀐 것을 dirty로 표시한다(감시 누락 보정).
    pub fn mark_grown(&mut self) {
        for (p, t) in &self.files {
            if let Ok(meta) = std::fs::metadata(p)
                && t.tailer.has_pending(meta.len())
            {
                self.dirty.insert(p.clone());
            }
        }
    }

    /// 주기적 재탐색: 새 파일 등록 + 크기 변화 점검.
    pub fn rescan(&mut self) {
        self.discover();
        self.mark_grown();
    }

    /// `{tmp_root}/{project}/{session}/tasks/*.output`을 훑어 상태에 반영한다.
    ///
    /// REPL 모드에서는 Background Bash의 시작 기록이 turn 종료 시에야 JSONL에 써지므로,
    /// 시작 즉시 생기는 출력 파일이 실행 중임을 알 수 있는 유일한 흔적이다.
    pub fn scan_outputs(&mut self, store: &mut Store) {
        self.last_output_scan = Some(std::time::Instant::now());
        let now = chrono::Utc::now().timestamp_millis();
        for o in find_outputs(&self.cfg.tmp_root, self.cfg.cutoff_ms) {
            store.note_output(o, now);
        }
    }

    /// dirty 파일의 새 라인만 읽어 상태에 반영하고, 주기적으로 출력 파일을 훑는다.
    /// 처리한 이벤트 수를 반환.
    pub fn process(&mut self, store: &mut Store) -> usize {
        let count = self.process_logs(store);
        if self
            .last_output_scan
            .is_none_or(|t| t.elapsed().as_millis() >= OUTPUT_SCAN_MS)
        {
            self.scan_outputs(store);
        }
        count
    }

    fn process_logs(&mut self, store: &mut Store) -> usize {
        if self.dirty.is_empty() {
            return 0;
        }
        let cutoff = self.cfg.cutoff_ms;
        let mut count = 0usize;
        let mut gone = Vec::new();
        let dirty: Vec<PathBuf> = self.dirty.drain().collect();
        for path in dirty {
            let Some(tr) = self.files.get_mut(&path) else {
                continue;
            };
            let ctx = &tr.ctx;
            let mut earliest: Option<i64> = None;
            let mut latest: Option<i64> = None;
            let want_first = ctx.agent_id.is_some() && tr.first_record.is_none();
            let mut first_record: Option<(Option<i64>, Option<String>)> = None;
            let mut cwd_done = tr.cwd_done;
            let res = tr.tailer.read_new(|line| {
                if !cwd_done
                    && let Some(name) = quick_cwd(line)
                        .and_then(|c| Path::new(c).file_name())
                        .and_then(|n| n.to_str())
                {
                    store.note_session_project(&ctx.file_session, name);
                    cwd_done = true;
                }
                if want_first && first_record.is_none() {
                    first_record = Some(first_record_info(line));
                }
                // 활동 시각: 모든 라인의 timestamp(전체 JSON 파싱 없이)
                if let Some(t) = quick_timestamp(line) {
                    earliest = Some(earliest.map_or(t, |l| l.min(t)));
                    latest = Some(latest.map_or(t, |l| l.max(t)));
                }
                for ev in parse_line(line, ctx) {
                    if ev.ts().is_some_and(|t| t < cutoff) {
                        continue;
                    }
                    store.apply(ev, &ctx.file_session);
                    count += 1;
                }
            });
            match res {
                Ok(_) => {
                    tr.cwd_done = cwd_done;
                    if first_record.is_some() {
                        tr.first_record = first_record;
                    }
                    if !tr.meta_done
                        && let Some((first_ts, cwd)) = &tr.first_record
                        && let Some(meta) = read_agent_meta(&path)
                    {
                        tr.meta_done = true;
                        for ev in agent_meta_events(&meta, &tr.ctx, *first_ts, cwd.as_deref()) {
                            if ev.ts().is_some_and(|t| t < cutoff) {
                                continue;
                            }
                            store.apply(ev, &tr.ctx.file_session);
                            count += 1;
                        }
                    }
                    if let Some(t) = latest {
                        store.note_activity(&tr.ctx.file_session, t);
                    }
                    // Agent 전사 파일: 첫 레코드 = 실제 시작, 마지막 레코드 = Agent 활동
                    if let (Some(id), Some(first), Some(last)) =
                        (&tr.ctx.agent_id, earliest, latest)
                    {
                        store.note_agent_activity(id, first, last);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => gone.push(path),
                Err(e) => self.last_error = Some(format!("{}: {e}", path.display())),
            }
        }
        for p in gone {
            self.files.remove(&p);
        }
        count
    }
}

/// `{root}/{project}/{session}/tasks/*.output` 중 cutoff 이후 수정된 파일.
pub fn find_outputs(root: &Path, cutoff_ms: i64) -> Vec<OutputSeen> {
    let to_ms = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
    };
    let mut out = Vec::new();
    for proj in read_dirs(root) {
        for sess in read_dirs(&proj) {
            let Some(session) = sess
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            let Ok(rd) = std::fs::read_dir(sess.join("tasks")) else {
                continue;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|e| e != "output") {
                    continue;
                }
                let Some(task_id) = path
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                else {
                    continue;
                };
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let Some(mtime) = to_ms(meta.modified()) else {
                    continue;
                };
                if mtime < cutoff_ms {
                    continue;
                }
                let created = to_ms(meta.created()).map_or(mtime, |c| c.min(mtime));
                out.push(OutputSeen {
                    session: session.clone(),
                    task_id,
                    path,
                    created_ms: created,
                });
            }
        }
    }
    out
}

/// 하위 디렉터리 목록(심볼릭 링크 제외).
fn read_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

/// 전사 파일 첫 레코드의 timestamp와 cwd.
fn first_record_info(line: &str) -> (Option<i64>, Option<String>) {
    let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
    let ts = v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .and_then(crate::parser::parse_ts)
        .or_else(|| quick_timestamp(line));
    let cwd = v.get("cwd").and_then(|c| c.as_str()).map(str::to_string);
    (ts, cwd)
}

/// `agent-{id}.jsonl` 옆의 `agent-{id}.meta.json`. 없거나 깨졌으면 None.
fn read_agent_meta(transcript: &Path) -> Option<serde_json::Value> {
    let meta = transcript.with_extension("meta.json");
    let text = std::fs::read_to_string(meta).ok()?;
    serde_json::from_str(&text).ok()
}

fn is_jsonl(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "jsonl")
}

pub fn mtime_ms(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64)
}

/// 심볼릭 링크 디렉터리는 따라가지 않는다(순환 방지).
fn walk_jsonl(dir: &Path, out: &mut Vec<(PathBuf, i64)>, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() {
            walk_jsonl(&path, out, depth + 1);
        } else if ft.is_file() && is_jsonl(&path) {
            let m = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            out.push((path, m));
        }
    }
}

/// 파일 경로에서 프로젝트 디렉터리와 세션 ID를 계산한다.
/// - `projects/{proj}/{session}.jsonl`
/// - `projects/{proj}/{session}/subagents/agent-*.jsonl`
pub fn context_for(cfg: &SourceConfig, path: &Path) -> Option<LineContext> {
    let rel = path.strip_prefix(&cfg.projects_root).ok()?;
    let project_dir = rel.components().next()?.as_os_str().to_str()?.to_string();
    let parent = path.parent()?;
    let stem = path.file_stem()?.to_str()?;
    let (file_session, agent_id) = if parent.file_name().is_some_and(|n| n == "subagents") {
        (
            parent.parent()?.file_name()?.to_str()?.to_string(),
            stem.strip_prefix("agent-").map(str::to_string),
        )
    } else {
        (stem.to_string(), None)
    };
    Some(LineContext {
        file_session,
        project_dir,
        tmp_root: cfg.tmp_root.clone(),
        agent_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_paths() {
        let cfg = SourceConfig {
            projects_root: PathBuf::from("/c/projects"),
            tmp_root: PathBuf::from("/tmp/claude-1"),
            cutoff_ms: 0,
        };
        let c = context_for(&cfg, Path::new("/c/projects/-p/s1.jsonl")).unwrap();
        assert_eq!(
            (c.project_dir.as_str(), c.file_session.as_str()),
            ("-p", "s1")
        );
        let c = context_for(&cfg, Path::new("/c/projects/-p/s1/subagents/agent-x.jsonl")).unwrap();
        assert_eq!(
            (c.project_dir.as_str(), c.file_session.as_str()),
            ("-p", "s1")
        );
        assert!(context_for(&cfg, Path::new("/elsewhere/s.jsonl")).is_none());
    }
}

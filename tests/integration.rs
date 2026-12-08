//! 익명화된 실제 구조 fixture로 파서·상태·증분 처리·파일 감시를 통합 검증한다.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use claude_task_monitor::model::{TaskKey, TaskKind, TaskStatus};
use claude_task_monitor::parser::parse_ts;
use claude_task_monitor::state::{Liveness, RealFs, Store};
use claude_task_monitor::watcher::{Monitor, SourceConfig};

const S1: &str = "11111111-1111-4111-8111-111111111111";
const S2: &str = "22222222-2222-4222-8222-222222222222";
const PD: &str = "-home-user-demo";

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for e in fs::read_dir(src).unwrap().flatten() {
        let to = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to);
        } else {
            fs::copy(e.path(), &to).unwrap();
        }
    }
}

struct Env {
    root: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let root = std::env::temp_dir().join(format!("ctm-it-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/projects"),
            &root.join("projects"),
        );
        fs::create_dir_all(root.join("tmp")).unwrap();
        Env { root }
    }

    fn monitor(&self) -> Monitor {
        Monitor::new(SourceConfig {
            projects_root: self.root.join("projects"),
            tmp_root: self.root.join("tmp"),
            cutoff_ms: 0,
        })
    }

    fn session_file(&self, s: &str) -> PathBuf {
        self.root
            .join("projects")
            .join(PD)
            .join(format!("{s}.jsonl"))
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn ts(s: &str) -> i64 {
    parse_ts(s).unwrap()
}

fn find<'a>(st: &'a Store, id: &str) -> &'a claude_task_monitor::model::Task {
    st.tasks()
        .find(|t| t.key.task_id == id)
        .unwrap_or_else(|| panic!("task {id} 없음"))
}

fn load(env: &Env, now: i64) -> (Monitor, Store) {
    let mut m = env.monitor();
    let mut st = Store::new(100);
    m.discover();
    m.process(&mut st);
    st.refresh(now, Liveness::default(), &RealFs);
    (m, st)
}

#[test]
fn fixture_states_match_expectations() {
    let env = Env::new("states");
    let (_, st) = load(&env, ts("2026-12-01T00:00:00Z"));

    // ghost(api-request-blob/assistant 인용)는 무시, 복사된 세션 기록은 중복 생성하지 않음
    assert_eq!(
        st.len(),
        8,
        "{:#?}",
        st.tasks().map(|t| &t.key).collect::<Vec<_>>()
    );
    assert!(st.tasks().all(|t| t.key.task_id != "bghost001"));

    let b1 = find(&st, "bfix0001a");
    assert_eq!(b1.status(), TaskStatus::Completed);
    assert_eq!(b1.kind, TaskKind::Bash);
    assert_eq!(b1.key, TaskKey::new(S1, "bfix0001a"));
    assert_eq!(b1.command.as_deref(), Some("cargo build 2>&1 | tail -5"));
    assert_eq!(b1.description.as_deref(), Some("릴리스 빌드"));
    // 중복 알림 4건(enqueue, attachment, user 문자열 / remove는 제외) 중 최초 시각 유지
    assert_eq!(b1.notification_count, 3);
    assert_eq!(b1.ended_at, Some(ts("2026-11-20T01:02:00.000Z")));
    assert_eq!(
        b1.summary.as_deref(),
        Some("Background command \"cargo build 2>&1 | tail -5\" completed (exit code 0)")
    );

    let a1 = find(&st, "afix00000000000a1");
    assert_eq!(a1.kind, TaskKind::Agent);
    assert_eq!(
        a1.status(),
        TaskStatus::Completed,
        "재알림(failed)이 최초 종료를 덮으면 안 됨"
    );
    assert_eq!(a1.ended_at, Some(ts("2026-11-20T01:10:00.000Z")));
    assert_eq!(a1.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(a1.subagent_type.as_deref(), Some("Explore"));
    assert!(a1.result.as_deref().unwrap().contains("<status>"));

    assert_eq!(find(&st, "bfix0002b").status(), TaskStatus::Stopped);
    assert_eq!(find(&st, "bfix0003c").status(), TaskStatus::Failed);

    // 오래된 시작 기록만 있는 Task는 Running이 아니다
    let b4 = find(&st, "bfix0004d");
    assert_eq!(b4.status(), TaskStatus::Unknown);

    // 종료 알림이 시작보다 먼저 기록돼도 병합
    let b5 = find(&st, "bfix0005e");
    assert_eq!(b5.key.session, S2);
    assert_eq!(b5.status(), TaskStatus::Completed);
    assert_eq!(b5.started_at, Some(ts("2026-11-21T00:00:00.000Z")));
    assert_eq!(b5.command.as_deref(), Some("make docs"));

    // REPL 모드: 시작 레코드가 완료 알림보다 늦게 기록됨 → 전사 파일 첫 레코드를 시작으로 사용
    let late = find(&st, "afixlate00000000b");
    assert_eq!(late.status(), TaskStatus::Completed);
    assert_eq!(late.started_at, Some(ts("2026-11-21T01:15:00.000Z")));
    assert_eq!(late.elapsed_ms(0), Some(5 * 60 * 1000));
    assert_eq!(late.model.as_deref(), Some("claude-sonnet-5-5"));

    // subagent 전사 파일의 백그라운드 Bash
    let sub = find(&st, "bfixsub01");
    assert_eq!(sub.key.session, S1);
    assert_eq!(sub.status(), TaskStatus::Completed);
    assert_eq!(sub.command.as_deref(), Some("rg TODO"));
}

#[test]
fn output_file_activity_keeps_task_running() {
    let env = Env::new("outfile");
    let out = env.root.join("tmp").join(PD).join(S1).join("tasks");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("bfix0004d.output"), "building...\n").unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let (_, st) = load(&env, now);
    assert_eq!(find(&st, "bfix0004d").status(), TaskStatus::Running);
}

fn bg_start_line(task: &str, tu: &str, when: &str) -> String {
    format!(
        r#"{{"type":"user","sessionId":"{S2}","session_id":"{S2}","cwd":"/home/user/demo","timestamp":"{when}","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{tu}","content":""}}]}},"toolUseResult":{{"stdout":"","stderr":"","backgroundTaskId":"{task}"}}}}"#
    )
}

fn notification_line(task: &str, tu: &str, when: &str, status: &str) -> String {
    format!(
        r#"{{"type":"queue-operation","operation":"enqueue","timestamp":"{when}","sessionId":"{S2}","content":"<task-notification>\n<task-id>{task}</task-id>\n<tool-use-id>{tu}</tool-use-id>\n<status>{status}</status>\n<summary>done</summary>\n</task-notification>"}}"#
    )
}

fn append(p: &Path, s: &str) {
    let mut f = OpenOptions::new().append(true).open(p).unwrap();
    f.write_all(s.as_bytes()).unwrap();
    f.flush().unwrap();
}

#[test]
fn incremental_partial_line_then_complete() {
    let env = Env::new("incr");
    let now = chrono::Utc::now();
    let when = now.to_rfc3339();
    let (mut m, mut st) = load(&env, now.timestamp_millis());
    let before = st.len();

    let line = bg_start_line("bnew00001", "toolu_new_1", &when);
    let (head, tail) = line.split_at(line.len() / 2);
    append(&env.session_file(S2), head);
    m.rescan();
    m.process(&mut st);
    assert_eq!(st.len(), before, "불완전한 라인은 처리하지 않음");

    append(&env.session_file(S2), &format!("{tail}\n"));
    m.rescan();
    m.process(&mut st);
    st.refresh(now.timestamp_millis(), Liveness::default(), &RealFs);
    assert_eq!(st.len(), before + 1);
    assert_eq!(find(&st, "bnew00001").status(), TaskStatus::Running);
}

#[test]
fn notify_watcher_picks_up_appends() {
    let env = Env::new("notify");
    let now = chrono::Utc::now();
    let when = now.to_rfc3339();
    let (mut m, mut st) = load(&env, now.timestamp_millis());
    assert!(
        m.is_watching(),
        "notify 감시자 설치 실패: {:?}",
        m.last_error
    );

    append(
        &env.session_file(S2),
        &format!("{}\n", bg_start_line("bnew00002", "toolu_new_2", &when)),
    );
    append(
        &env.session_file(S2),
        &format!(
            "{}\n",
            notification_line("bnew00002", "toolu_new_2", &when, "failed")
        ),
    );
    // rescan 없이 notify 이벤트만으로 반영되어야 한다.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        m.drain_notify();
        m.process(&mut st);
        if st
            .tasks()
            .any(|t| t.key.task_id == "bnew00002" && t.end_status.is_some())
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "notify 이벤트로 변경을 감지하지 못함"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(find(&st, "bnew00002").status(), TaskStatus::Failed);
}

#[test]
fn new_session_file_is_discovered() {
    let env = Env::new("newfile");
    let now = chrono::Utc::now();
    let (mut m, mut st) = load(&env, now.timestamp_millis());
    let p = env
        .root
        .join("projects")
        .join("-other-proj")
        .join("33333333-3333-4333-8333-333333333333.jsonl");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(
        &p,
        format!(
            "{}\n",
            bg_start_line("bnew00003", "toolu_new_3", &now.to_rfc3339())
        ),
    )
    .unwrap();
    m.rescan();
    m.process(&mut st);
    assert!(st.tasks().any(|t| t.key.task_id == "bnew00003"));
}

#[test]
fn missing_projects_root_is_not_fatal() {
    let mut m = Monitor::new(SourceConfig {
        projects_root: PathBuf::from("/nonexistent/ctm/projects"),
        tmp_root: PathBuf::from("/nonexistent/ctm/tmp"),
        cutoff_ms: 0,
    });
    let mut st = Store::new(100);
    m.rescan();
    assert_eq!(m.process(&mut st), 0);
    assert!(st.is_empty());
}

/// REPL 모드: `async_launched` 결과는 eval 종료 시에야 기록된다. 그 전에도
/// `subagents/agent-*.meta.json`(requestShape=background)과 전사 파일만으로 Agent를 보여야 한다.
#[test]
fn background_agent_visible_before_launch_record() {
    const S3: &str = "33333333-3333-4333-8333-333333333333";
    let env = Env::new("metaagent");
    let now = chrono::Utc::now();
    let iso = |secs_ago: i64| {
        (now - chrono::Duration::seconds(secs_ago))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    let sess_dir = env.root.join("projects").join(PD).join(S3);
    let sub = sess_dir.join("subagents");
    fs::create_dir_all(&sub).unwrap();
    // 세션 파일에는 아직 Agent 관련 레코드가 없다.
    fs::write(
        env.session_file(S3),
        format!(
            "{{\"type\":\"user\",\"sessionId\":\"{S3}\",\"cwd\":\"/home/user/demo\",\"timestamp\":\"{}\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}}}}\n",
            iso(30)
        ),
    )
    .unwrap();
    fs::write(
        sub.join("agent-ameta0000000001.meta.json"),
        r#"{"agentType":"general-purpose","description":"백그라운드 조사","toolUseId":"repl_meta_1","requestShape":"background","model":"haiku","spawnDepth":1}"#,
    )
    .unwrap();
    fs::write(
        sub.join("agent-ameta0000000001.jsonl"),
        format!(
            "{{\"type\":\"user\",\"isSidechain\":true,\"agentId\":\"ameta0000000001\",\"sessionId\":\"{S3}\",\"cwd\":\"/home/user/demo\",\"timestamp\":\"{}\",\"message\":{{\"role\":\"user\",\"content\":\"조사해\"}}}}\n",
            iso(20)
        ),
    )
    .unwrap();
    // 포그라운드(동기) Agent 전사 파일은 Task가 아니다.
    fs::write(
        sub.join("agent-afore000000001.meta.json"),
        r#"{"agentType":"Explore","description":"동기 조사","toolUseId":"toolu_fore","requestShape":"foreground"}"#,
    )
    .unwrap();
    fs::write(
        sub.join("agent-afore000000001.jsonl"),
        format!(
            "{{\"type\":\"user\",\"agentId\":\"afore000000001\",\"timestamp\":\"{}\",\"message\":{{\"role\":\"user\",\"content\":\"x\"}}}}\n",
            iso(20)
        ),
    )
    .unwrap();

    let (mut m, mut st) = load(&env, now.timestamp_millis());
    assert!(st.tasks().all(|t| t.key.task_id != "afore000000001"));
    let a = find(&st, "ameta0000000001");
    assert_eq!(a.kind, TaskKind::Agent);
    assert_eq!(a.key, TaskKey::new(S3, "ameta0000000001"));
    assert_eq!(a.status(), TaskStatus::Running);
    assert_eq!(a.description.as_deref(), Some("백그라운드 조사"));
    assert_eq!(a.subagent_type.as_deref(), Some("general-purpose"));
    assert_eq!(a.model.as_deref(), Some("haiku"));
    assert_eq!(a.project.as_deref(), Some("demo"));
    assert_eq!(a.started_at, parse_ts(&iso(20)));

    // eval 종료 후 기록되는 async_launched + 완료 알림은 같은 Task로 병합된다.
    let out = env
        .root
        .join("tmp")
        .join(PD)
        .join(S3)
        .join("tasks")
        .join("ameta0000000001.output");
    let mut f = OpenOptions::new()
        .append(true)
        .open(env.session_file(S3))
        .unwrap();
    writeln!(
        f,
        "{{\"type\":\"user\",\"isVirtual\":true,\"sessionId\":\"{S3}\",\"cwd\":\"/home/user/demo\",\"timestamp\":\"{}\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"repl_meta_1\",\"content\":\"\"}}]}},\"toolUseResult\":{{\"isAsync\":true,\"status\":\"async_launched\",\"agentId\":\"ameta0000000001\",\"description\":\"백그라운드 조사\",\"resolvedModel\":\"claude-haiku-5-5\",\"outputFile\":\"{}\"}}}}",
        iso(5),
        out.display()
    )
    .unwrap();
    writeln!(
        f,
        "{{\"type\":\"queue-operation\",\"operation\":\"enqueue\",\"sessionId\":\"{S3}\",\"timestamp\":\"{}\",\"content\":\"<task-notification>\\n<task-id>ameta0000000001</task-id>\\n<tool-use-id>repl_meta_1</tool-use-id>\\n<status>completed</status>\\n<summary>Agent \\\"백그라운드 조사\\\" finished</summary>\\n</task-notification>\"}}",
        iso(1)
    )
    .unwrap();
    drop(f);
    m.rescan();
    m.process(&mut st);
    st.refresh(now.timestamp_millis(), Liveness::default(), &RealFs);
    let agents: Vec<_> = st
        .tasks()
        .filter(|t| t.key.task_id == "ameta0000000001")
        .collect();
    assert_eq!(agents.len(), 1);
    let a = agents[0];
    assert_eq!(a.status(), TaskStatus::Completed);
    assert_eq!(a.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(a.started_at, parse_ts(&iso(20)));
}

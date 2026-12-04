//! JSONL 레코드 → 이벤트 변환.
//!
//! 알 수 없는 필드와 레코드 타입은 조용히 무시한다.
//! `api-request-blob`과 assistant 본문 안의 알림 인용 텍스트는 처리하지 않는다.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::{TaskKind, TaskStatus};
use crate::notification::extract_notifications;

/// 시작 이벤트(Agent 또는 Background Bash).
#[derive(Debug, Clone, PartialEq)]
pub struct StartInfo {
    pub kind: TaskKind,
    pub session: String,
    pub task_id: String,
    pub tool_use_id: Option<String>,
    pub ts: Option<i64>,
    pub description: Option<String>,
    pub model: Option<String>,
    pub output_file: Option<PathBuf>,
    pub output_authoritative: bool,
    pub cwd: Option<String>,
    pub project: Option<String>,
}

/// 종료 이벤트(task-notification 또는 TaskStop).
#[derive(Debug, Clone, PartialEq)]
pub struct EndInfo {
    pub session: String,
    pub task_id: String,
    pub tool_use_id: Option<String>,
    pub ts: Option<i64>,
    pub status: TaskStatus,
    pub summary: Option<String>,
    pub result: Option<String>,
    pub output_file: Option<PathBuf>,
    /// TaskStop 결과 메시지(TaskStop일 때만).
    pub stop_message: Option<String>,
    pub task_type: Option<String>,
    pub command: Option<String>,
    pub from_notification: bool,
}

/// assistant의 Bash/Agent 호출 정보.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub tool_use_id: String,
    pub name: String,
    pub command: Option<String>,
    pub description: Option<String>,
    pub subagent_type: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Started(StartInfo),
    Ended(EndInfo),
    Call(ToolCall),
}

impl Event {
    pub fn ts(&self) -> Option<i64> {
        match self {
            Event::Started(s) => s.ts,
            Event::Ended(e) => e.ts,
            Event::Call(_) => None,
        }
    }
}

/// 파일 단위 문맥.
#[derive(Debug, Clone)]
pub struct LineContext {
    /// 파일명(또는 subagents 상위 디렉터리)에서 얻은 세션 ID.
    pub file_session: String,
    /// `projects/` 바로 아래 디렉터리 이름(인코딩된 프로젝트 경로).
    pub project_dir: String,
    /// `/tmp/claude-{uid}` 루트.
    pub tmp_root: PathBuf,
    /// `subagents/agent-{id}.jsonl` 전사 파일이면 Agent ID.
    pub agent_id: Option<String>,
}

/// 전체 JSON 파싱 전에 관련 없는 라인을 빠르게 거르기 위한 표식.
const MARKERS: [&str; 6] = [
    "backgroundTaskId",
    "async_launched",
    "<task-notification>",
    "Successfully stopped task",
    "\"Bash\"",
    "\"Agent\"",
];

const NOTIFICATION_TAG: &str = "<task-notification>";

/// 한 줄을 파싱한다. 잘못된 JSON이나 무관한 레코드는 빈 벡터.
pub fn parse_line(line: &str, ctx: &LineContext) -> Vec<Event> {
    let line = line.trim();
    if line.is_empty() || !MARKERS.iter().any(|m| line.contains(m)) {
        return Vec::new();
    }
    // api-request-blob은 크고 중복이므로 파싱 자체를 건너뛴다.
    if line.starts_with("{\"type\":\"api-request-blob\"") {
        return Vec::new();
    }
    match serde_json::from_str::<Value>(line) {
        Ok(v) => parse_record(&v, ctx),
        Err(_) => Vec::new(),
    }
}

/// `subagents/agent-{id}.meta.json` + 전사 파일 첫 레코드로 백그라운드 Agent 시작을 만든다.
///
/// REPL 모드에서는 `async_launched` 결과가 eval(turn) 종료 시에야 세션 파일에 기록되므로,
/// 그 전에도 Agent를 보이기 위해 시작 즉시 생기는 메타 파일을 사용한다.
/// `requestShape == "background"`가 아니면(동기 Agent, 구버전 메타) 빈 벡터.
/// 나중에 기록되는 `async_launched`/알림과는 `toolUseId`로 병합된다.
pub fn agent_meta_events(
    meta: &Value,
    ctx: &LineContext,
    first_ts: Option<i64>,
    cwd: Option<&str>,
) -> Vec<Event> {
    let Some(agent_id) = ctx.agent_id.clone() else {
        return Vec::new();
    };
    if str_field(meta, "requestShape") != Some("background") {
        return Vec::new();
    }
    let tool_use_id = non_empty(str_field(meta, "toolUseId"));
    let description = non_empty(str_field(meta, "description"));
    let mut out = Vec::new();
    // 모델 별칭·Agent 종류는 호출 정보로 넣어 resolvedModel이 나중에 덮어쓸 수 있게 한다.
    if let Some(tu) = &tool_use_id {
        out.push(Event::Call(ToolCall {
            tool_use_id: tu.clone(),
            name: "Agent".to_string(),
            command: None,
            description: description.clone(),
            subagent_type: non_empty(str_field(meta, "agentType")),
            model: non_empty(str_field(meta, "model")),
        }));
    }
    let session = ctx.file_session.clone();
    out.push(Event::Started(StartInfo {
        kind: TaskKind::Agent,
        output_file: Some(derive_output_path(ctx, &session, &agent_id)),
        output_authoritative: false,
        session,
        task_id: agent_id,
        tool_use_id,
        ts: first_ts,
        description,
        model: None,
        cwd: cwd.map(str::to_string),
        project: project_name(cwd, ctx),
    }));
    out
}

/// 파싱된 레코드에서 이벤트를 추출한다.
pub fn parse_record(v: &Value, ctx: &LineContext) -> Vec<Event> {
    let mut out = Vec::new();
    let rtype = str_field(v, "type").unwrap_or_default();
    let ts = str_field(v, "timestamp").and_then(parse_ts);
    let session = record_session(v, ctx);
    let cwd = str_field(v, "cwd").map(str::to_string);

    match rtype {
        "assistant" => collect_tool_calls(v, &mut out),
        "user" => {
            if let Some(tur) = v.get("toolUseResult").filter(|t| t.is_object()) {
                let tool_use_id = first_tool_result_id(v);
                from_tool_result(
                    tur,
                    tool_use_id,
                    ts,
                    &session,
                    cwd.as_deref(),
                    ctx,
                    &mut out,
                );
            }
            if let Some(Value::String(s)) = v.get("message").and_then(|m| m.get("content")) {
                push_notifications(s, ts, &session, &mut out);
            }
        }
        "queue-operation" => {
            if str_field(v, "operation") == Some("enqueue")
                && let Some(s) = str_field(v, "content")
            {
                push_notifications(s, ts, &session, &mut out);
            }
        }
        "attachment" => {
            if let Some(s) = v.get("attachment").and_then(|a| str_field(a, "prompt")) {
                push_notifications(s, ts, &session, &mut out);
            }
        }
        _ => {}
    }
    out
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn non_empty(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 라인 전체를 JSON 파싱하지 않고 첫 `"timestamp":"..."` 값을 읽는다(활동 시각 추정용).
pub fn quick_timestamp(line: &str) -> Option<i64> {
    const KEY: &str = "\"timestamp\":\"";
    let start = line.find(KEY)? + KEY.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    parse_ts(&rest[..end])
}

/// 라인 전체를 JSON 파싱하지 않고 첫 `"cwd":"..."` 값을 읽는다(세션 프로젝트 추정용).
/// 이스케이프가 포함된 값은 신뢰할 수 없으므로 None.
pub fn quick_cwd(line: &str) -> Option<&str> {
    const KEY: &str = "\"cwd\":\"";
    let start = line.find(KEY)? + KEY.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    let v = &rest[..end];
    (!v.is_empty() && !v.contains('\\')).then_some(v)
}

/// RFC3339 타임스탬프 → epoch ms.
pub fn parse_ts(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// 레코드가 속한 세션. resume된 세션 파일은 과거 기록을 복사하며 `session_id`에
/// 원래 세션을 남기므로 그것을 우선한다.
fn record_session(v: &Value, ctx: &LineContext) -> String {
    non_empty(str_field(v, "session_id"))
        .or_else(|| non_empty(str_field(v, "sessionId")))
        .unwrap_or_else(|| ctx.file_session.clone())
}

/// `.../{session}/tasks/{id}.output` 형태 경로에서 세션 ID를 얻는다.
pub fn session_from_output_path(p: &str) -> Option<String> {
    let path = Path::new(p);
    let tasks = path.parent()?;
    if tasks.file_name()? != "tasks" {
        return None;
    }
    let session = tasks.parent()?.file_name()?.to_str()?;
    if session.is_empty() {
        None
    } else {
        Some(session.to_string())
    }
}

/// Bash 백그라운드 Task의 출력 파일 추정 경로.
pub fn derive_output_path(ctx: &LineContext, session: &str, task_id: &str) -> PathBuf {
    ctx.tmp_root
        .join(&ctx.project_dir)
        .join(session)
        .join("tasks")
        .join(format!("{task_id}.output"))
}

fn project_name(cwd: Option<&str>, ctx: &LineContext) -> Option<String> {
    cwd.and_then(|c| Path::new(c).file_name())
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .or_else(|| non_empty(Some(&ctx.project_dir)))
}

fn first_tool_result_id(v: &Value) -> Option<String> {
    v.get("message")?
        .get("content")?
        .as_array()?
        .iter()
        .filter(|b| str_field(b, "type") == Some("tool_result"))
        .find_map(|b| non_empty(str_field(b, "tool_use_id")))
}

fn collect_tool_calls(v: &Value, out: &mut Vec<Event>) {
    let Some(blocks) = v
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for b in blocks {
        if str_field(b, "type") != Some("tool_use") {
            continue;
        }
        let name = str_field(b, "name").unwrap_or_default();
        if !matches!(name, "Bash" | "Agent" | "Task") {
            continue;
        }
        let Some(id) = non_empty(str_field(b, "id")) else {
            continue;
        };
        let input = b.get("input").cloned().unwrap_or(Value::Null);
        out.push(Event::Call(ToolCall {
            tool_use_id: id,
            name: name.to_string(),
            command: non_empty(str_field(&input, "command")),
            description: non_empty(str_field(&input, "description")),
            subagent_type: non_empty(str_field(&input, "subagent_type")),
            model: non_empty(str_field(&input, "model")),
        }));
    }
}

#[allow(clippy::too_many_arguments)]
fn from_tool_result(
    tur: &Value,
    tool_use_id: Option<String>,
    ts: Option<i64>,
    session: &str,
    cwd: Option<&str>,
    ctx: &LineContext,
    out: &mut Vec<Event>,
) {
    // Agent 비동기 시작
    if let Some(agent_id) = non_empty(str_field(tur, "agentId"))
        && str_field(tur, "status") == Some("async_launched")
        && tur.get("isAsync").and_then(Value::as_bool) == Some(true)
    {
        let output = non_empty(str_field(tur, "outputFile"));
        let owner = output
            .as_deref()
            .and_then(session_from_output_path)
            .unwrap_or_else(|| session.to_string());
        out.push(Event::Started(StartInfo {
            kind: TaskKind::Agent,
            session: owner,
            task_id: agent_id,
            tool_use_id,
            ts,
            description: non_empty(str_field(tur, "description")),
            model: non_empty(str_field(tur, "resolvedModel")),
            output_authoritative: output.is_some(),
            output_file: output.map(PathBuf::from),
            cwd: cwd.map(str::to_string),
            project: project_name(cwd, ctx),
        }));
        return;
    }

    // Background Bash 시작
    if let Some(task_id) = non_empty(str_field(tur, "backgroundTaskId")) {
        let cwd_hint = non_empty(str_field(tur, "backgroundCwdHint")).or(cwd.map(str::to_string));
        out.push(Event::Started(StartInfo {
            kind: TaskKind::Bash,
            session: session.to_string(),
            output_file: Some(derive_output_path(ctx, session, &task_id)),
            output_authoritative: false,
            task_id,
            tool_use_id,
            ts,
            description: None,
            model: None,
            project: project_name(cwd, ctx),
            cwd: cwd_hint,
        }));
        return;
    }

    // TaskStop
    if let Some(task_id) = non_empty(str_field(tur, "task_id"))
        && let Some(msg) = str_field(tur, "message")
        && msg.starts_with("Successfully stopped task")
    {
        out.push(Event::Ended(EndInfo {
            session: session.to_string(),
            task_id,
            tool_use_id: None,
            ts,
            status: TaskStatus::Stopped,
            summary: None,
            result: None,
            output_file: None,
            stop_message: Some(msg.to_string()),
            task_type: non_empty(str_field(tur, "task_type")),
            command: non_empty(str_field(tur, "command")),
            from_notification: false,
        }));
    }
}

fn push_notifications(text: &str, ts: Option<i64>, session: &str, out: &mut Vec<Event>) {
    if !text.contains(NOTIFICATION_TAG) {
        return;
    }
    for n in extract_notifications(text) {
        let Some(task_id) = n.task_id else { continue };
        let owner = n
            .output_file
            .as_deref()
            .and_then(session_from_output_path)
            .unwrap_or_else(|| session.to_string());
        out.push(Event::Ended(EndInfo {
            session: owner,
            task_id,
            tool_use_id: n.tool_use_id,
            ts,
            status: n
                .status
                .as_deref()
                .map(TaskStatus::from_notification)
                .unwrap_or(TaskStatus::Unknown),
            summary: n.summary,
            result: n.result,
            output_file: n.output_file.map(PathBuf::from),
            stop_message: None,
            task_type: None,
            command: None,
            from_notification: true,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> LineContext {
        LineContext {
            file_session: "file-sess".into(),
            project_dir: "-home-user-proj".into(),
            tmp_root: PathBuf::from("/tmp/claude-1000"),
            agent_id: None,
        }
    }

    #[test]
    fn quick_timestamp_reads_first_value() {
        let l = r#"{"type":"user","timestamp":"2026-11-20T01:00:00.000Z","x":{"timestamp":"bad"}}"#;
        assert_eq!(quick_timestamp(l), parse_ts("2026-11-20T01:00:00Z"));
        assert_eq!(quick_timestamp("{\"a\":1}"), None);
        assert_eq!(quick_timestamp("{\"timestamp\":\"nope\"}"), None);
    }

    #[test]
    fn quick_cwd_reads_value() {
        assert_eq!(
            quick_cwd(r#"{"type":"user","cwd":"/home/u/proj","x":1}"#),
            Some("/home/u/proj")
        );
        assert_eq!(quick_cwd(r#"{"cwd":""}"#), None);
        assert_eq!(quick_cwd(r#"{"a":1}"#), None);
    }

    #[test]
    fn session_from_path() {
        assert_eq!(
            session_from_output_path("/tmp/claude-1000/-p/abc-123/tasks/b1.output").as_deref(),
            Some("abc-123")
        );
        assert_eq!(session_from_output_path("/tmp/x/b1.output"), None);
    }

    #[test]
    fn agent_start_uses_output_path_session() {
        let v = json!({
            "type": "user", "timestamp": "2026-11-24T02:19:39.694Z",
            "sessionId": "copy-sess", "session_id": "orig-sess", "cwd": "/home/user/proj",
            "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_A"}]},
            "toolUseResult": {"isAsync": true, "status": "async_launched", "agentId": "a1",
                "description": "리뷰", "resolvedModel": "claude-opus-5-5",
                "outputFile": "/tmp/claude-1000/-p/path-sess/tasks/a1.output", "unknownField": 1}
        });
        let ev = parse_record(&v, &ctx());
        let Event::Started(s) = &ev[0] else { panic!() };
        assert_eq!(s.session, "path-sess");
        assert_eq!(s.kind, TaskKind::Agent);
        assert_eq!(s.tool_use_id.as_deref(), Some("toolu_A"));
        assert_eq!(s.project.as_deref(), Some("proj"));
        assert!(s.output_authoritative);
    }

    #[test]
    fn agent_requires_async_flags() {
        let v = json!({"type": "user", "toolUseResult": {"agentId": "a1", "status": "completed"}});
        assert!(parse_record(&v, &ctx()).is_empty());
    }

    #[test]
    fn bash_start_derives_output_path() {
        let v = json!({"type": "user", "session_id": "s1",
            "message": {"content": [{"type": "tool_result", "tool_use_id": "t1"}]},
            "toolUseResult": {"backgroundTaskId": "b1", "backgroundCwdHint": "/w"}});
        let Event::Started(s) = &parse_record(&v, &ctx())[0] else {
            panic!()
        };
        assert_eq!(s.kind, TaskKind::Bash);
        assert_eq!(s.cwd.as_deref(), Some("/w"));
        assert_eq!(
            s.output_file.as_deref(),
            Some(Path::new(
                "/tmp/claude-1000/-home-user-proj/s1/tasks/b1.output"
            ))
        );
    }

    #[test]
    fn task_stop_is_stopped() {
        let v = json!({"type": "user", "sessionId": "s1",
            "toolUseResult": {"message": "Successfully stopped task: b1 (sleep 1)", "task_id": "b1", "task_type": "local_bash"}});
        let Event::Ended(e) = &parse_record(&v, &ctx())[0] else {
            panic!()
        };
        assert_eq!(e.status, TaskStatus::Stopped);
        assert_eq!(e.task_id, "b1");
        let v =
            json!({"type": "user", "toolUseResult": {"message": "No task found", "task_id": "b1"}});
        assert!(parse_record(&v, &ctx()).is_empty());
    }

    #[test]
    fn notifications_from_supported_containers_only() {
        let n =
            "<task-notification><task-id>b1</task-id><status>failed</status></task-notification>";
        for v in [
            json!({"type": "queue-operation", "operation": "enqueue", "content": n}),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": n}}),
            json!({"type": "user", "message": {"content": n}}),
        ] {
            let ev = parse_record(&v, &ctx());
            assert_eq!(ev.len(), 1, "{v}");
            let Event::Ended(e) = &ev[0] else { panic!() };
            assert_eq!(e.status, TaskStatus::Failed);
        }
        for v in [
            json!({"type": "queue-operation", "operation": "remove", "content": n}),
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": n}]}}),
            json!({"type": "api-request-blob", "message": {"content": n}}),
        ] {
            assert!(parse_record(&v, &ctx()).is_empty(), "{v}");
        }
    }

    #[test]
    fn assistant_tool_calls() {
        let v = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "sleep 5", "run_in_background": true}},
            {"type": "tool_use", "id": "t2", "name": "Read", "input": {}}
        ]}});
        let ev = parse_record(&v, &ctx());
        assert_eq!(ev.len(), 1);
        let Event::Call(c) = &ev[0] else { panic!() };
        assert_eq!(c.command.as_deref(), Some("sleep 5"));
    }

    #[test]
    fn garbage_lines_are_ignored() {
        assert!(parse_line("not json \"Bash\"", &ctx()).is_empty());
        assert!(parse_line("{\"type\":\"user\"}", &ctx()).is_empty());
        assert!(parse_line("", &ctx()).is_empty());
    }
}

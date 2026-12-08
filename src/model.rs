//! Task 도메인 타입.

use std::fmt;
use std::path::PathBuf;

/// Task 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskKind {
    Agent,
    Bash,
    Unknown,
}

impl TaskKind {
    pub fn label(self) -> &'static str {
        match self {
            TaskKind::Agent => "Agent",
            TaskKind::Bash => "Bash",
            TaskKind::Unknown => "?",
        }
    }
}

/// 화면에 표시되는 Task 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    Killed,
    Stopped,
    Unknown,
}

impl TaskStatus {
    /// `<status>` 태그 값을 상태로 변환한다. 알 수 없는 값은 `Unknown`.
    pub fn from_notification(s: &str) -> TaskStatus {
        match s.trim().to_ascii_lowercase().as_str() {
            "completed" => TaskStatus::Completed,
            "failed" => TaskStatus::Failed,
            "killed" => TaskStatus::Killed,
            "stopped" => TaskStatus::Stopped,
            _ => TaskStatus::Unknown,
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            TaskStatus::Running => "RUN",
            TaskStatus::Completed => "DONE",
            TaskStatus::Failed => "FAIL",
            TaskStatus::Killed => "KILL",
            TaskStatus::Stopped => "STOP",
            TaskStatus::Unknown => "UNK",
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            TaskStatus::Running => "Running",
            TaskStatus::Completed => "Completed",
            TaskStatus::Failed => "Failed",
            TaskStatus::Killed => "Killed",
            TaskStatus::Stopped => "Stopped",
            TaskStatus::Unknown => "Unknown",
        };
        f.write_str(s)
    }
}

/// Session ID + Task ID 고유 키.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskKey {
    pub session: String,
    pub task_id: String,
}

impl TaskKey {
    pub fn new(session: impl Into<String>, task_id: impl Into<String>) -> Self {
        TaskKey {
            session: session.into(),
            task_id: task_id.into(),
        }
    }
}

/// 종료 이벤트 없이 Running이 아닌 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownReason {
    /// 출력 파일이 사라졌다.
    OutputMissing,
    /// 세션/출력 파일 활동이 오래전에 멈췄다.
    Stale,
    /// 시작 기록이 없다(종료 알림만 존재하며 상태 해석 불가).
    NoStart,
}

impl UnknownReason {
    pub fn describe(self) -> &'static str {
        match self {
            UnknownReason::OutputMissing => "종료 알림 없음, 출력 파일 없음",
            UnknownReason::Stale => "종료 알림 없음, 최근 활동 없음",
            UnknownReason::NoStart => "시작 기록 없음",
        }
    }
}

/// 병합된 Task 정보.
#[derive(Debug, Clone)]
pub struct Task {
    pub key: TaskKey,
    pub kind: TaskKind,
    pub tool_use_id: Option<String>,
    pub description: Option<String>,
    pub command: Option<String>,
    pub subagent_type: Option<String>,
    pub model: Option<String>,
    pub project: Option<String>,
    pub cwd: Option<String>,
    pub output_file: Option<PathBuf>,
    /// 출력 파일 경로가 로그에 직접 기록된 값인지(추정 경로가 아닌지).
    pub output_authoritative: bool,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub end_status: Option<TaskStatus>,
    pub summary: Option<String>,
    pub result: Option<String>,
    pub stop_message: Option<String>,
    pub notification_count: u32,
    /// 이 Task 이벤트가 관찰된 JSONL 파일의 세션들(활동 판정용).
    pub seen_in: Vec<String>,
    /// 종료 이벤트가 없을 때 살아있다고 판단되는지.
    pub live: bool,
    pub unknown_reason: Option<UnknownReason>,
    pub last_activity: Option<i64>,
    /// 로그 기록 없이 출력 파일만으로 감지된 임시 Task인지.
    /// REPL 모드에서는 Background Bash 시작이 turn 종료 시에야 JSONL에 기록되므로
    /// 그 전까지는 `tasks/{id}.output` 파일로만 알 수 있다. 로그가 도착하면 해제된다.
    pub provisional: bool,
}

impl Task {
    pub fn new(key: TaskKey, kind: TaskKind) -> Self {
        Task {
            key,
            kind,
            tool_use_id: None,
            description: None,
            command: None,
            subagent_type: None,
            model: None,
            project: None,
            cwd: None,
            output_file: None,
            output_authoritative: false,
            started_at: None,
            ended_at: None,
            end_status: None,
            summary: None,
            result: None,
            stop_message: None,
            notification_count: 0,
            seen_in: Vec::new(),
            live: true,
            unknown_reason: None,
            last_activity: None,
            provisional: false,
        }
    }

    /// 화면에 표시할 최종 상태.
    pub fn status(&self) -> TaskStatus {
        if let Some(s) = self.end_status {
            return s;
        }
        if self.started_at.is_some() && self.live {
            TaskStatus::Running
        } else {
            TaskStatus::Unknown
        }
    }

    pub fn is_running(&self) -> bool {
        self.status() == TaskStatus::Running
    }

    /// 목록에 보여줄 한 줄 설명.
    pub fn title(&self) -> String {
        self.description
            .clone()
            .or_else(|| self.command.clone())
            .or_else(|| self.summary.clone())
            .unwrap_or_default()
    }

    /// 경과 시간(ms). 시작 시각을 모르면 None.
    pub fn elapsed_ms(&self, now_ms: i64) -> Option<i64> {
        let start = self.started_at?;
        let end = match self.ended_at {
            Some(e) => e,
            None if self.is_running() => now_ms,
            // 종료 시각을 알 수 없으면 경과 시간도 알 수 없다.
            None => return None,
        };
        // 시작 레코드가 종료보다 늦게 기록된 경우(REPL 모드 virtual 레코드) 시작 시각을 신뢰할 수 없다.
        if end < start {
            return None;
        }
        Some(end - start)
    }

    /// 정렬/보관 기준 시각.
    pub fn sort_time(&self) -> i64 {
        self.ended_at
            .or(self.last_activity)
            .or(self.started_at)
            .unwrap_or(0)
    }
}

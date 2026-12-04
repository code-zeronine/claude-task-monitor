//! claude-task-monitor: Claude Code 백그라운드 Task 모니터 라이브러리.
//!
//! 모듈 구성:
//! - [`model`]: Task 도메인 타입
//! - [`notification`]: `<task-notification>` 관대한(lenient) 파서
//! - [`parser`]: JSONL 레코드 → 이벤트 변환
//! - [`state`]: 이벤트 병합 및 상태 판정
//! - [`tailer`]: byte offset 기반 증분 리더
//! - [`watcher`]: 파일 탐색 + notify 감시
//! - [`app`] / [`ui`]: TUI 상태와 렌더링

pub mod app;
pub mod config;
pub mod model;
pub mod notification;
pub mod parser;
pub mod state;
pub mod tailer;
pub mod text;
pub mod ui;
pub mod watcher;

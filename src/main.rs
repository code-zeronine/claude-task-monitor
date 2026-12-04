use std::io;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event};

use claude_task_monitor::app::{Action, App};
use claude_task_monitor::config::{Config, ParseOutcome, USAGE, parse_args};
use claude_task_monitor::model::TaskStatus;
use claude_task_monitor::state::{Liveness, RealFs, Store};
use claude_task_monitor::text;
use claude_task_monitor::ui::{self, UiInfo};
use claude_task_monitor::watcher::{Monitor, SourceConfig};

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn main() -> ExitCode {
    let cfg = match parse_args(std::env::args().skip(1)) {
        Ok(ParseOutcome::Run(c)) => c,
        Ok(ParseOutcome::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Version) => {
            println!("claude-task-monitor {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("오류: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let liveness = Liveness {
        stale_ms: cfg.stale.as_millis() as i64,
        ..Liveness::default()
    };
    let start = now_ms();
    let mut monitor = Monitor::new(SourceConfig {
        projects_root: cfg.projects_root(),
        tmp_root: cfg.tmp_dir.clone(),
        cutoff_ms: start - (cfg.since_hours * 3_600_000.0) as i64,
    });
    let mut store = Store::new(cfg.max_finished);
    store.set_keep_finished(cfg.keep_finished.map(|d| d.as_millis() as i64));
    monitor.discover();
    monitor.process(&mut store);
    store.refresh(now_ms(), liveness, &RealFs);

    if cfg.once {
        print_snapshot(&store, &monitor);
        return ExitCode::SUCCESS;
    }

    match run_tui(&cfg, liveness, &mut monitor, &mut store) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("오류: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 어떤 경로로 빠져나가도(에러 포함) 터미널을 복구한다.
/// 패닉 시 복구는 `ratatui::try_init`이 설치한 panic hook이 담당한다.
struct RestoreGuard;

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

fn run_tui(
    cfg: &Config,
    liveness: Liveness,
    monitor: &mut Monitor,
    store: &mut Store,
) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let _guard = RestoreGuard;
    let mut app = App::new();
    let mut last_rescan = Instant::now();

    loop {
        monitor.drain_notify();
        if last_rescan.elapsed() >= cfg.rescan {
            monitor.rescan();
            last_rescan = Instant::now();
        }
        monitor.process(store);
        let now = now_ms();
        store.refresh(now, liveness, &RealFs);
        app.rebuild(store);

        let info = UiInfo {
            files: monitor.file_count(),
            watching: monitor.is_watching(),
            error: monitor.last_error.as_deref(),
            ascii: cfg.ascii,
        };
        terminal.draw(|f| ui::render(f, &app, store, now, &info))?;

        // 다음 갱신 시각까지 입력을 기다린다. 키 입력은 즉시 다시 그린다.
        let deadline = Instant::now() + cfg.tick;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining == Duration::ZERO || !event::poll(remaining)? {
                break;
            }
            match event::read()? {
                Event::Key(key) => {
                    app.message = None;
                    match app.on_key(key) {
                        Action::Quit => return Ok(()),
                        Action::Refresh => {
                            monitor.rescan();
                            last_rescan = Instant::now();
                            app.message =
                                Some(format!("Refreshed: {} files", monitor.file_count()));
                        }
                        Action::None => {}
                    }
                    break;
                }
                Event::Resize(..) => break,
                _ => {}
            }
        }
    }
}

fn print_snapshot(store: &Store, monitor: &Monitor) {
    let now = now_ms();
    let mut app = App::new();
    app.rebuild(store);
    println!(
        "{} {} {} {} {} {} {} 설명",
        text::pad("상태", 4),
        text::pad("종류", 5),
        text::pad("ID", 17),
        text::pad("프로젝트", 20),
        text::pad("세션", 8),
        text::pad("모델", 14),
        text::pad("경과", 6),
    );
    for t in app.visible.iter().filter_map(|k| store.get(k)) {
        println!(
            "{} {} {} {} {} {} {} {}",
            text::pad(t.status().short(), 4),
            text::pad(t.kind.label(), 5),
            text::pad(&t.key.task_id, 17),
            text::pad(t.project.as_deref().unwrap_or("-"), 20),
            text::pad(text::short_session(&t.key.session), 8),
            text::pad(t.model.as_deref().map(text::short_model).unwrap_or("-"), 14),
            text::pad(
                &t.elapsed_ms(now)
                    .map(text::duration)
                    .unwrap_or_else(|| "-".into()),
                6
            ),
            text::truncate(&text::one_line(&t.title()), 80),
        );
    }
    let running = store
        .tasks()
        .filter(|t| t.status() == TaskStatus::Running)
        .count();
    println!(
        "\n{} tasks ({} running), {} files from {}",
        store.len(),
        running,
        monitor.file_count(),
        monitor.config().projects_root.display()
    );
    if let Some(e) = &monitor.last_error {
        eprintln!("경고: {e}");
    }
}

//! 명령행 옵션.

use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
    pub config_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub since_hours: f64,
    pub tick: Duration,
    pub rescan: Duration,
    pub max_finished: usize,
    pub stale: Duration,
    /// 종료 Task 보관 시간. None이면 제한 없음.
    pub keep_finished: Option<Duration>,
    pub once: bool,
    pub ascii: bool,
}

pub const USAGE: &str = "\
claude-task-monitor - Claude Code 백그라운드 Task 실시간 모니터

사용법: claude-task-monitor [옵션]

옵션:
  -c, --config-dir <DIR>   Claude 설정 디렉터리 (기본: $CLAUDE_CONFIG_DIR 또는 ~/.claude)
  -t, --tmp-dir <DIR>      Task 출력 디렉터리 (기본: /tmp/claude-<uid>)
  -s, --since <HOURS>      초기 조회 범위(시간) (기본: 24)
      --tick-ms <MS>       화면 갱신 주기 (기본: 250)
      --rescan-secs <S>    파일 재탐색 주기 (기본: 5)
      --max-finished <N>   보관할 종료 Task 최대 수 (기본: 100)
      --stale-mins <M>     활동이 없으면 Unknown으로 보는 시간(분) (기본: 60)
      --keep-mins <M>      종료 후 이 시간(분)이 지난 Task는 제외, 0이면 제한 없음 (기본: 5)
      --ascii              ●/■ 등 너비가 모호한 기호 대신 ASCII 기호 사용
      --once               TUI 없이 현재 목록을 한 번 출력하고 종료
  -h, --help               도움말
  -V, --version            버전
";

impl Config {
    /// 환경 기반 기본값.
    pub fn defaults() -> Config {
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")))
            .unwrap_or_else(|| PathBuf::from(".claude"));
        // SAFETY: getuid는 항상 성공하며 부작용이 없다.
        let uid = unsafe { libc::getuid() };
        Config {
            config_dir,
            tmp_dir: PathBuf::from(format!("/tmp/claude-{uid}")),
            since_hours: 24.0,
            tick: Duration::from_millis(250),
            rescan: Duration::from_secs(5),
            max_finished: 100,
            stale: Duration::from_secs(60 * 60),
            keep_finished: Some(Duration::from_secs(5 * 60)),
            once: false,
            ascii: false,
        }
    }

    pub fn projects_root(&self) -> PathBuf {
        self.config_dir.join("projects")
    }
}

/// 파싱 결과.
#[derive(Debug)]
pub enum ParseOutcome {
    Run(Config),
    Help,
    Version,
}

/// 인자를 파싱한다. 첫 번째 원소(프로그램 이름)는 제외하고 전달한다.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<ParseOutcome, String> {
    let mut cfg = Config::defaults();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |n: &str| -> Result<String, String> {
            inline
                .clone()
                .or_else(|| it.next())
                .ok_or_else(|| format!("{n} 옵션에 값이 필요합니다"))
        };
        match name.as_str() {
            "-h" | "--help" => return Ok(ParseOutcome::Help),
            "-V" | "--version" => return Ok(ParseOutcome::Version),
            "--once" => cfg.once = true,
            "--ascii" => cfg.ascii = true,
            "-c" | "--config-dir" => cfg.config_dir = PathBuf::from(value(&name)?),
            "-t" | "--tmp-dir" => cfg.tmp_dir = PathBuf::from(value(&name)?),
            "-s" | "--since" => cfg.since_hours = num(&name, &value(&name)?)?,
            "--tick-ms" => {
                cfg.tick = Duration::from_millis(num::<u64>(&name, &value(&name)?)?.max(16))
            }
            "--rescan-secs" => {
                cfg.rescan = Duration::from_secs(num::<u64>(&name, &value(&name)?)?.max(1))
            }
            "--max-finished" => cfg.max_finished = num(&name, &value(&name)?)?,
            "--stale-mins" => {
                cfg.stale = Duration::from_secs(num::<u64>(&name, &value(&name)?)? * 60)
            }
            "--keep-mins" => {
                let m = num::<u64>(&name, &value(&name)?)?;
                cfg.keep_finished = (m > 0).then(|| Duration::from_secs(m * 60));
            }
            other => return Err(format!("알 수 없는 옵션: {other}")),
        }
    }
    if !(cfg.since_hours.is_finite() && cfg.since_hours >= 0.0) {
        return Err("--since 값은 0 이상이어야 합니다".into());
    }
    Ok(ParseOutcome::Run(cfg))
}

fn num<T: std::str::FromStr>(name: &str, v: &str) -> Result<T, String> {
    v.trim()
        .parse()
        .map_err(|_| format!("{name}: 숫자가 아닙니다: {v}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Config {
        match parse_args(args.iter().map(|s| s.to_string())).unwrap() {
            ParseOutcome::Run(c) => c,
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn defaults_and_overrides() {
        let c = run(&[]);
        assert_eq!(c.tick, Duration::from_millis(250));
        assert_eq!(c.rescan, Duration::from_secs(5));
        assert_eq!(c.max_finished, 100);
        assert_eq!(c.since_hours, 24.0);
        assert!(!c.ascii);
        let c = run(&[
            "--since",
            "2",
            "--max-finished=5",
            "-c",
            "/x",
            "--once",
            "--ascii",
        ]);
        assert_eq!(c.since_hours, 2.0);
        assert_eq!(c.max_finished, 5);
        assert_eq!(c.projects_root(), PathBuf::from("/x/projects"));
        assert!(c.once);
        assert!(c.ascii);
    }

    #[test]
    fn keep_mins_option() {
        assert_eq!(run(&[]).keep_finished, Some(Duration::from_secs(5 * 60)));
        assert_eq!(
            run(&["--keep-mins", "10"]).keep_finished,
            Some(Duration::from_secs(600))
        );
        // 0이면 시간 제한 없음
        assert_eq!(run(&["--keep-mins=0"]).keep_finished, None);
    }

    #[test]
    fn errors() {
        assert!(parse_args(["--bogus".to_string()]).is_err());
        assert!(parse_args(["--since".to_string()]).is_err());
        assert!(parse_args(["--since".to_string(), "abc".to_string()]).is_err());
        assert!(matches!(
            parse_args(["-h".to_string()]),
            Ok(ParseOutcome::Help)
        ));
    }
}

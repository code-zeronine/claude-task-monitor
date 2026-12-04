//! 표시용 문자열 유틸리티(한글/Unicode 너비 처리).

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// 제어 문자/줄바꿈을 공백으로 바꾸고 연속 공백을 하나로 줄인다.
pub fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        let c = if c.is_control() || c.is_whitespace() {
            ' '
        } else {
            c
        };
        if c == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// 표시 너비.
pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// 표시 너비 `max` 이하로 자르고, 잘린 경우 `…`을 붙인다.
pub fn truncate(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw > max - 1 {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// 오른쪽을 공백으로 채워 정확히 `w` 너비로 만든다(넘치면 자름).
pub fn pad(s: &str, w: usize) -> String {
    let t = truncate(s, w);
    let tw = width(&t);
    format!("{t}{}", " ".repeat(w.saturating_sub(tw)))
}

/// 경과 시간 포맷: 12s, 3m04s, 1h02m, 2d03h.
pub fn duration(ms: i64) -> String {
    let s = (ms.max(0)) / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else if s < 86400 {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}d{:02}h", s / 86400, (s % 86400) / 3600)
    }
}

/// 목록용 시계 표기: 02:31, 1:05:12, 2d03h.
pub fn clock(ms: i64) -> String {
    let s = (ms.max(0)) / 1000;
    if s < 3600 {
        format!("{:02}:{:02}", s / 60, s % 60)
    } else if s < 86400 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}d{:02}h", s / 86400, (s % 86400) / 3600)
    }
}

/// 모델명 축약: claude-opus-5-5 → opus-5-5
pub fn short_model(m: &str) -> &str {
    m.strip_prefix("claude-").unwrap_or(m)
}

/// 세션 ID 앞 8자.
pub fn short_session(s: &str) -> &str {
    match s.char_indices().nth(8) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// ANSI 이스케이프 시퀀스와 제어 문자(\n, \t 제외)를 제거한다.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for n in chars.by_ref() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' {
                            break;
                        }
                        if n == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            }
        } else if c == '\r' || (c.is_control() && c != '\n' && c != '\t') {
            continue;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_width_truncation() {
        assert_eq!(width("한글abc"), 7);
        assert_eq!(truncate("한글테스트", 5), "한글…");
        assert_eq!(width(&truncate("한글테스트", 6)), 5);
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(pad("한", 4), "한  ");
        assert_eq!(width(&pad("가나다라마", 5)), 5);
    }

    #[test]
    fn one_line_and_ansi() {
        assert_eq!(one_line("a\n\tb   c\r"), "a b c");
        assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m\r\nok"), "red\nok");
    }

    #[test]
    fn durations() {
        assert_eq!(duration(12_000), "12s");
        assert_eq!(duration(184_000), "3m04s");
        assert_eq!(duration(3_720_000), "1h02m");
        assert_eq!(duration(183_600_000), "2d03h");
        assert_eq!(clock(151_000), "02:31");
        assert_eq!(clock(3_912_000), "1:05:12");
        assert_eq!(clock(183_600_000), "2d03h");
        assert_eq!(short_model("claude-opus-5-5"), "opus-5-5");
        assert_eq!(short_session("1e461d7d-5260"), "1e461d7d");
    }
}

//! `<task-notification>` 블록 파서.
//!
//! 알림 본문은 유효한 XML이라고 가정하지 않는다. 닫는 태그가 없거나,
//! 본문에 임의 문자열(코드, 마크다운, 다른 태그)이 섞여 있어도 가능한 만큼만 추출한다.

/// 추출된 알림 필드. 모든 필드는 선택적이다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawNotification {
    pub task_id: Option<String>,
    pub tool_use_id: Option<String>,
    pub output_file: Option<String>,
    pub status: Option<String>,
    pub summary: Option<String>,
    pub result: Option<String>,
}

const OPEN: &str = "<task-notification>";
const CLOSE: &str = "</task-notification>";

/// 문자열에서 모든 `<task-notification>` 블록을 추출한다.
/// `task-id`가 없는 블록은 버린다.
pub fn extract_notifications(text: &str) -> Vec<RawNotification> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let body_start = start + OPEN.len();
        let after = &rest[body_start..];
        // 블록 끝: 다음 여는 태그 직전까지. 그 범위 안의 마지막 닫는 태그가 있으면 거기까지.
        let next_open = after.find(OPEN).unwrap_or(after.len());
        let region = &after[..next_open];
        let body = match region.rfind(CLOSE) {
            Some(i) => &region[..i],
            None => region,
        };
        if let Some(n) = parse_block(body) {
            out.push(n);
        }
        rest = &after[next_open..];
    }
    out
}

fn parse_block(body: &str) -> Option<RawNotification> {
    let task_id = single_line_tag(body, "task-id")?;
    if task_id.is_empty() {
        return None;
    }
    Some(RawNotification {
        task_id: Some(task_id),
        tool_use_id: single_line_tag(body, "tool-use-id"),
        output_file: single_line_tag(body, "output-file"),
        status: single_line_tag(body, "status"),
        summary: multi_line_tag(body, "summary", false),
        result: multi_line_tag(body, "result", true),
    })
}

/// 한 줄짜리 태그 값. 닫는 태그나 줄바꿈 중 먼저 나오는 곳까지.
fn single_line_tag(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = body.find(&open)? + open.len();
    let rest = &body[start..];
    let end_close = rest.find(&close).unwrap_or(rest.len());
    let end_nl = rest.find('\n').unwrap_or(rest.len());
    let value = unescape(rest[..end_close.min(end_nl)].trim());
    if value.is_empty() { None } else { Some(value) }
}

/// 여러 줄 태그 값. `last_close`가 true면 본문 안 마지막 닫는 태그를 사용한다
/// (결과 본문에 같은 이름의 태그가 섞여 있을 수 있음).
fn multi_line_tag(body: &str, tag: &str, last_close: bool) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = body.find(&open)? + open.len();
    let rest = &body[start..];
    let end = if last_close {
        rest.rfind(&close)
    } else {
        rest.find(&close)
    };
    let raw = match end {
        Some(e) => &rest[..e],
        // 닫는 태그가 없으면 다음 알려진 태그 시작 전까지(없으면 끝까지).
        None => {
            let mut e = rest.len();
            for t in ["<note>", "<result>", "<usage>", "<summary>", "<status>"] {
                if let Some(i) = rest.find(t) {
                    e = e.min(i);
                }
            }
            &rest[..e]
        }
    };
    let value = unescape(raw.trim());
    if value.is_empty() { None } else { Some(value) }
}

/// 기본 XML 엔티티와 숫자 문자 참조를 해제한다. 잘못된 엔티티는 그대로 둔다.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let semi = tail.as_bytes().iter().take(12).position(|&b| b == b';');
        let replaced = semi.and_then(|j| {
            let ent = &tail[1..j];
            let ch = match ent {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    let num = if let Some(hex) =
                        ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X"))
                    {
                        u32::from_str_radix(hex, 16).ok()
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        dec.parse::<u32>().ok()
                    } else {
                        None
                    };
                    num.and_then(char::from_u32)
                }
            };
            ch.map(|c| (c, j + 1))
        });
        match replaced {
            Some((c, len)) => {
                out.push(c);
                rest = &tail[len..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bash_notification() {
        let s = "<task-notification>\n<task-id>b1</task-id>\n<tool-use-id>toolu_1</tool-use-id>\n<output-file>/tmp/claude-1000/p/s1/tasks/b1.output</output-file>\n<status>completed</status>\n<summary>Background command \"a 2&gt;&amp;1 | 한글\" completed (exit code 0)</summary>\n</task-notification>";
        let n = extract_notifications(s);
        assert_eq!(n.len(), 1);
        let n = &n[0];
        assert_eq!(n.task_id.as_deref(), Some("b1"));
        assert_eq!(n.tool_use_id.as_deref(), Some("toolu_1"));
        assert_eq!(n.status.as_deref(), Some("completed"));
        assert_eq!(
            n.summary.as_deref(),
            Some("Background command \"a 2>&1 | 한글\" completed (exit code 0)")
        );
    }

    #[test]
    fn result_may_contain_tags_and_is_not_xml() {
        let s = "<task-notification><task-id>a1</task-id><status>completed</status><summary>Agent \"x\" finished</summary><note>n</note><result>## Done\n<b>bold</b> </result> inner <x & y\n</result></task-notification>";
        let n = &extract_notifications(s)[0];
        assert_eq!(
            n.result.as_deref(),
            Some("## Done\n<b>bold</b> </result> inner <x & y")
        );
    }

    #[test]
    fn missing_close_tags_and_multiple_blocks() {
        let s = "<task-notification>\n<task-id>b1\n<status>killed\n<summary>cut off\n<task-notification><task-id>b2</task-id><status>failed</status>";
        let n = extract_notifications(s);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].task_id.as_deref(), Some("b1"));
        assert_eq!(n[0].status.as_deref(), Some("killed"));
        assert_eq!(n[0].summary.as_deref(), Some("cut off"));
        assert_eq!(n[1].task_id.as_deref(), Some("b2"));
        assert_eq!(n[1].status.as_deref(), Some("failed"));
    }

    #[test]
    fn block_without_task_id_is_ignored() {
        assert!(
            extract_notifications(
                "<task-notification><status>completed</status></task-notification>"
            )
            .is_empty()
        );
        assert!(extract_notifications("no tags here").is_empty());
    }

    #[test]
    fn unescape_handles_bad_entities() {
        assert_eq!(
            unescape("a &lt;b&gt; &#65;&#x42; &bogus; & end&"),
            "a <b> AB &bogus; & end&"
        );
        assert_eq!(unescape("한글 &amp; 유니코드"), "한글 & 유니코드");
    }
}

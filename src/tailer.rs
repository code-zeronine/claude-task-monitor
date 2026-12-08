//! byte offset 기반 증분 JSONL 리더.
//!
//! - 마지막으로 읽은 위치부터 새로 추가된 바이트만 읽는다.
//! - 줄바꿈으로 끝나지 않은 마지막 조각은 보관했다가 다음 읽기에서 이어 붙인다.
//! - 파일이 줄어들거나(truncate) 교체(inode 변경)되면 처음부터 다시 읽는다.
//! - 파일은 읽기 전용으로만 연다.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// 한 번에 읽는 최대 바이트(메모리 상한).
const CHUNK: usize = 4 * 1024 * 1024;
/// 비정상적으로 긴(줄바꿈 없는) 조각의 최대 보관 크기.
const MAX_PARTIAL: usize = 64 * 1024 * 1024;

#[derive(Debug)]
pub struct Tailer {
    path: PathBuf,
    offset: u64,
    inode: Option<u64>,
    partial: Vec<u8>,
}

impl Tailer {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Tailer {
            path: path.into(),
            offset: 0,
            inode: None,
            partial: Vec::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// 현재 크기가 읽은 위치와 다르면 true(재탐색 시 누락 이벤트 보정용).
    pub fn has_pending(&self, len: u64) -> bool {
        len != self.offset
    }

    /// 새로 완성된 라인들을 `on_line`으로 전달한다. 읽은 바이트 수를 반환한다.
    pub fn read_new(&mut self, mut on_line: impl FnMut(&str)) -> io::Result<u64> {
        let mut file = File::open(&self.path)?;
        let meta = file.metadata()?;
        let ino = meta.ino();
        if self.inode.is_some_and(|i| i != ino) || meta.len() < self.offset {
            self.offset = 0;
            self.partial.clear();
        }
        self.inode = Some(ino);
        if meta.len() == self.offset {
            return Ok(0);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut total = 0u64;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            self.offset += n as u64;
            self.consume(&buf[..n], &mut on_line);
        }
        Ok(total)
    }

    fn consume(&mut self, data: &[u8], on_line: &mut impl FnMut(&str)) {
        let mut start = 0;
        for (i, b) in data.iter().enumerate() {
            if *b != b'\n' {
                continue;
            }
            let piece = &data[start..i];
            if self.partial.is_empty() {
                emit(piece, on_line);
            } else {
                self.partial.extend_from_slice(piece);
                let line = std::mem::take(&mut self.partial);
                emit(&line, on_line);
            }
            start = i + 1;
        }
        if start < data.len() {
            self.partial.extend_from_slice(&data[start..]);
            if self.partial.len() > MAX_PARTIAL {
                // 줄바꿈 없는 거대 조각은 버린다(메모리 보호).
                self.partial.clear();
            }
        }
    }
}

fn emit(bytes: &[u8], on_line: &mut impl FnMut(&str)) {
    let line = String::from_utf8_lossy(bytes);
    let line = line.trim_end_matches('\r');
    if !line.trim().is_empty() {
        on_line(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpfile(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ctm-tailer-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("f.jsonl")
    }

    fn collect(t: &mut Tailer) -> Vec<String> {
        let mut v = Vec::new();
        t.read_new(|l| v.push(l.to_string())).unwrap();
        v
    }

    #[test]
    fn incremental_and_partial_lines() {
        let p = tmpfile("partial");
        std::fs::write(&p, "{\"a\":1}\n{\"b\":").unwrap();
        let mut t = Tailer::new(&p);
        assert_eq!(collect(&mut t), vec!["{\"a\":1}"]);
        assert_eq!(collect(&mut t), Vec::<String>::new());
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all("\"한글\"}\n{\"c\":3}\n".as_bytes()).unwrap();
        assert_eq!(collect(&mut t), vec!["{\"b\":\"한글\"}", "{\"c\":3}"]);
    }

    #[test]
    fn multibyte_split_across_writes() {
        let p = tmpfile("utf8");
        let s = "{\"k\":\"가\"}\n".as_bytes();
        std::fs::write(&p, &s[..9]).unwrap();
        let mut t = Tailer::new(&p);
        assert!(collect(&mut t).is_empty());
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(&s[9..]).unwrap();
        assert_eq!(collect(&mut t), vec!["{\"k\":\"가\"}"]);
    }

    #[test]
    fn truncation_restarts() {
        let p = tmpfile("trunc");
        std::fs::write(&p, "line-one-long\nline-two\n").unwrap();
        let mut t = Tailer::new(&p);
        assert_eq!(collect(&mut t).len(), 2);
        std::fs::write(&p, "new\n").unwrap();
        assert_eq!(collect(&mut t), vec!["new"]);
    }

    #[test]
    fn missing_file_is_error_not_panic() {
        let mut t = Tailer::new("/nonexistent/ctm/x.jsonl");
        assert!(t.read_new(|_| {}).is_err());
    }
}

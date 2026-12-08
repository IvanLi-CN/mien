//! 运行时结构化日志：有界尾部、脱敏与轮转骨架。

use serde::Serialize;
use std::{collections::VecDeque, path::PathBuf, sync::Mutex};

/// 内存尾部默认保留的行数与字节上限；文件轮转由 `rotate_bytes` / `rotate_keep` 管。
pub const DEFAULT_MAX_LINES: usize = 1024;
pub const DEFAULT_MAX_BYTES: usize = 512 * 1024;

/// 单个 `runtime.jsonl` 的大小上限，超过即轮转。
///
/// SPEC REQ-RUNTIME-015 只给上限（单文件 10 MB、最多 5 个文件）；8 MiB 与 1 个
/// 轮转文件都在其内，并且磁盘占用可预期：最坏 16 MiB。
pub const DEFAULT_ROTATE_BYTES: u64 = 8 * 1024 * 1024;

/// 保留的轮转文件个数。
pub const DEFAULT_ROTATE_KEEP: usize = 1;

#[derive(Debug, Serialize)]
struct LogLine<'a> {
    ts: String,
    stream: &'a str,
    line: String,
}

#[derive(Debug)]
struct LogState {
    lines: VecDeque<String>,
    bytes: usize,
}

/// 每个档案日志的内存尾部与 JSONL 文件写入器。
pub struct RuntimeLogs {
    dir: PathBuf,
    max_lines: usize,
    max_bytes: usize,
    rotate_bytes: u64,
    rotate_keep: usize,
    state: Mutex<LogState>,
}

/// 当前写入的文件名；轮转文件是它加 `.N`。
const LOG_FILE: &str = "runtime.jsonl";

impl RuntimeLogs {
    pub fn new(dir: impl Into<PathBuf>) -> std::io::Result<Self> {
        Self::with_limits(dir, DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES)
    }

    pub fn with_limits(
        dir: impl Into<PathBuf>,
        max_lines: usize,
        max_bytes: usize,
    ) -> std::io::Result<Self> {
        Self::with_rotation(
            dir,
            max_lines,
            max_bytes,
            DEFAULT_ROTATE_BYTES,
            DEFAULT_ROTATE_KEEP,
        )
    }

    /// 同时指定内存尾部和文件轮转参数；测试用小的上限验证轮转。
    pub fn with_rotation(
        dir: impl Into<PathBuf>,
        max_lines: usize,
        max_bytes: usize,
        rotate_bytes: u64,
        rotate_keep: usize,
    ) -> std::io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            max_lines: max_lines.max(1),
            max_bytes: max_bytes.max(128),
            rotate_bytes: rotate_bytes.max(1),
            // 至少保留一个轮转文件；否则轮转等于丢弃历史，与"保留上一份"的语义相反。
            rotate_keep: rotate_keep.max(1),
            state: Mutex::new(LogState {
                lines: VecDeque::new(),
                bytes: 0,
            }),
        })
    }

    pub fn record(&self, stream: &str, line: &str) {
        let redacted = redact(line);
        let json = serde_json::to_string(&LogLine {
            ts: crate::storage::now_utc(),
            stream,
            line: redacted,
        })
        .unwrap_or_else(|_| "{\"line\":\"[redacted]\"}".into());
        let mut state = self.state.lock().expect("log lock");
        state.bytes += json.len();
        state.lines.push_back(json.clone());
        while state.lines.len() > self.max_lines || state.bytes > self.max_bytes {
            if let Some(old) = state.lines.pop_front() {
                state.bytes = state.bytes.saturating_sub(old.len());
            }
        }
        drop(state);
        let _ = self.append_rotated(&json);
    }

    pub fn tail(&self, limit: usize) -> Vec<String> {
        let state = self.state.lock().expect("log lock");
        state
            .lines
            .iter()
            .rev()
            .take(limit.min(1000))
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    fn append_rotated(&self, line: &str) -> std::io::Result<()> {
        use std::io::Write;
        let path = self.dir.join(LOG_FILE);
        self.rotate_if_needed(&path)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{line}")
    }

    /// 从磁盘读尾部，不依赖进程内的 `RuntimeLogs` 实例。
    ///
    /// 服务端重启后内存尾部为空，但 `<data-root>/profiles/<id>/logs/runtime.jsonl`
    /// 与轮转文件仍在，日志端点必须仍能回答（`RT-025`）。文件按写入顺序追加，
    /// 因此老轮转在前、当前文件在后。
    pub fn tail_from_dir(dir: &std::path::Path, limit: usize) -> std::io::Result<Vec<String>> {
        let limit = limit.clamp(1, 1000);
        // 轮转编号越大越老；先读最老，最后读当前文件。
        let mut lines: VecDeque<String> = VecDeque::new();
        let mut paths: Vec<PathBuf> = (1..=DEFAULT_ROTATE_KEEP)
            .rev()
            .map(|index| dir.join(format!("{LOG_FILE}.{index}")))
            .collect();
        paths.push(dir.join(LOG_FILE));
        for path in paths {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                // 写入时已经脱敏过；这里再做一次，覆盖旧版本留下的未脱敏文件。
                // 日志端点的契约是"响应无凭据"，不能依赖文件是在哪个版本写的。
                lines.push_back(redact(line));
                if lines.len() > limit {
                    lines.pop_front();
                }
            }
        }
        Ok(lines.into_iter().collect())
    }

    /// 超过上限就把当前文件往后挤一位，最老的被删掉。
    ///
    /// 先删最老的再改名，因此磁盘占用永远不超过
    /// `(rotate_keep + 1) * rotate_bytes` 再加上一条日志。
    fn rotate_if_needed(&self, path: &std::path::Path) -> std::io::Result<()> {
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.len() >= self.rotate_bytes => {}
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        let oldest = self.dir.join(format!("{LOG_FILE}.{}", self.rotate_keep));
        let _ = std::fs::remove_file(oldest);
        for index in (1..self.rotate_keep).rev() {
            let old = self.dir.join(format!("{LOG_FILE}.{index}"));
            if old.exists() {
                let _ = std::fs::rename(&old, self.dir.join(format!("{LOG_FILE}.{}", index + 1)));
            }
        }
        std::fs::rename(path, self.dir.join(format!("{LOG_FILE}.1")))
    }
}

/// 脱敏凭据、Cookie、授权头与完整 URL。
pub fn redact(input: &str) -> String {
    let mut output = input.to_owned();
    for key in [
        "password",
        "passwd",
        "token",
        "cookie",
        "authorization",
        "proxy_url",
        "share_url",
    ] {
        output = redact_key(&output, key);
    }
    let mut sanitized = String::with_capacity(output.len());
    let mut rest = output.as_str();
    while let Some(start) = rest.find("http://").or_else(|| rest.find("https://")) {
        sanitized.push_str(&rest[..start]);
        let end = rest[start..]
            .find(char::is_whitespace)
            .map_or(rest.len(), |index| start + index);
        sanitized.push_str("[redacted-url]");
        rest = &rest[end..];
    }
    sanitized.push_str(rest);
    sanitized
}

fn redact_key(input: &str, key: &str) -> String {
    let mut output = input.to_owned();
    for separator in [format!("{key}="), format!("\"{key}\":")] {
        let lower = output.to_ascii_lowercase();
        let Some(offset) = lower.find(&separator) else {
            continue;
        };
        let value_start = offset + separator.len();
        let value_end = output[value_start..]
            .find(char::is_whitespace)
            .map_or(output.len(), |index| value_start + index);
        output.replace_range(value_start..value_end, "[redacted]");
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    // PRD-FR-030
    #[test]
    fn redacts_secrets_and_urls() {
        let text = redact("token=secret Cookie=abc https://user:pass@example.invalid/path");
        assert!(!text.contains("secret"));
        assert!(!text.contains("example.invalid"));
    }
    #[test]
    fn tail_is_bounded() {
        let dir = std::env::temp_dir().join(format!("mien-log-{}", std::process::id()));
        let logs = RuntimeLogs::with_limits(&dir, 2, 256).unwrap();
        logs.record("stderr", "a");
        logs.record("stderr", "b");
        logs.record("stderr", "c");
        assert_eq!(logs.tail(100).len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 每行约 102 字节（`ts` + 转义后的 JSON），所以 400 字节上限大约每 4 行轮转一次。
    fn rotation_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mien-log-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn rotation_caps_the_file_and_keeps_one_previous() {
        let dir = rotation_dir("rotation");
        let logs = RuntimeLogs::with_rotation(&dir, 1024, 64 * 1024, 400, 1).expect("logs");
        let line = "x".repeat(40);
        for _ in 0..40 {
            logs.record("stdout", &line);
        }
        let current = dir.join("runtime.jsonl");
        let previous = dir.join("runtime.jsonl.1");
        assert!(current.is_file(), "the live file is recreated");
        assert!(previous.is_file(), "exactly one rotated file is kept");
        assert!(!dir.join("runtime.jsonl.2").exists(), "no second rotation");
        let total: u64 = [&current, &previous]
            .iter()
            .map(|path| std::fs::metadata(path).expect("metadata").len())
            .sum();
        // 每个文件都小于上限加一行，总量因此小于两倍上限加两行。
        assert!(total < 1000, "rotation must bound the total, got {total}");
        let lines = std::fs::read_to_string(&previous)
            .expect("previous")
            .lines()
            .count();
        assert!(lines > 0, "the rotated file keeps real log lines");
        let _ = std::fs::remove_dir_all(dir);
    }

    // PRD-NFR-008
    #[test]
    fn the_structured_prefix_survives_rotation() {
        let dir = rotation_dir("prefix");
        let logs = RuntimeLogs::with_rotation(&dir, 1024, 64 * 1024, 200, 1).expect("logs");
        for index in 0..10 {
            logs.record("stderr", &format!("line {index} token=secret"));
        }
        let current = std::fs::read_to_string(dir.join("runtime.jsonl")).expect("current");
        let previous = std::fs::read_to_string(dir.join("runtime.jsonl.1")).expect("previous");
        for file in [&current, &previous] {
            for line in file.lines() {
                let parsed: serde_json::Value = serde_json::from_str(line).expect("JSON Lines");
                assert!(parsed["ts"].is_string(), "ts prefix: {line}");
                assert!(matches!(
                    parsed["stream"].as_str(),
                    Some("stdout" | "stderr")
                ));
                assert!(!line.contains("secret"), "redaction still applies: {line}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

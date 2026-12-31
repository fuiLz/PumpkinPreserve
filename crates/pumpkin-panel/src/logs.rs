use pumpkin_core::logging::LogTap;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

pub const MIN_LOG_BUFFER_LINES: usize = 64;
pub const MAX_LOG_BUFFER_LINES: usize = 10_000;
pub const DEFAULT_MAX_LOG_BUFFER_BYTES: usize = 4 * 1024 * 1024; // 4 MiB hard cap
pub const DEFAULT_MAX_LOG_LINE_BYTES: usize = 8 * 1024; // 8 KiB per line cap
const BROADCAST_CHANNEL_CAPACITY: usize = 512;
const TRUNCATED_SUFFIX: &str = " ... [truncated]";

struct LogRingState {
    lines: VecDeque<String>,
    total_bytes: usize,
}

/// Bounded in-memory ring buffer + live broadcast channel for console log lines.
///
/// Enforces hard caps on line count, per-line byte size, and aggregate buffered bytes
/// so long server uptime or log bursts cannot cause unbounded memory growth.
pub struct LogBuffer {
    state: Mutex<LogRingState>,
    max_lines: usize,
    max_bytes: usize,
    max_line_bytes: usize,
    tx: broadcast::Sender<String>,
}

impl LogBuffer {
    #[must_use]
    pub fn new(capacity: usize) -> Arc<Self> {
        let max_lines = capacity.clamp(MIN_LOG_BUFFER_LINES, MAX_LOG_BUFFER_LINES);
        Self::with_limits(
            max_lines,
            DEFAULT_MAX_LOG_BUFFER_BYTES,
            DEFAULT_MAX_LOG_LINE_BYTES,
        )
    }

    #[must_use]
    pub fn with_limits(max_lines: usize, max_bytes: usize, max_line_bytes: usize) -> Arc<Self> {
        let clamped_lines = max_lines.clamp(1, MAX_LOG_BUFFER_LINES);
        let clamped_line_bytes = max_line_bytes.clamp(64, DEFAULT_MAX_LOG_LINE_BYTES * 8);
        let clamped_bytes = max_bytes.clamp(clamped_line_bytes, 64 * 1024 * 1024);
        let (tx, _) = broadcast::channel(BROADCAST_CHANNEL_CAPACITY);
        Arc::new(Self {
            state: Mutex::new(LogRingState {
                lines: VecDeque::with_capacity(clamped_lines.min(1024)),
                total_bytes: 0,
            }),
            max_lines: clamped_lines,
            max_bytes: clamped_bytes,
            max_line_bytes: clamped_line_bytes,
            tx,
        })
    }

    pub fn push_line(&self, raw_line: &str) {
        let cleaned = truncate_utf8_bytes(&strip_ansi(raw_line), self.max_line_bytes);
        if cleaned.is_empty() {
            return;
        }
        let line_bytes = cleaned.len();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while guard.lines.len() >= self.max_lines
            || (!guard.lines.is_empty()
                && guard.total_bytes.saturating_add(line_bytes) > self.max_bytes)
        {
            if let Some(evicted) = guard.lines.pop_front() {
                guard.total_bytes = guard.total_bytes.saturating_sub(evicted.len());
            } else {
                break;
            }
        }
        guard.total_bytes = guard.total_bytes.saturating_add(line_bytes);
        guard.lines.push_back(cleaned.clone());
        drop(guard);
        let _ = self.tx.send(cleaned);
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<String> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.lines.iter().cloned().collect()
    }

    /// Returns `(line_count, total_bytes)` currently retained in the ring buffer.
    #[must_use]
    pub fn stats(&self) -> (usize, usize) {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (guard.lines.len(), guard.total_bytes)
    }

    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }

    #[must_use]
    pub fn as_log_tap(self: &Arc<Self>) -> LogTap {
        let buf = Arc::clone(self);
        Arc::new(move |line: &str| {
            buf.push_line(line);
        })
    }
}

/// Truncates `input` to at most `max_bytes` UTF-8 bytes on a valid char boundary.
#[must_use]
pub fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    if max_bytes <= TRUNCATED_SUFFIX.len() {
        let mut end = max_bytes;
        while end > 0 && !input.is_char_boundary(end) {
            end -= 1;
        }
        return input[..end].to_string();
    }
    let mut prefix_end = max_bytes - TRUNCATED_SUFFIX.len();
    while prefix_end > 0 && !input.is_char_boundary(prefix_end) {
        prefix_end -= 1;
    }
    let mut out = String::with_capacity(prefix_end + TRUNCATED_SUFFIX.len());
    out.push_str(&input[..prefix_end]);
    out.push_str(TRUNCATED_SUFFIX);
    out
}

/// Strips ANSI CSI/OSC escape sequences and trailing CR so browser console output stays clean.
#[must_use]
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_caps_lines_and_strips_ansi() {
        let buf = LogBuffer::new(64);
        for i in 0..80 {
            buf.push_line(&format!("\x1b[32mline {i}\x1b[0m"));
        }
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 64);
        assert_eq!(snap.first().map(String::as_str), Some("line 16"));
        assert_eq!(snap.last().map(String::as_str), Some("line 79"));
    }

    #[test]
    fn ring_buffer_enforces_hard_byte_cap_and_per_line_truncation() {
        let buf = LogBuffer::with_limits(100, 256, 80);
        // Push an oversized multi-byte UTF-8 line and verify char-boundary truncation.
        let giant = "你".repeat(60); // 180 bytes
        buf.push_line(&giant);
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 1);
        assert!(snap[0].len() <= 80);
        assert!(snap[0].ends_with(TRUNCATED_SUFFIX));

        // Push many 64-byte lines; total retained bytes must stay <= 256.
        for i in 0..20 {
            let line = format!("row-{i:02}-{}", "x".repeat(56));
            buf.push_line(&line);
        }
        let (count, bytes) = buf.stats();
        assert!(bytes <= 256, "retained bytes {bytes} exceeded 256");
        assert!(count <= 4, "expected at most 4 lines of ~63 bytes, got {count}");
        let snap = buf.snapshot();
        assert!(snap.last().unwrap().starts_with("row-19-"));
    }

    #[test]
    fn constructor_clamps_extreme_line_capacity() {
        let tiny = LogBuffer::new(0);
        for i in 0..80 {
            tiny.push_line(&format!("t{i}"));
        }
        assert_eq!(tiny.snapshot().len(), MIN_LOG_BUFFER_LINES);

        let huge = LogBuffer::new(usize::MAX);
        assert_eq!(huge.max_lines, MAX_LOG_BUFFER_LINES);
        assert_eq!(huge.max_bytes, DEFAULT_MAX_LOG_BUFFER_BYTES);
    }

    #[test]
    fn strip_ansi_handles_osc_and_cr() {
        let raw = "\x1b]0;Window Title\x07\x1b[31mError\x1b[0m\r";
        assert_eq!(strip_ansi(raw), "Error");
    }
}

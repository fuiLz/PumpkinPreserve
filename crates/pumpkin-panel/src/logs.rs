use pumpkin_core::logging::LogTap;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Bounded in-memory ring buffer + live broadcast channel for console log lines.
pub struct LogBuffer {
    lines: Mutex<VecDeque<String>>,
    capacity: usize,
    tx: broadcast::Sender<String>,
}

impl LogBuffer {
    #[must_use]
    pub fn new(capacity: usize) -> Arc<Self> {
        let cap = capacity.max(64);
        let (tx, _) = broadcast::channel(256);
        Arc::new(Self {
            lines: Mutex::new(VecDeque::with_capacity(cap)),
            capacity: cap,
            tx,
        })
    }

    pub fn push_line(&self, raw_line: &str) {
        let cleaned = strip_ansi(raw_line);
        if cleaned.is_empty() {
            return;
        }
        let mut guard = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(cleaned.clone());
        drop(guard);
        let _ = self.tx.send(cleaned);
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<String> {
        let guard = self
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.iter().cloned().collect()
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

/// Strips ANSI SGR escape sequences so browser console output stays clean.
#[must_use]
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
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
}

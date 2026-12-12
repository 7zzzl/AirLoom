//! Thread-safe ring-buffer diagnostic logger with a text export.
//!
//! The core keeps the last `capacity` log records in memory. Hosts surface them
//! through [`export_logs`] / the FFI `export_logs()` method so a user can copy a
//! diagnostic dump without any network round-trip.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};

/// Severity of a log record, ordered from most to least severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN",
            LogLevel::Info => "INFO",
            LogLevel::Debug => "DEBUG",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogRecord {
    pub ts_ms: u64,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

impl LogRecord {
    fn format(&self) -> String {
        let ts = Local
            .timestamp_millis_opt(self.ts_ms as i64)
            .single()
            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
            .unwrap_or_else(|| self.ts_ms.to_string());
        format!(
            "[{ts}][{}][{}] {}",
            self.level.as_str(),
            self.target,
            self.message
        )
    }
}

/// Fixed-capacity ring buffer of [`LogRecord`]s.
pub struct RingLog {
    capacity: usize,
    records: Mutex<VecDeque<LogRecord>>,
}

impl RingLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            records: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Appends a record, evicting the oldest ones once the capacity is reached.
    pub fn push(&self, level: LogLevel, target: impl Into<String>, message: impl Into<String>) {
        let record = LogRecord {
            ts_ms: now_ms(),
            level,
            target: target.into(),
            message: message.into(),
        };
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(record);
    }

    pub fn len(&self) -> usize {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// All retained records, oldest first.
    pub fn snapshot(&self) -> Vec<LogRecord> {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// Export as a newline-separated text block, oldest first.
    pub fn export(&self) -> String {
        self.snapshot()
            .iter()
            .map(LogRecord::format)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static GLOBAL_LOG: OnceLock<RingLog> = OnceLock::new();

/// Returns the process-wide log ring (1000 records by default).
pub fn global() -> &'static RingLog {
    GLOBAL_LOG.get_or_init(|| RingLog::new(1000))
}

/// Replaces the process-wide ring with one of `capacity` records.
///
/// Must be called before anything logs; subsequent calls are ignored.
pub fn init(capacity: usize) {
    let _ = GLOBAL_LOG.set(RingLog::new(capacity));
}

pub fn log(level: LogLevel, target: &str, message: impl Into<String>) {
    global().push(level, target, message);
}

/// Exports the process-wide diagnostics as text.
pub fn export_logs() -> String {
    global().export()
}

/// Installs a panic hook that records panics in the diagnostic ring.
pub fn install_panic_hook() {
    static HOOK: OnceLock<()> = OnceLock::new();
    if HOOK.set(()).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        log(
            LogLevel::Error,
            "panic",
            format!("{payload} at {location}"),
        );
        previous(info);
    }));
}

#[macro_export]
macro_rules! log_error {
    ($target:expr, $($arg:tt)*) => {
        $crate::logging::log($crate::logging::LogLevel::Error, $target, format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_warn {
    ($target:expr, $($arg:tt)*) => {
        $crate::logging::log($crate::logging::LogLevel::Warn, $target, format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_info {
    ($target:expr, $($arg:tt)*) => {
        $crate::logging::log($crate::logging::LogLevel::Info, $target, format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_debug {
    ($target:expr, $($arg:tt)*) => {
        $crate::logging::log($crate::logging::LogLevel::Debug, $target, format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_oldest_and_exports_in_order() {
        let ring = RingLog::new(3);
        ring.push(LogLevel::Info, "t", "one");
        ring.push(LogLevel::Warn, "t", "two");
        ring.push(LogLevel::Error, "t", "three");
        assert_eq!(ring.len(), 3);

        ring.push(LogLevel::Debug, "t", "four");
        assert_eq!(ring.len(), 3);

        let snapshot = ring.snapshot();
        assert_eq!(snapshot[0].message, "two");
        assert_eq!(snapshot[1].message, "three");
        assert_eq!(snapshot[2].message, "four");

        let exported = ring.export();
        assert!(!exported.contains("one"));
        assert!(exported.contains("two"));
        assert!(exported.contains("[DEBUG][t] four"));
        assert!(exported.lines().count() == 3);
    }

    #[test]
    fn ring_buffer_clear() {
        let ring = RingLog::new(2);
        ring.push(LogLevel::Info, "t", "x");
        ring.clear();
        assert!(ring.is_empty());
    }
}

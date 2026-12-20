//! Mutually exclusive system-sleep prevention.
//!
//! Windows only offers one correct primitive here: a power request created with
//! `PowerCreateRequest` and armed with `PowerSetRequest(PowerRequestSystemRequired)`.
//! `PowerRequestDisplayRequired` is never used, so the screen may turn off.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
};
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerMode {
    Off,
    Transfer,
    Block,
}

impl PowerMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PowerMode::Off => "off",
            PowerMode::Transfer => "transfer",
            PowerMode::Block => "block",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PowerStatus {
    pub mode: String,
    pub transfer_prevent_sleep: bool,
    pub block_sleep: bool,
    pub timeout_secs: u64,
    pub busy: bool,
    /// Seconds until the transfer stay-awake request expires (None = no countdown).
    pub remaining_secs: Option<u64>,
    /// Last kernel power-request failure, surfaced to the UI until it recovers.
    pub error: Option<String>,
}

struct Inner {
    mode: PowerMode,
    timeout: Duration,
    busy: bool,
    idle_since: Option<Instant>,
    /// Raw power-request handle; kept as isize so the struct stays Send.
    handle: Option<isize>,
    error: Option<String>,
}

pub struct PowerManager {
    inner: Mutex<Inner>,
}

impl PowerManager {
    pub fn new(timeout_secs: u64, transfer: bool, block: bool) -> Self {
        let timeout = Duration::from_secs(if timeout_secs == 0 { 600 } else { timeout_secs });
        let manager = Self {
            inner: Mutex::new(Inner {
                mode: PowerMode::Off,
                timeout,
                busy: false,
                idle_since: None,
                handle: None,
                error: None,
            }),
        };
        manager.apply(transfer, block, timeout_secs);
        manager
    }

    /// Applies the two-item settings model. They are mutually exclusive:
    /// block-sleep (item 2) wins when both arrive true.
    pub fn apply(&self, transfer: bool, block: bool, timeout_secs: u64) {
        let mut inner = self.inner.lock().unwrap();
        if timeout_secs != 0 {
            inner.timeout = Duration::from_secs(timeout_secs);
        }
        if block {
            inner.mode = PowerMode::Block;
        } else if transfer {
            inner.mode = PowerMode::Transfer;
        } else {
            inner.mode = PowerMode::Off;
        }
        if inner.mode == PowerMode::Transfer && !inner.busy {
            inner.idle_since.get_or_insert_with(Instant::now);
        } else {
            inner.idle_since = None;
        }
        inner.sync_handle();
    }

    pub fn set_busy(&self, busy: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.busy = busy;
        if inner.mode == PowerMode::Transfer {
            if busy {
                inner.idle_since = None;
            } else if inner.idle_since.is_none() {
                inner.idle_since = Some(Instant::now());
            }
        }
    }

    pub fn timeout(&self, timeout_secs: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.timeout = Duration::from_secs(timeout_secs);
        if inner.mode == PowerMode::Transfer && inner.idle_since.is_some() && !inner.busy {
            inner.idle_since = Some(Instant::now());
        }
    }

    /// Called once a second. Returns true when a transfer request expired.
    pub fn tick(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.mode != PowerMode::Transfer || inner.busy {
            return false;
        }
        let expired = inner
            .idle_since
            .map(|since| since.elapsed() >= inner.timeout)
            .unwrap_or(false);
        if expired {
            inner.mode = PowerMode::Off;
            inner.idle_since = None;
            inner.sync_handle();
            true
        } else {
            false
        }
    }

    pub fn status(&self) -> PowerStatus {
        let inner = self.inner.lock().unwrap();
        let remaining = if inner.mode == PowerMode::Transfer && !inner.busy {
            inner.idle_since.map(|since| {
                inner
                    .timeout
                    .saturating_sub(since.elapsed())
                    .as_secs()
                    .saturating_add(1)
            })
        } else {
            None
        };
        PowerStatus {
            mode: inner.mode.as_str().to_string(),
            transfer_prevent_sleep: inner.mode == PowerMode::Transfer,
            block_sleep: inner.mode == PowerMode::Block,
            timeout_secs: inner.timeout.as_secs(),
            busy: inner.busy,
            remaining_secs: remaining,
            error: inner.error.clone(),
        }
    }
}

impl Inner {
    fn sync_handle(&mut self) {
        match self.mode {
            PowerMode::Off => {
                self.error = None;
                self.release();
            }
            PowerMode::Transfer | PowerMode::Block => self.acquire(),
        }
    }

    fn acquire(&mut self) {
        if self.handle.is_some() {
            self.error = None;
            return;
        }
        let reason = if self.mode == PowerMode::Block {
            "轻络 is blocking system sleep"
        } else {
            "轻络 is transferring files"
        };
        let mut wide: Vec<u16> = reason.encode_utf16().chain(std::iter::once(0)).collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(wide.as_mut_ptr()),
            },
        };
        // SAFETY: the context borrows a valid, NUL-terminated UTF-16 buffer for
        // the duration of the call; the returned handle is owned by us.
        unsafe {
            let handle = match PowerCreateRequest(&context) {
                Ok(handle) => handle,
                Err(err) => {
                    self.error = Some(format!("PowerCreateRequest failed: {err}"));
                    eprintln!("PowerCreateRequest failed: {err}");
                    return;
                }
            };
            if let Err(err) = PowerSetRequest(handle, PowerRequestSystemRequired) {
                self.error = Some(format!("PowerSetRequest failed: {err}"));
                eprintln!("PowerSetRequest failed: {err}");
                let _ = CloseHandle(handle);
                return;
            }
            self.error = None;
            self.handle = Some(handle.0 as isize);
        }
    }

    fn release(&mut self) {
        if let Some(raw) = self.handle.take() {
            let handle = HANDLE(raw as _);
            // SAFETY: handle was created by PowerCreateRequest and is owned here.
            unsafe {
                let _ = PowerClearRequest(handle, PowerRequestSystemRequired);
                let _ = CloseHandle(handle);
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.release();
    }
}

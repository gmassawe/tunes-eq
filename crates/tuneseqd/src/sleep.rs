//! System suspend/resume monitor via `org.freedesktop.login1.Manager.PrepareForSleep`.
//!
//! Uses Ubuntu's standard `gdbus` utility in a lightweight background watcher thread so
//! `tuneseqd` requires no async runtime or heavy D-Bus crate. If the system bus is unavailable
//! (for example inside an isolated container or test sandbox), the watcher exits quietly.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

use tracing::{debug, info};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepEvent {
    Suspending,
    Resumed,
}

pub struct SleepMonitor {
    rx: mpsc::Receiver<SleepEvent>,
    stop_flag: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    thread: Option<JoinHandle<()>>,
}

impl SleepMonitor {
    /// Starts monitoring `login1` sleep/resume signals in the background.
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let stop_bg = Arc::clone(&stop_flag);
        let child_bg = Arc::clone(&child_slot);

        let handle = thread::Builder::new()
            .name("tunes-sleep-mon".to_string())
            .spawn(move || {
                run_monitor_loop(tx, stop_bg, child_bg);
            })
            .ok();

        Self {
            rx,
            stop_flag,
            child: child_slot,
            thread: handle,
        }
    }

    /// Drains any pending sleep/resume events without blocking.
    pub fn try_recv(&self) -> Option<SleepEvent> {
        self.rx.try_recv().ok()
    }

    pub fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(ref mut proc_child) = *guard {
                let _ = proc_child.kill();
                let _ = proc_child.wait();
            }
            *guard = None;
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SleepMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_monitor_loop(
    tx: mpsc::Sender<SleepEvent>,
    stop_flag: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
) {
    if stop_flag.load(Ordering::Acquire) {
        return;
    }

    let mut child = match Command::new("gdbus")
        .args([
            "monitor",
            "--system",
            "--dest",
            "org.freedesktop.login1",
            "--object-path",
            "/org/freedesktop/login1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            debug!("login1 sleep monitor unavailable (gdbus spawn failed: {err})");
            return;
        }
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return;
    };

    if let Ok(mut guard) = child_slot.lock() {
        *guard = Some(child);
    }

    info!("monitoring org.freedesktop.login1 PrepareForSleep signals");
    let reader = BufReader::new(stdout);
    for line in reader.lines() {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        let Ok(line) = line else {
            break;
        };
        if let Some(evt) = parse_prepare_for_sleep_line(&line) {
            if tx.send(evt).is_err() {
                break;
            }
        }
    }

    if let Ok(mut guard) = child_slot.lock() {
        if let Some(ref mut proc_child) = *guard {
            let _ = proc_child.kill();
            let _ = proc_child.wait();
        }
        *guard = None;
    }
}

/// Parses a `gdbus monitor` output line for `org.freedesktop.login1.Manager.PrepareForSleep`.
pub fn parse_prepare_for_sleep_line(line: &str) -> Option<SleepEvent> {
    if !line.contains("PrepareForSleep") {
        return None;
    }
    if line.contains("(true") {
        Some(SleepEvent::Suspending)
    } else if line.contains("(false") {
        Some(SleepEvent::Resumed)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gdbus_prepare_for_sleep_signals() {
        assert_eq!(
            parse_prepare_for_sleep_line(
                "/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep (true,)"
            ),
            Some(SleepEvent::Suspending)
        );
        assert_eq!(
            parse_prepare_for_sleep_line(
                "/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep (false,)"
            ),
            Some(SleepEvent::Resumed)
        );
        assert_eq!(
            parse_prepare_for_sleep_line(
                "/org/freedesktop/login1: org.freedesktop.DBus.Properties.PropertiesChanged"
            ),
            None
        );
    }
}

//! Diagnostics: structured `tracing` logging (stderr, rotating file, recent ring buffer)
//! and a panic hook that writes a scrubbed crash report.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::{Event, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

const RECENT_CAP: usize = 200;

static RECENT_LOG: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
static ROM_SHA1: OnceLock<String> = OnceLock::new();

fn recent_buf() -> &'static Mutex<VecDeque<String>> {
    RECENT_LOG.get_or_init(|| Mutex::new(VecDeque::with_capacity(RECENT_CAP)))
}

/// Records the active ROM's SHA-1 so crash reports identify which dump was in use.
pub fn set_rom_sha1(sha1: String) {
    let _ = ROM_SHA1.set(sha1);
}

/// Returns the most recent formatted log lines (up to 200).
pub fn recent_lines() -> Vec<String> {
    recent_buf()
        .lock()
        .map(|q| q.iter().cloned().collect())
        .unwrap_or_default()
}

/// Keeps the background log-file writer alive until `main` returns.
pub struct Guard {
    _file_guard: Option<WorkerGuard>,
}

struct MessageVisitor(String);

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else if self.0.is_empty() {
            let _ = write!(self.0, "{}={value:?}", field.name());
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

struct RecentLogLayer;

impl<S: Subscriber + for<'a> LookupSpan<'a>> tracing_subscriber::Layer<S> for RecentLogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);
        let meta = event.metadata();
        let line = format!("{} {}: {}", meta.level(), meta.target(), visitor.0);
        if let Ok(mut q) = recent_buf().lock() {
            if q.len() >= RECENT_CAP {
                q.pop_front();
            }
            q.push_back(line);
        }
    }
}

/// Initializes `tracing` with stderr output, an in-memory recent-log buffer, and (when
/// `log_dir` is `Some`) a daily rotating log file (keeping up to 7 files).
pub fn init_logging(config_level: &str, log_dir: Option<&Path>) -> Guard {
    let mut fallback_warn: Option<String> = None;
    let filter = match std::env::var("RESCUE_LOG") {
        Ok(env_val) if !env_val.trim().is_empty() => {
            EnvFilter::try_new(&env_val).unwrap_or_else(|e| {
                fallback_warn = Some(format!(
                    "invalid RESCUE_LOG={env_val:?} ({e}); falling back to info"
                ));
                EnvFilter::new("info")
            })
        }
        _ => EnvFilter::try_new(config_level).unwrap_or_else(|e| {
            fallback_warn = Some(format!(
                "invalid log.level={config_level:?} ({e}); falling back to info"
            ));
            EnvFilter::new("info")
        }),
    };

    let mut file_guard = None;
    let mut file_warn: Option<String> = None;
    let file_layer = if let Some(dir) = log_dir {
        match std::fs::create_dir_all(dir) {
            Ok(()) => match RollingFileAppender::builder()
                .rotation(Rotation::DAILY)
                .filename_prefix("rescue")
                .filename_suffix("log")
                .max_log_files(7)
                .build(dir)
            {
                Ok(appender) => {
                    let (nb, guard) = tracing_appender::non_blocking(appender);
                    file_guard = Some(guard);
                    Some(
                        tracing_subscriber::fmt::layer()
                            .with_ansi(false)
                            .with_writer(nb),
                    )
                }
                Err(e) => {
                    file_warn = Some(format!("could not open log file in {}: {e}", dir.display()));
                    None
                }
            },
            Err(e) => {
                file_warn = Some(format!("could not create log dir {}: {e}", dir.display()));
                None
            }
        }
    } else {
        None
    };

    let stderr_layer = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(stderr_layer)
        .with(RecentLogLayer)
        .with(file_layer)
        .try_init();

    if let Some(w) = fallback_warn {
        tracing::warn!("{w}");
    }
    if let Some(w) = file_warn {
        tracing::warn!("{w}");
    }

    Guard {
        _file_guard: file_guard,
    }
}

/// Installs a panic hook that writes a scrubbed crash report to `crash_dir` (or stderr if
/// `None`), then delegates to the previous panic hook.
pub fn install_panic_hook(crash_dir: Option<PathBuf>) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = panic_message(info);
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| String::from("<unknown>"));
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let build_id = option_env!("RESCUE_BUILD_ID").unwrap_or("dev");
        let version = format!("{} ({build_id})", env!("CARGO_PKG_VERSION"));
        let os_arch = format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH);
        let rom_sha1 = ROM_SHA1.get().map(String::as_str).unwrap_or("none");
        let recent = recent_lines();

        let report = scrub(&crash_report(
            &msg, &location, &backtrace, &version, &os_arch, rom_sha1, &recent,
        ));

        if let Some(dir) = &crash_dir {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let path = dir.join(format!("crash-{secs}.txt"));
            if std::fs::create_dir_all(dir).is_ok() && std::fs::write(&path, &report).is_ok() {
                eprintln!("rescue: crash report written to {}", path.display());
            } else {
                eprintln!("{report}");
            }
        } else {
            eprintln!("{report}");
        }

        prev(info);
    }));
}

fn panic_message(info: &PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        String::from("<non-string panic payload>")
    }
}

/// Formats a crash report from its parts.
pub fn crash_report(
    msg: &str,
    location: &str,
    backtrace: &str,
    version: &str,
    os_arch: &str,
    rom_sha1: &str,
    recent: &[String],
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "=== rescue crash report ===");
    let _ = writeln!(out, "version:  {version}");
    let _ = writeln!(out, "platform: {os_arch}");
    let _ = writeln!(out, "rom_sha1: {rom_sha1}");
    let _ = writeln!(out, "location: {location}");
    let _ = writeln!(out, "message:  {msg}");
    let _ = writeln!(out, "\n--- backtrace ---");
    let _ = writeln!(out, "{backtrace}");
    let _ = writeln!(out, "--- recent log ({} lines) ---", recent.len());
    for line in recent {
        let _ = writeln!(out, "{line}");
    }
    out
}

/// Replaces home/profile directories and OS usernames so crash reports carry no personal paths.
pub fn scrub(text: &str) -> String {
    let home = std::env::var("HOME").ok();
    let userprofile = std::env::var("USERPROFILE").ok();
    let appdata_parent = std::env::var("APPDATA").ok().and_then(|p| {
        Path::new(&p)
            .parent()
            .map(|d| d.to_string_lossy().into_owned())
    });
    let username = std::env::var("USERNAME")
        .ok()
        .or_else(|| std::env::var("USER").ok());

    scrub_with(
        text,
        home.as_deref(),
        userprofile.as_deref(),
        appdata_parent.as_deref(),
        username.as_deref(),
    )
}

fn scrub_with(
    text: &str,
    home: Option<&str>,
    userprofile: Option<&str>,
    appdata_parent: Option<&str>,
    username: Option<&str>,
) -> String {
    let mut out = text.to_string();
    for dir in [home, userprofile, appdata_parent].into_iter().flatten() {
        if !dir.is_empty() {
            out = out.replace(dir, "~");
            let fwd = dir.replace('\\', "/");
            if fwd != dir {
                out = out.replace(&fwd, "~");
            }
        }
    }
    if let Some(u) = username
        && !u.is_empty()
    {
        out = out.replace(u, "<user>");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_report_contains_expected_sections() {
        let recent = vec![String::from("INFO rescue: booted")];
        let report = crash_report(
            "boom",
            "src/main.rs:10:5",
            "0: main",
            "0.1.0 (abc123)",
            "windows/x86_64",
            "6f01887356268de39085df01490347bbcc3aa330",
            &recent,
        );
        assert!(report.contains("0.1.0 (abc123)"));
        assert!(report.contains("windows/x86_64"));
        assert!(report.contains("6f01887356268de39085df01490347bbcc3aa330"));
        assert!(report.contains("src/main.rs:10:5"));
        assert!(report.contains("boom"));
        assert!(report.contains("0: main"));
        assert!(report.contains("INFO rescue: booted"));
    }

    #[test]
    fn scrub_removes_home_and_username() {
        let raw = r"path: C:\Users\Alice\AppData\Roaming\rescue\crashes and /home/Alice/foo";
        let cleaned = scrub_with(
            raw,
            Some("/home/Alice"),
            Some(r"C:\Users\Alice"),
            Some(r"C:\Users\Alice\AppData"),
            Some("Alice"),
        );
        assert!(!cleaned.contains("Alice"), "{cleaned}");
        assert!(cleaned.contains('~'), "{cleaned}");
    }
}

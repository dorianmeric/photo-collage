//! Logging that feeds two audiences at once.
//!
//! * **Terminal users** get leveled, timestamped lines on stderr — quiet by default, chattier with
//!   `-v`/`-vv`.
//! * **GUI users** get the same messages in an in-app log panel, plus the last message echoed in
//!   the status bar. That is the "verbose feedback" without needing a terminal.
//!
//! Implemented as a tiny [`log::Log`] backend instead of pulling in a logging framework, because
//! the in-app buffer has to be reachable from both the UI thread and the background workers.

use std::collections::VecDeque;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

/// How many log lines to keep for the GUI. Enough for a full session, small enough to clone.
const HISTORY_LIMIT: usize = 500;

/// Target prefixes that belong to this project. `log` records use the crate name as their target
/// and the workspace is several crates (`collage_core`, `collage_gui`, `collage_api`, …), so all of
/// them are matched. Anything else (eframe, wgpu, actix, …) is filtered separately so `-vv` doesn't
/// drown our messages in third-party noise.
const OWN_TARGET_PREFIXES: [&str; 2] = ["collage", "photo_collage"];

/// One log line, cloned out of the buffer into the GUI.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Severity, used for colouring in both the terminal and the log panel.
    pub level: Level,
    /// `HH:MM:SS` UTC — good enough for "when did that warning happen".
    pub stamp: String,
    /// The formatted message.
    pub message: String,
}

/// Thread-safe ring buffer of recent log lines, shared between the logger and the GUI.
#[derive(Debug, Default)]
pub struct LogStore {
    entries: Mutex<VecDeque<Entry>>,
    /// Bumped on every push so the GUI can skip re-cloning the buffer on idle frames.
    revision: AtomicU64,
}

impl LogStore {
    /// Append a line, dropping the oldest when the buffer is full, and bump the revision.
    ///
    /// # How to use
    /// Only the logger (and the tests) call this; the GUI uses [`Self::entries`].
    fn push(&self, entry: Entry) {
        if let Ok(mut entries) = self.entries.lock() {
            if entries.len() >= HISTORY_LIMIT {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Current revision counter; compare with the value you last rendered.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Copy out every buffered line, oldest first.
    ///
    /// # How to use
    /// ```ignore
    /// if store.revision() != self.log_revision {
    ///     self.log_snapshot = store.entries();
    /// }
    /// ```
    ///
    /// # Output
    /// A `Vec<Entry>` (at most `HISTORY_LIMIT`) in chronological order.
    pub fn entries(&self) -> Vec<Entry> {
        self.entries
            .lock()
            .map(|entries| entries.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Drop every buffered line (the "Clear" button in the log panel).
    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
}

/// The installed logger: writes to stderr and mirrors into a [`LogStore`].
struct MirrorLogger {
    store: Arc<LogStore>,
    /// Filter applied to this crate's own records (comes from `-v`/`-q`).
    crate_filter: LevelFilter,
    /// Filter applied to everything else. Deliberately stricter than the crate's own filter:
    /// dependencies (winit, wgpu, accesskit, …) emit `warn!` chatter on Windows that would bury
    /// our own messages, so only their errors get through.
    other_filter: LevelFilter,
    use_color: bool,
}

impl MirrorLogger {
    /// Which filter applies to a record's target.
    fn filter_for(&self, target: &str) -> LevelFilter {
        if OWN_TARGET_PREFIXES
            .iter()
            .any(|prefix| target.starts_with(prefix))
        {
            self.crate_filter
        } else {
            self.other_filter
        }
    }
}

impl Log for MirrorLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.filter_for(metadata.target())
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }

        let message = format!("{}", record.args());
        let stamp = utc_time_string();

        // Terminal side: `14:03:12 WARN  photo: message`, coloured when stderr is a TTY.
        let level = record.level();
        if self.use_color {
            let code = match level {
                Level::Error => "31", // red
                Level::Warn => "33",  // yellow
                Level::Info => "32",  // green
                Level::Debug => "36", // cyan
                Level::Trace => "90", // bright black
            };
            eprintln!("\x1b[{code}m{stamp} {level:<5}\x1b[0m {message}");
        } else {
            eprintln!("{stamp} {level:<5} {message}");
        }
        // GUI side: keep a copy for the log panel.
        self.store.push(Entry {
            level,
            stamp,
            message,
        });
    }

    fn flush(&self) {}
}

/// Install the logger and return the store the GUI will read from.
///
/// # What it does
/// Maps `-q`/`-v`/`--debug` to a [`LevelFilter`], installs the [`MirrorLogger`], and returns the
/// shared buffer. Call it once per process: the first call installs the logger, and a later call
/// returns a fresh store that the already-installed logger will not write to.
///
/// # How to use
/// ```ignore
/// let logs = logging::init(args.verbose, args.quiet, args.debug);
/// log::info!("started"); // now also visible in the GUI log panel
/// ```
///
/// # Output
/// `Arc<LogStore>` shared by the logger, the GUI and (unchanged) the headless exporter.
pub fn init(verbose: u8, quiet: bool, debug: bool) -> Arc<LogStore> {
    let store = Arc::new(LogStore::default());
    let crate_filter = filter_from_flags(verbose, quiet, debug);

    let logger = MirrorLogger {
        store: store.clone(),
        crate_filter,
        other_filter: LevelFilter::Error,
        use_color: std::io::stderr().is_terminal(),
    };

    // `set_boxed_logger` only succeeds once; if another logger won, keep our store anyway so the
    // GUI still shows whatever it can.
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        // The ceiling must allow the most verbose filter that is enabled for either target.
        log::set_max_level(crate_filter.max(LevelFilter::Error));
    }
    store
}

/// Map the CLI verbosity flags to a maximum level.
///
/// # How to use
/// `filter_from_flags(0, false, false)` → `Warn` (default: quiet but still warns),
/// `(1, false, false)` → `Info`, `(2, false, false)` → `Debug`, `(3, false, false)` → `Trace`,
/// `(_, false, true)` → at least `Debug` (that is what `--debug` means), `(_, true, _)` → `Error`.
///
/// # Output
/// The [`LevelFilter`] for this crate's own messages.
pub fn filter_from_flags(verbose: u8, quiet: bool, debug: bool) -> LevelFilter {
    if quiet {
        return LevelFilter::Error;
    }
    let filter = match verbose {
        0 => LevelFilter::Warn,
        1 => LevelFilter::Info,
        2 => LevelFilter::Debug,
        _ => LevelFilter::Trace,
    };
    // `--debug` promises the console shows debugging detail, so it lifts the level to at least Debug.
    if debug {
        filter.max(LevelFilter::Debug)
    } else {
        filter
    }
}

/// Current UTC time as `HH:MM:SS`.
///
/// # Output
/// A fixed-width 8-character string, or `--:--:--` if the system clock is before the epoch.
pub fn utc_time_string() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0) as i64;
    let day_seconds = seconds.rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        day_seconds / 3600,
        (day_seconds % 3600) / 60,
        day_seconds % 60
    )
}

/// Current UTC timestamp as `YYYYMMDD-HHMMSS`, safe for filenames.
///
/// # How to use
/// `default_output_name()` uses it to build `collage-20260114-140312.jpg` when `--output` was not
/// given in headless mode.
///
/// # Output
/// A 15-character string with no characters that need escaping on Windows or Unix.
pub fn utc_compact_timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0) as i64;
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let day_seconds = seconds.rem_euclid(86_400);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        day_seconds / 3600,
        (day_seconds % 3600) / 60,
        day_seconds % 60
    )
}

/// Convert a count of days since 1970-01-01 into `(year, month, day)` in the proleptic Gregorian
/// calendar (Howard Hinnant's `civil_from_days`).
///
/// Only used to put a readable date in the default export filename, which is why it avoids a
/// date/time dependency.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Shift the epoch to 0000-03-01 so leap days land at the end of the "year".
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64; // 0..=146096
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153; // 0..=11, March-based
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    // March-based years are one ahead for January/February.
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `-v` must be monotonically chattier, `--debug` must promise debug detail, and `-q` wins.
    #[test]
    fn verbosity_flags_map_to_levels() {
        assert_eq!(filter_from_flags(0, false, false), LevelFilter::Warn);
        assert_eq!(filter_from_flags(1, false, false), LevelFilter::Info);
        assert_eq!(filter_from_flags(2, false, false), LevelFilter::Debug);
        assert_eq!(filter_from_flags(9, false, false), LevelFilter::Trace);
        assert_eq!(filter_from_flags(3, true, false), LevelFilter::Error);

        // `--debug` lifts the level to Debug even without -v, and never lowers a higher one.
        assert_eq!(filter_from_flags(0, false, true), LevelFilter::Debug);
        assert_eq!(filter_from_flags(1, false, true), LevelFilter::Debug);
        assert_eq!(filter_from_flags(3, false, true), LevelFilter::Trace);
        assert_eq!(filter_from_flags(0, true, true), LevelFilter::Error);
    }

    /// The buffer must stay bounded and report entries in chronological order.
    #[test]
    fn store_keeps_the_newest_entries() {
        let store = LogStore::default();
        for index in 0..(HISTORY_LIMIT + 10) {
            store.push(Entry {
                level: Level::Info,
                stamp: "00:00:00".to_string(),
                message: index.to_string(),
            });
        }
        let entries = store.entries();
        assert_eq!(entries.len(), HISTORY_LIMIT);
        assert_eq!(
            entries.last().unwrap().message,
            (HISTORY_LIMIT + 9).to_string()
        );
    }

    /// Timestamps must have the shape `YYYYMMDD-HHMMSS` (15 chars, no separators to escape).
    #[test]
    fn compact_timestamp_has_a_filename_safe_shape() {
        let stamp = utc_compact_timestamp();
        assert_eq!(stamp.len(), 15);
        assert_eq!(stamp.as_bytes()[8], b'-');
        assert!(stamp.chars().all(|c| c.is_ascii_digit() || c == '-'));
    }

    /// Sanity-check the civil calendar conversion at well-known dates.
    #[test]
    fn civil_from_days_matches_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
    }
}

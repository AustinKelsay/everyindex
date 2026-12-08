//! Event-driven scheduling for `eidx watch`.
//!
//! [`WatchScheduler`] is a pure state machine (time is injected) that turns filesystem
//! change paths into coalesced, per-**Source** Sync requests:
//!
//! - an event under a watched Source root marks that Source pending;
//! - pending Sources fire once no new event has arrived for the debounce window, or
//!   once the oldest pending event has waited `max_delay` (so a file that is being
//!   written continuously still gets synced);
//! - an optional fallback interval fires a full pass over every Source, covering
//!   Sources without filesystem events (Apple Photos, `rclone`) and missed events.
//!
//! [`FsEventWatcher`] is the thin `notify` Adapter (FSEvents on macOS) that feeds
//! paths into the scheduler. Watching never reads or writes Source files; it only
//! decides *when* the regular incremental Sync runs (ADR 0011).

use crate::connector::{Source, SourceKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Default quiet period after the last change before a Source is synced.
pub const DEFAULT_WATCH_DEBOUNCE: Duration = Duration::from_secs(2);
/// Default fallback full-pass interval when filesystem events are enabled.
pub const DEFAULT_WATCH_FALLBACK_INTERVAL: Duration = Duration::from_secs(300);
/// Default fixed interval for `eidx watch --poll`.
pub const DEFAULT_WATCH_POLL_INTERVAL: Duration = Duration::from_secs(60);
/// A pending change is synced at the latest this many debounce windows after its first
/// event (and never later than [`MIN_MAX_PENDING_DELAY`]), so a file that keeps being
/// written, such as an in-progress screen recording, is still synced.
pub const MAX_PENDING_DELAY_DEBOUNCES: u32 = 10;
/// Floor for the longest a pending change waits while writes keep arriving.
pub const MIN_MAX_PENDING_DELAY: Duration = Duration::from_secs(10);

/// A Source root that emits filesystem events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedRoot {
    pub source_name: String,
    pub root: PathBuf,
}

/// What a scheduler tick asks the caller to Sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncRequest {
    /// Only these Sources changed (sorted, de-duplicated).
    Sources(Vec<String>),
    /// Fallback interval: sync every target Source.
    All,
}

#[derive(Debug)]
pub struct WatchScheduler {
    roots: Vec<(String, Vec<PathBuf>)>,
    ignored: Vec<PathBuf>,
    debounce: Duration,
    max_delay: Duration,
    interval: Option<Duration>,
    pending: BTreeSet<String>,
    first_pending_at: Option<Instant>,
    last_event_at: Option<Instant>,
    next_interval_at: Option<Instant>,
}

impl WatchScheduler {
    /// `interval` of `None` disables the fallback full pass.
    pub fn new(
        roots: Vec<WatchedRoot>,
        debounce: Duration,
        interval: Option<Duration>,
        now: Instant,
    ) -> Self {
        let roots = roots
            .into_iter()
            .map(|r| (r.source_name, path_variants(&r.root)))
            .collect();
        let interval = interval.filter(|d| !d.is_zero());
        Self {
            roots,
            ignored: Vec::new(),
            debounce,
            max_delay: debounce
                .saturating_mul(MAX_PENDING_DELAY_DEBOUNCES)
                .max(MIN_MAX_PENDING_DELAY),
            interval,
            pending: BTreeSet::new(),
            first_pending_at: None,
            last_event_at: None,
            next_interval_at: interval.map(|d| now + d),
        }
    }

    /// Ignores changes at or under `path`, plus siblings whose name extends it (so
    /// ignoring `catalog.sqlite` also ignores `catalog.sqlite-wal`, `-shm`, and
    /// `.mutation.lock` when a Source root contains the Catalog's own folder).
    pub fn ignore_prefix(mut self, path: impl AsRef<Path>) -> Self {
        self.ignored.extend(path_variants(path.as_ref()));
        self
    }

    /// Records one changed path. Returns the Source it belongs to, if any.
    pub fn record_event(&mut self, path: &Path, now: Instant) -> Option<&str> {
        if self.ignored.iter().any(|p| is_same_or_sidecar(path, p)) || is_noise(path) {
            return None;
        }
        // Longest matching root wins so nested Sources attribute correctly.
        let (name, _) = self
            .roots
            .iter()
            .flat_map(|(name, variants)| variants.iter().map(move |v| (name, v)))
            .filter(|(_, root)| path.starts_with(root))
            .max_by_key(|(_, root)| root.as_os_str().len())?;
        if self.pending.is_empty() {
            self.first_pending_at = Some(now);
        }
        self.pending.insert(name.clone());
        self.last_event_at = Some(now);
        self.pending.get(name.as_str()).map(String::as_str)
    }

    /// The next instant at which [`poll`](Self::poll) may return a request, or `None`
    /// when the scheduler is idle with no fallback interval.
    pub fn next_deadline(&self) -> Option<Instant> {
        let debounce_due = match (self.first_pending_at, self.last_event_at) {
            (Some(first), Some(last)) => Some((last + self.debounce).min(first + self.max_delay)),
            _ => None,
        };
        match (debounce_due, self.next_interval_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Returns the Sync work due at `now`, if any, and resets the matching timers.
    pub fn poll(&mut self, now: Instant) -> Option<SyncRequest> {
        if self.next_interval_at.is_some_and(|due| now >= due) {
            self.next_interval_at = self.interval.map(|d| now + d);
            self.clear_pending();
            return Some(SyncRequest::All);
        }
        let due = match (self.first_pending_at, self.last_event_at) {
            (Some(first), Some(last)) => {
                now >= last + self.debounce || now >= first + self.max_delay
            }
            _ => false,
        };
        if !due {
            return None;
        }
        let sources: Vec<String> = std::mem::take(&mut self.pending).into_iter().collect();
        self.clear_pending();
        Some(SyncRequest::Sources(sources))
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        self.first_pending_at = None;
        self.last_event_at = None;
    }
}

/// Why a watch pass ran (emitted as `trigger` in `eidx watch --json` ticks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchTrigger {
    /// The first full pass when the watch starts.
    Initial,
    /// Filesystem events changed the listed Sources.
    Events,
    /// The polling or fallback interval elapsed.
    Interval,
}

impl WatchTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            WatchTrigger::Initial => "initial",
            WatchTrigger::Events => "events",
            WatchTrigger::Interval => "interval",
        }
    }
}

/// One Sync pass the watch loop asks its caller to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchPass {
    /// 1-based pass counter.
    pub tick: usize,
    pub trigger: WatchTrigger,
    /// Sources to Sync; `None` means every target Source.
    pub sources: Option<Vec<String>>,
}

/// Configuration for [`run_watch_loop`].
#[derive(Debug, Clone)]
pub struct WatchLoopOptions {
    /// Ignore filesystem events and run a full pass every `interval`.
    pub poll: bool,
    /// Full-pass interval; `None` uses [`DEFAULT_WATCH_POLL_INTERVAL`] when polling or
    /// [`DEFAULT_WATCH_FALLBACK_INTERVAL`] with events. Zero disables the fallback with
    /// events, or removes the sleep between passes when polling.
    pub interval: Option<Duration>,
    pub debounce: Duration,
    /// Stop after this many passes (for scripts and tests).
    pub max_runs: Option<usize>,
    /// Paths whose changes never schedule a pass (the Catalog file and its logs).
    pub ignore: Vec<PathBuf>,
}

/// Local-folder and iCloud Drive Sources (optionally only `only`) whose root exists,
/// i.e. those that can deliver filesystem events.
pub fn event_capable_roots(sources: &[Source], only: Option<&str>) -> Vec<WatchedRoot> {
    sources
        .iter()
        .filter(|s| only.is_none_or(|name| s.name == name))
        .filter(|s| matches!(s.kind, SourceKind::LocalFolder | SourceKind::IcloudDrive))
        .filter(|s| Path::new(&s.root_locator).is_dir())
        .map(|s| WatchedRoot {
            source_name: s.name.clone(),
            root: PathBuf::from(&s.root_locator),
        })
        .collect()
}

/// Drives `eidx watch`: an initial full pass, then event-driven passes for changed
/// Sources (with a fallback full pass), or fixed-interval passes when polling or when
/// no Source root can deliver events. `notice` receives one-line status messages;
/// `run_pass` performs each Sync pass. Returns after `max_runs` passes, when
/// `run_pass` fails, or when the event stream stops.
pub fn run_watch_loop<E>(
    sources: &[Source],
    only: Option<&str>,
    opts: &WatchLoopOptions,
    mut notice: impl FnMut(&str),
    mut run_pass: impl FnMut(&WatchPass) -> Result<(), E>,
) -> Result<(), E>
where
    E: From<WatcherStopped>,
{
    if opts.max_runs == Some(0) {
        return Ok(());
    }
    let done = |tick: usize| opts.max_runs.is_some_and(|limit| tick >= limit);
    let watcher = if opts.poll {
        None
    } else {
        start_event_watcher(sources, only, &mut notice)
    };

    let mut tick = 1;
    let initial = WatchPass {
        tick,
        trigger: WatchTrigger::Initial,
        sources: None,
    };

    let Some(watcher) = watcher else {
        let interval = opts.interval.unwrap_or(DEFAULT_WATCH_POLL_INTERVAL);
        run_pass(&initial)?;
        while !done(tick) {
            if !interval.is_zero() {
                std::thread::sleep(interval);
            }
            tick += 1;
            run_pass(&WatchPass {
                tick,
                trigger: WatchTrigger::Interval,
                sources: None,
            })?;
        }
        return Ok(());
    };

    let fallback = opts.interval.unwrap_or(DEFAULT_WATCH_FALLBACK_INTERVAL);
    let targets_without_events = sources
        .iter()
        .filter(|s| only.is_none_or(|name| s.name == name))
        .filter(|s| {
            !watcher
                .watched_roots()
                .iter()
                .any(|r| r.source_name == s.name)
        })
        .count();
    if fallback.is_zero() && targets_without_events > 0 {
        notice(&format!(
            "fallback pass disabled (--interval-secs 0): {targets_without_events} Source(s) without filesystem events (e.g. Apple Photos, rclone) will only sync on the initial pass"
        ));
    }
    let mut scheduler = opts.ignore.iter().fold(
        WatchScheduler::new(
            watcher.watched_roots().to_vec(),
            opts.debounce,
            Some(fallback),
            Instant::now(),
        ),
        |scheduler, path| scheduler.ignore_prefix(path),
    );
    notice(&format!(
        "listening for changes under {} Source root(s) (debounce {} ms, full pass {})",
        watcher.watched_roots().len(),
        opts.debounce.as_millis(),
        if fallback.is_zero() {
            "disabled".to_string()
        } else {
            format!("every {} s", fallback.as_secs())
        }
    ));

    // The watcher is already running, so changes made during the initial pass queue up.
    run_pass(&initial)?;
    while !done(tick) {
        let request = loop {
            if let Some(request) = scheduler.poll(Instant::now()) {
                break request;
            }
            if let Some(path) = watcher.next_path(scheduler.next_deadline())? {
                scheduler.record_event(&path, Instant::now());
            }
        };
        tick += 1;
        let pass = match request {
            SyncRequest::All => WatchPass {
                tick,
                trigger: WatchTrigger::Interval,
                sources: None,
            },
            SyncRequest::Sources(names) => WatchPass {
                tick,
                trigger: WatchTrigger::Events,
                sources: Some(names),
            },
        };
        run_pass(&pass)?;
    }
    Ok(())
}

fn start_event_watcher(
    sources: &[Source],
    only: Option<&str>,
    notice: &mut impl FnMut(&str),
) -> Option<FsEventWatcher> {
    let roots = event_capable_roots(sources, only);
    if roots.is_empty() {
        notice(
            "no local-folder or iCloud Drive Source roots can deliver filesystem events; polling instead",
        );
        return None;
    }
    let started = FsEventWatcher::start(&roots, |root, err| {
        notice(&format!(
            "cannot watch Source '{}' ({err}); it syncs on the fallback pass only",
            root.source_name
        ));
    });
    match started {
        Ok(watcher) if !watcher.watched_roots().is_empty() => Some(watcher),
        Ok(_) => {
            notice("no Source root could be watched; polling instead");
            None
        }
        Err(err) => {
            notice(&format!(
                "filesystem events unavailable ({err}); polling instead"
            ));
            None
        }
    }
}

/// The literal path plus its canonical form (FSEvents reports `/private/var/...`
/// for paths registered as `/var/...`). A path that does not exist yet (a Catalog
/// `logs/` folder, say) is canonicalized through its parent.
fn path_variants(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![path.to_path_buf()];
    let canonical = std::fs::canonicalize(path).ok().or_else(|| {
        let parent = std::fs::canonicalize(path.parent()?).ok()?;
        Some(parent.join(path.file_name()?))
    });
    if let Some(canonical) = canonical
        && canonical != path
    {
        out.push(canonical);
    }
    out
}

/// True for `ignored` itself, anything under it, and a sibling whose file name starts
/// with its file name (`catalog.sqlite-wal` for `catalog.sqlite`).
fn is_same_or_sidecar(path: &Path, ignored: &Path) -> bool {
    if path.starts_with(ignored) {
        return true;
    }
    match (path.file_name(), ignored.file_name()) {
        (Some(name), Some(stem)) => {
            path.parent() == ignored.parent()
                && name.as_encoded_bytes().starts_with(stem.as_encoded_bytes())
        }
        _ => false,
    }
}

/// Finder and editor bookkeeping files that never change what Sync would index.
fn is_noise(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some(".DS_Store" | ".localized")
    )
}

/// `notify` Adapter delivering changed paths over a channel. Keeps the underlying
/// watcher alive for as long as this value lives.
pub struct FsEventWatcher {
    _watcher: notify::RecommendedWatcher,
    rx: Receiver<PathBuf>,
    watched: Vec<WatchedRoot>,
}

impl FsEventWatcher {
    /// Starts a recursive watch on each root. A root that cannot be watched is
    /// skipped and reported through `on_skip`; fails only if the event backend itself
    /// cannot start.
    pub fn start(
        roots: &[WatchedRoot],
        mut on_skip: impl FnMut(&WatchedRoot, &notify::Error),
    ) -> notify::Result<Self> {
        use notify::{EventKind, RecursiveMode, Watcher};
        let (tx, rx) = channel();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(event) = res
                    && !matches!(event.kind, EventKind::Access(_))
                {
                    for path in event.paths {
                        let _ = tx.send(path);
                    }
                }
            })?;
        let mut watched = Vec::with_capacity(roots.len());
        for root in roots {
            match watcher.watch(&root.root, RecursiveMode::Recursive) {
                Ok(()) => watched.push(root.clone()),
                Err(err) => on_skip(root, &err),
            }
        }
        Ok(Self {
            _watcher: watcher,
            rx,
            watched,
        })
    }

    /// The roots that are actually receiving events.
    pub fn watched_roots(&self) -> &[WatchedRoot] {
        &self.watched
    }

    /// Blocks until a path arrives (`Ok(Some)`) or `deadline` passes (`Ok(None)`);
    /// `deadline` of `None` waits indefinitely. Errors once the watcher has stopped,
    /// so callers never spin on a dead channel.
    pub fn next_path(&self, deadline: Option<Instant>) -> Result<Option<PathBuf>, WatcherStopped> {
        match deadline {
            None => self.rx.recv().map(Some).map_err(|_| WatcherStopped),
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                match self.rx.recv_timeout(wait) {
                    Ok(path) => Ok(Some(path)),
                    Err(RecvTimeoutError::Timeout) => Ok(None),
                    Err(RecvTimeoutError::Disconnected) => Err(WatcherStopped),
                }
            }
        }
    }
}

/// The filesystem event stream ended unexpectedly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatcherStopped;

impl std::fmt::Display for WatcherStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("filesystem event watcher stopped unexpectedly")
    }
}

impl std::error::Error for WatcherStopped {}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<WatchedRoot> {
        vec![
            WatchedRoot {
                source_name: "screens".into(),
                root: PathBuf::from("/w/Screens"),
            },
            WatchedRoot {
                source_name: "docs".into(),
                root: PathBuf::from("/w/Docs"),
            },
            WatchedRoot {
                source_name: "docs-archive".into(),
                root: PathBuf::from("/w/Docs/Archive"),
            },
        ]
    }

    const D: Duration = Duration::from_secs(2);

    #[test]
    fn burst_of_events_coalesces_into_one_request_after_quiet_period() {
        let t0 = Instant::now();
        let mut s = WatchScheduler::new(roots(), D, None, t0);
        assert_eq!(s.next_deadline(), None);
        s.record_event(Path::new("/w/Screens/a.png"), t0);
        s.record_event(
            Path::new("/w/Screens/b.png"),
            t0 + Duration::from_millis(500),
        );
        s.record_event(Path::new("/w/Docs/n.md"), t0 + Duration::from_millis(900));
        assert_eq!(s.poll(t0 + Duration::from_millis(2_500)), None);
        assert_eq!(s.next_deadline(), Some(t0 + Duration::from_millis(900) + D));
        assert_eq!(
            s.poll(t0 + Duration::from_millis(2_900)),
            Some(SyncRequest::Sources(vec!["docs".into(), "screens".into()]))
        );
        assert_eq!(s.poll(t0 + Duration::from_secs(60)), None);
        assert_eq!(s.next_deadline(), None);
    }

    #[test]
    fn continuous_writes_still_fire_after_max_delay() {
        let t0 = Instant::now();
        let mut s = WatchScheduler::new(roots(), D, None, t0);
        let mut t = t0;
        let mut fired = None;
        for _ in 0..40 {
            s.record_event(Path::new("/w/Screens/recording.mov"), t);
            t += Duration::from_millis(500);
            if let Some(req) = s.poll(t) {
                fired = Some((req, t));
                break;
            }
        }
        let (req, at) = fired.expect("max_delay must bound the wait");
        assert_eq!(req, SyncRequest::Sources(vec!["screens".into()]));
        assert!(at - t0 >= Duration::from_secs(10) && at - t0 <= Duration::from_secs(21));
    }

    #[test]
    fn nested_roots_attribute_to_longest_match_and_unrelated_paths_are_ignored() {
        let t0 = Instant::now();
        let mut s = WatchScheduler::new(roots(), D, None, t0);
        assert_eq!(
            s.record_event(Path::new("/w/Docs/Archive/2024/x.pdf"), t0),
            Some("docs-archive")
        );
        assert_eq!(s.record_event(Path::new("/w/DocsOther/y.pdf"), t0), None);
        assert_eq!(s.record_event(Path::new("/w/Docs2"), t0), None);
        assert_eq!(s.record_event(Path::new("/w/Docs-notes.txt"), t0), None);
        assert_eq!(s.record_event(Path::new("/w/Screens.bak/a.png"), t0), None);
        assert_eq!(s.record_event(Path::new("/elsewhere/z.txt"), t0), None);
        assert_eq!(s.record_event(Path::new("/w/Screens/.DS_Store"), t0), None);
        assert_eq!(
            s.poll(t0 + D),
            Some(SyncRequest::Sources(vec!["docs-archive".into()]))
        );
    }

    #[test]
    fn root_itself_counts_as_a_change_to_that_source() {
        let t0 = Instant::now();
        let mut s = WatchScheduler::new(roots(), D, None, t0);
        assert_eq!(s.record_event(Path::new("/w/Screens"), t0), Some("screens"));
    }

    #[test]
    fn ignored_prefix_suppresses_catalog_writes_inside_a_source_root() {
        let t0 = Instant::now();
        let mut s = WatchScheduler::new(
            vec![WatchedRoot {
                source_name: "home".into(),
                root: PathBuf::from("/h"),
            }],
            D,
            None,
            t0,
        )
        .ignore_prefix("/h/.local/share/everyindex/catalog.sqlite")
        .ignore_prefix("/h/.local/share/everyindex/logs");
        for p in [
            "/h/.local/share/everyindex/catalog.sqlite",
            "/h/.local/share/everyindex/catalog.sqlite-wal",
            "/h/.local/share/everyindex/catalog.sqlite-shm",
            "/h/.local/share/everyindex/catalog.sqlite.mutation.lock",
            "/h/.local/share/everyindex/logs/com.everyindex.sync.out.log",
        ] {
            assert_eq!(s.record_event(Path::new(p), t0), None, "{p}");
        }
        assert_eq!(s.next_deadline(), None);
        assert_eq!(
            s.record_event(Path::new("/h/.local/share/everyindex/notes.md"), t0),
            Some("home")
        );
        assert_eq!(
            s.record_event(Path::new("/h/.local/share/everyindex/logbook.md"), t0),
            Some("home"),
            "a sibling of the ignored logs/ folder is a real change"
        );
    }

    #[test]
    fn fallback_interval_fires_full_pass_and_supersedes_pending_events() {
        let t0 = Instant::now();
        let interval = Duration::from_secs(300);
        let mut s = WatchScheduler::new(roots(), D, Some(interval), t0);
        assert_eq!(s.next_deadline(), Some(t0 + interval));
        assert_eq!(s.poll(t0 + Duration::from_secs(299)), None);
        s.record_event(Path::new("/w/Docs/n.md"), t0 + Duration::from_secs(299));
        assert_eq!(s.poll(t0 + interval), Some(SyncRequest::All));
        // The pending Docs change was covered by the full pass.
        assert_eq!(s.poll(t0 + Duration::from_secs(302)), None);
        assert_eq!(s.next_deadline(), Some(t0 + interval * 2));
    }

    #[test]
    fn zero_interval_disables_fallback() {
        let t0 = Instant::now();
        let s = WatchScheduler::new(roots(), D, Some(Duration::ZERO), t0);
        assert_eq!(s.next_deadline(), None);
    }
}

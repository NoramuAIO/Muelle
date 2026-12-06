//! Windows media sessions are read on a dedicated MTA worker. Event callbacks
//! only mark the state dirty and wake the worker, even during bursts.

use muelle_shell::{icons::IconImage, imagery};
use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Storage::Streams::{DataReader, IRandomAccessStreamReference},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::RuntimeType,
};
use windows_future::IAsyncOperation;

mod selection;
use selection::{Candidate, Selection};

const SESSION: u8 = 1;
const TRACK: u8 = 2;
const PLAYBACK: u8 = 4;
const TIMELINE: u8 = 8;
const TIMEOUT: Duration = Duration::from_secs(3);

/// A local monotonic anchor, advanced without querying the player on each tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    position: Duration,
    pub duration: Duration,
    recorded: Instant,
    rate: f64,
    seek: Option<SeekRange>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SeekRange {
    start: i64,
    end: i64,
    minimum: i64,
    maximum: i64,
}
impl SeekRange {
    fn new(start: i64, end: i64, minimum: i64, maximum: i64) -> Option<Self> {
        end.checked_sub(start).filter(|length| *length > 0)?;
        let (minimum, maximum) = (minimum.max(start), maximum.min(end));
        (minimum < maximum).then_some(Self {
            start,
            end,
            minimum,
            maximum,
        })
    }
    fn position(self, fraction: f64) -> Option<i64> {
        if !fraction.is_finite() {
            return None;
        }
        let offset = ((self.end - self.start) as f64 * fraction.clamp(0.0, 1.0)).round() as i64;
        Some(
            self.start
                .saturating_add(offset)
                .clamp(self.minimum, self.maximum),
        )
    }
}

impl Timeline {
    fn new(start: i64, end: i64, position: i64, age: Duration, rate: f64) -> Option<Self> {
        let length = end.checked_sub(start).filter(|length| *length > 0)?;
        let duration = Duration::from_secs_f64(length as f64 / 10_000_000.0);
        let relative = position.clamp(start, end).checked_sub(start)?;
        let rate = if rate.is_finite() { rate } else { 1.0 };
        let seconds = (relative as f64 / 10_000_000.0 + age.as_secs_f64() * rate)
            .clamp(0.0, duration.as_secs_f64());
        Some(Self {
            position: Duration::from_secs_f64(seconds),
            duration,
            recorded: Instant::now(),
            rate,
            seek: None,
        })
    }

    pub fn position_at(self, now: Instant) -> Duration {
        Duration::from_secs_f64(
            (self.position.as_secs_f64()
                + now.saturating_duration_since(self.recorded).as_secs_f64() * self.rate)
                .clamp(0.0, self.duration.as_secs_f64()),
        )
    }

    pub fn advancing(self, now: Instant) -> bool {
        let position = self.position_at(now);
        (self.rate > 0.0 && position < self.duration) || (self.rate < 0.0 && !position.is_zero())
    }
    pub fn seekable(self) -> bool {
        self.seek.is_some()
    }
    pub fn same_range(self, other: Self) -> bool {
        self.duration == other.duration && self.seek == other.seek
    }
    /// Local drag feedback only; the authoritative player snapshot replaces it.
    pub fn preview(mut self, fraction: f64) -> Self {
        if let Some(position) = self.seek.and_then(|range| range.position(fraction)) {
            let start = self.seek.map_or(0, |range| range.start);
            self.position = Duration::from_secs_f64((position - start) as f64 / 10_000_000.0);
            self.recorded = Instant::now();
            self.rate = 0.0;
        }
        self
    }
}

fn timeline_age(updated: i64, now: SystemTime) -> Duration {
    const UNIX_OFFSET: u128 = 116_444_736_000_000_000;
    if updated <= 0 {
        return Duration::ZERO;
    }
    let ticks = now
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() / 100 + UNIX_OFFSET)
        .unwrap_or(0)
        .saturating_sub(updated as u128);
    Duration::from_secs_f64(ticks as f64 / 10_000_000.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Previous,
    PlayPause,
    Next,
}

#[derive(Clone, Default, PartialEq)]
pub struct Track {
    generation: u64,
    pub player: u64,
    pub players: Vec<Player>,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub previous: bool,
    pub toggle: bool,
    pub next: bool,
    pub artwork: Option<Arc<IconImage>>,
    pub timeline: Option<Timeline>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub id: u64,
    pub name: String,
    pub playing: bool,
}

/// Snapshot of an individual Windows SMTC session for matching against dock items.
#[derive(Clone, Default, PartialEq)]
pub struct SessionInfo {
    pub id: u64,
    pub source_app_id: String,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub previous: bool,
    pub toggle: bool,
    pub next: bool,
    pub artwork: Option<Arc<IconImage>>,
}

impl SessionInfo {
    /// Returns `true` when both snapshots show the same session, track labels, playback flags, and cover.
    pub fn same_visual(&self, other: &Self) -> bool {
        self.id == other.id
            && self.title == other.title
            && self.artist == other.artist
            && self.playing == other.playing
            && self.previous == other.previous
            && self.toggle == other.toggle
            && self.next == other.next
            && match (&self.artwork, &other.artwork) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

fn strip_apps_folder(raw: &str) -> &str {
    const PREFIX: &str = "shell:appsfolder\\";
    let trimmed = raw.trim();
    if trimmed
        .get(..PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(PREFIX))
    {
        trimmed.get(PREFIX.len()..).unwrap_or(trimmed)
    } else {
        trimmed
    }
}

fn compact_alnum(raw: &str) -> String {
    raw.chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect()
}

fn exe_stem(raw: &str) -> String {
    let clean = strip_apps_folder(raw);
    let tail = clean.rsplit(['\\', '/']).next().unwrap_or(clean);
    let without_ext = tail
        .strip_suffix(".exe")
        .or_else(|| tail.strip_suffix(".EXE"))
        .unwrap_or(tail);
    compact_alnum(without_ext)
}

fn crx_id(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    if let Some((_, rest)) = lower.split_once("._crx_") {
        let token: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if token.len() >= 8 {
            return Some(token);
        }
    }
    if let Some((_, rest)) = lower.split_once("--app-id=") {
        let token: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if token.len() >= 8 {
            return Some(token);
        }
    }
    None
}

fn alias_family(token: &str) -> Option<&'static str> {
    const FAMILIES: &[(&str, &[&str])] = &[
        ("spotify", &["spotify", "spotifyabspotifymusic"]),
        ("applemusic", &["applemusic", "appleincapplemusicwin"]),
        (
            "youtubemusic",
            &[
                "youtubemusic",
                "thchyoutubemusic",
                "peardesktop",
                "youtubemusicdesktop",
            ],
        ),
        ("chrome", &["chrome", "googlechrome"]),
        (
            "msedge",
            &["msedge", "microsoftedge", "microsoftmicrosoftedge"],
        ),
        ("brave", &["brave", "bravesoftwarebrave"]),
        (
            "firefox",
            &[
                "firefox",
                "mozillafirefox",
                "308046b0af4a39cb",
                "6f193ccc56814779",
                "e7cf176e110c211b",
                "zen",
                "librewolf",
            ],
        ),
        ("opera", &["opera", "operasoftware", "operagx"]),
        ("vivaldi", &["vivaldi"]),
        ("arc", &["arc", "thebrowsercompanyarc"]),
        ("cider", &["cider"]),
        ("tidal", &["tidal"]),
        ("deezer", &["deezer"]),
        ("soundcloud", &["soundcloud"]),
        ("vlc", &["vlc", "videolanvlc"]),
        ("foobar2000", &["foobar2000"]),
        ("musicbee", &["musicbee"]),
        ("aimp", &["aimp"]),
        (
            "mediaplayer",
            &[
                "zunemusic",
                "microsoftzunemusic",
                "microsoftmediaplayer",
                "mediaplayer",
            ],
        ),
    ];
    for &(family, members) in FAMILIES {
        if members
            .iter()
            .any(|&member| token == member || token.starts_with(member))
        {
            return Some(family);
        }
    }
    None
}

/// Finds the best active Windows SMTC media session matching a dock app entry.
pub fn match_session<'a>(
    sessions: &'a [SessionInfo],
    app_id: &str,
    app_name: &str,
) -> Option<&'a SessionInfo> {
    let clean_app = strip_apps_folder(app_id);
    let app_stem = exe_stem(app_id);
    let app_name_norm = compact_alnum(app_name);
    let app_crx = crx_id(app_id);
    let app_family = alias_family(&app_stem).or_else(|| alias_family(&app_name_norm));
    let is_proxy = matches!(
        app_stem.as_str(),
        "chromeproxy" | "msedgeproxy" | "braveproxy"
    );

    let score = |session: &SessionInfo| -> u8 {
        if !session.toggle && !session.previous && !session.next && session.title.is_empty() {
            return 0;
        }
        let clean_src = strip_apps_folder(&session.source_app_id);
        if !clean_app.is_empty() && clean_src.eq_ignore_ascii_case(clean_app) {
            return 100;
        }
        if let (Some(a), Some(b)) = (&app_crx, crx_id(&session.source_app_id))
            && a == &b
        {
            return 95;
        }
        let src_stem = exe_stem(&session.source_app_id);
        let src_norm = compact_alnum(clean_src);
        let src_name_norm = compact_alnum(&session.name);
        if !is_proxy && !app_stem.is_empty() && !src_stem.is_empty() && app_stem == src_stem {
            return 90;
        }
        if !is_proxy
            && let Some(family) = app_family
            && (alias_family(&src_stem) == Some(family)
                || alias_family(&src_norm) == Some(family)
                || alias_family(&src_name_norm) == Some(family))
        {
            return 85;
        }
        if app_name_norm.len() >= 3
            && ((src_name_norm.len() >= 3
                && (src_name_norm == app_name_norm
                    || src_name_norm.contains(&app_name_norm)
                    || app_name_norm.contains(&src_name_norm)))
                || src_norm.contains(&app_name_norm))
        {
            return 75;
        }
        if is_proxy && app_name_norm.len() >= 3 {
            let proxy_browser = match app_stem.as_str() {
                "chromeproxy" => alias_family(&src_stem) == Some("chrome"),
                "msedgeproxy" => alias_family(&src_stem) == Some("msedge"),
                "braveproxy" => alias_family(&src_stem) == Some("brave"),
                _ => false,
            };
            if proxy_browser
                && (compact_alnum(&session.title).contains(&app_name_norm)
                    || compact_alnum(&session.artist).contains(&app_name_norm)
                    || src_name_norm.contains(&app_name_norm))
            {
                return 65;
            }
        }
        0
    };

    sessions
        .iter()
        .filter_map(|session| {
            let s = score(session);
            (s > 0).then_some((s, session))
        })
        .max_by(|(sa, a), (sb, b)| {
            sa.cmp(sb)
                .then_with(|| a.playing.cmp(&b.playing))
                .then_with(|| b.id.cmp(&a.id))
        })
        .map(|(_, session)| session)
}

impl Track {
    pub fn same_item(&self, other: &Self) -> bool {
        self.generation == other.generation && self.player == other.player
    }
    pub fn seekable(&self) -> bool {
        self.timeline.is_some_and(Timeline::seekable)
    }
    pub fn same_seek_target(&self, other: &Self) -> bool {
        self.same_item(other)
            && self.seekable()
            && self
                .timeline
                .zip(other.timeline)
                .is_some_and(|(a, b)| a.same_range(b))
    }
    pub fn same_content(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.player == other.player
            && self.players == other.players
            && self.title == other.title
            && self.artist == other.artist
            && self.playing == other.playing
            && self.previous == other.previous
            && self.toggle == other.toggle
            && self.next == other.next
            && self.seekable() == other.seekable()
            && match (&self.artwork, &other.artwork) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
    pub fn adjacent_player(&self, direction: i8) -> Option<u64> {
        let index = self
            .players
            .iter()
            .position(|player| player.id == self.player)?;
        let next = (index as isize + isize::from(direction)).rem_euclid(self.players.len() as isize)
            as usize;
        (self.players.len() > 1).then_some(self.players[next].id)
    }
}

#[cfg(test)]
impl Track {
    pub fn test_fixture() -> Self {
        Self {
            title: "A deliberately long track title for clipping".into(),
            artist: "Artist".into(),
            playing: true,
            previous: true,
            toggle: true,
            next: true,
            timeline: Timeline::new(0, 2_400_000_000, 420_000_000, Duration::ZERO, 1.0).map(
                |mut timeline| {
                    timeline.seek = SeekRange::new(0, 2_400_000_000, 0, 2_400_000_000);
                    timeline
                },
            ),
            ..Default::default()
        }
    }
}

/// The supplied fallback is bundled, so it works offline and after installation.
pub fn artwork(track: &Track) -> Option<&IconImage> {
    static FALLBACK: OnceLock<Option<IconImage>> = OnceLock::new();
    track.artwork.as_deref().or_else(|| {
        FALLBACK
            .get_or_init(|| {
                imagery::decode(
                    include_bytes!("../../../assets/media-fallback.png"),
                    128,
                    1_000_000,
                )
                .map(imagery::circular)
            })
            .as_ref()
    })
}

fn read_artwork(thumbnail: IRandomAccessStreamReference) -> Option<Arc<IconImage>> {
    let stream =
        complete_with_timeout(thumbnail.OpenReadAsync().ok()?, Duration::from_millis(400))?;
    let size = stream.Size().ok()?;
    // Reject oversized streams before allocating or asking Windows to decode.
    if size == 0 || size > 2 * 1024 * 1024 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    if complete_with_timeout(
        reader.LoadAsync(size as u32).ok()?,
        Duration::from_millis(400),
    )? != size as u32
    {
        return None;
    }
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    imagery::decode(&bytes, 128, 16_000_000)
        .map(imagery::circular)
        .map(Arc::new)
}

#[derive(Clone)]
struct Events {
    wake: SyncSender<()>,
    dirty: Arc<AtomicU8>,
    order: Arc<AtomicU64>,
}

impl Events {
    fn mark(&self, flags: u8) {
        self.dirty.fetch_or(flags, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}

#[derive(Clone, Copy)]
enum CommandTarget {
    Generation(u64),
    Player(u64),
}

pub struct Watch {
    window: Arc<AtomicIsize>,
    secondary: Arc<(AtomicIsize, AtomicU32)>,
    state: Arc<Mutex<Option<Track>>>,
    sessions: Arc<Mutex<Vec<SessionInfo>>>,
    events: Events,
    commands: SyncSender<(CommandTarget, Control)>,
    seek: Arc<Mutex<SeekMailbox>>,
    progress: Arc<AtomicBool>,
    selection: Arc<Mutex<Option<(u64, u64)>>>,
}

#[derive(Clone, Copy)]
struct SeekRequest {
    generation: u64,
    fraction: f64,
    serial: u64,
}
#[derive(Default)]
struct SeekMailbox {
    pending: Option<SeekRequest>,
    serial: u64,
    completed: Option<(u64, bool)>,
}
struct Requests {
    buttons: Receiver<(CommandTarget, Control)>,
    seek: Arc<Mutex<SeekMailbox>>,
    selection: Arc<Mutex<Option<(u64, u64)>>>,
}

impl Watch {
    #[cfg(test)]
    pub fn test_snapshot(track: Track) -> Self {
        let (wake, _inbox) = mpsc::sync_channel(1);
        let (commands, _requests) = mpsc::sync_channel(4);
        Self {
            window: Arc::new(AtomicIsize::new(0)),
            secondary: Arc::new((AtomicIsize::new(0), AtomicU32::new(0))),
            state: Arc::new(Mutex::new(Some(track))),
            sessions: Arc::new(Mutex::new(Vec::new())),
            events: Events {
                wake,
                dirty: Arc::new(AtomicU8::new(0)),
                order: Arc::new(AtomicU64::new(0)),
            },
            commands,
            seek: Arc::new(Mutex::new(SeekMailbox::default())),
            progress: Arc::new(AtomicBool::new(false)),
            selection: Arc::new(Mutex::new(None)),
        }
    }

    pub fn start(hwnd: HWND, message: u32) -> Option<Self> {
        let window = Arc::new(AtomicIsize::new(hwnd.0 as isize));
        let secondary = Arc::new((AtomicIsize::new(0), AtomicU32::new(0)));
        let state = Arc::new(Mutex::new(None));
        let sessions = Arc::new(Mutex::new(Vec::new()));
        let progress = Arc::new(AtomicBool::new(false));
        let (wake, inbox) = mpsc::sync_channel(1);
        let (commands, requests) = mpsc::sync_channel(4);
        let seek = Arc::new(Mutex::new(SeekMailbox::default()));
        let selection = Arc::new(Mutex::new(None));
        let requests = Requests {
            buttons: requests,
            seek: seek.clone(),
            selection: selection.clone(),
        };
        let events = Events {
            wake,
            dirty: Arc::new(AtomicU8::new(0)),
            order: Arc::new(AtomicU64::new(0)),
        };
        {
            let (window, secondary, state, sessions, events) = (
                window.clone(),
                secondary.clone(),
                state.clone(),
                sessions.clone(),
                events.clone(),
            );
            let progress = progress.clone();
            thread::Builder::new()
                .name("muelle-media".into())
                .spawn(move || {
                    // SAFETY: This is a new thread. The apartment is kept alive
                    // until all of the worker's WinRT objects have been dropped.
                    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                        run(
                            &window, message, &secondary, &state, &sessions, &events, &inbox,
                            &requests, &progress,
                        );
                        unsafe { RoUninitialize() };
                    }
                })
                .ok()?;
        }
        Some(Self {
            window,
            secondary,
            state,
            sessions,
            events,
            commands,
            seek,
            progress,
            selection,
        })
    }

    pub fn set_secondary(&self, target: Option<(isize, u32)>) {
        match target {
            Some((hwnd, msg)) => {
                self.secondary.1.store(msg, Ordering::Release);
                self.secondary.0.store(hwnd, Ordering::Release);
            }
            None => {
                self.secondary.0.store(0, Ordering::Release);
            }
        }
    }

    pub fn snapshot(&self) -> Option<Track> {
        self.state.lock().ok().and_then(|state| state.clone())
    }

    pub fn sessions_snapshot(&self) -> Vec<SessionInfo> {
        self.sessions
            .lock()
            .map(|list| list.clone())
            .unwrap_or_default()
    }

    pub fn select(&self, player: u64) {
        if let Ok(mut selection) = self.selection.lock() {
            *selection = Some((player, self.events.order.load(Ordering::Acquire)));
        }
        self.events.mark(0);
    }

    /// Subscribe only while the music popup is visible. Closing it also stops
    /// timeline reads, independently of the existing metadata/playback watch.
    pub fn show_progress(&self, visible: bool) {
        if self.progress.swap(visible, Ordering::AcqRel) != visible {
            self.events.mark(TIMELINE);
        }
    }

    pub fn send(&self, track: &Track, control: Control) {
        if self
            .commands
            .try_send((CommandTarget::Generation(track.generation), control))
            .is_ok()
        {
            if matches!(control, Control::Previous | Control::Next)
                && let Ok(mut mailbox) = self.seek.lock()
            {
                mailbox.pending = None;
            }
            self.events.mark(0);
        }
    }

    pub fn send_player(&self, player_id: u64, control: Control) {
        if self
            .commands
            .try_send((CommandTarget::Player(player_id), control))
            .is_ok()
        {
            if matches!(control, Control::Previous | Control::Next)
                && self
                    .snapshot()
                    .is_some_and(|track| track.player == player_id)
                && let Ok(mut mailbox) = self.seek.lock()
            {
                mailbox.pending = None;
            }
            self.events.mark(0);
        }
    }
    pub fn seek(&self, track: &Track, fraction: f64) -> Option<u64> {
        if !track.seekable() || !fraction.is_finite() {
            return None;
        }
        let serial = {
            let mut mailbox = self.seek.lock().ok()?;
            // One pending destination replaces older seeks while a player is
            // busy. No player API, artwork or allocation under this UI lock.
            mailbox.serial = mailbox.serial.wrapping_add(1);
            let serial = mailbox.serial;
            mailbox.pending = Some(SeekRequest {
                generation: track.generation,
                fraction: fraction.clamp(0.0, 1.0),
                serial,
            });
            serial
        };
        self.events.mark(0);
        Some(serial)
    }
    pub fn seek_result(&self, serial: u64) -> Option<bool> {
        self.seek
            .lock()
            .ok()
            .and_then(|mailbox| mailbox.completed)
            .filter(|(completed, _)| *completed >= serial)
            .map(|(_, accepted)| accepted)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // The worker can be inside a media app's asynchronous operation.
        self.window.store(0, Ordering::Release);
        self.events.mark(0);
    }
}

fn complete<T: RuntimeType>(operation: IAsyncOperation<T>) -> Option<T> {
    complete_with_timeout(operation, TIMEOUT)
}

fn complete_with_timeout<T: RuntimeType>(
    operation: IAsyncOperation<T>,
    timeout: Duration,
) -> Option<T> {
    let (send, receive) = mpsc::channel();
    operation
        .SetCompleted(&windows_future::AsyncOperationCompletedHandler::<T>::new(
            move |_, _| {
                // Only a wake-up crosses threads. Non-agile streams and all other
                // WinRT results are retrieved on the worker's original apartment.
                let _ = send.send(());
                Ok(())
            },
        ))
        .ok()?;
    match receive.recv_timeout(timeout) {
        Ok(()) => operation.GetResults().ok(),
        Err(_) => {
            let _ = operation.Cancel();
            None
        }
    }
}

struct Current {
    session: Session,
    choice: Candidate,
    source_app_id: String,
    name: String,
    dirty: Arc<AtomicU8>,
    playback_order: Arc<AtomicU64>,
    track_event: Option<i64>,
    playback_event: Option<i64>,
    timeline_event: Option<i64>,
    title: String,
    artist: String,
    artwork: Option<Arc<IconImage>>,
    needs_track: bool,
}

impl Current {
    fn new(session: Session, id: u64, events: &Events) -> Self {
        let dirty = Arc::new(AtomicU8::new(TRACK | PLAYBACK));
        let playback_order = Arc::new(AtomicU64::new(0));
        let source_app_id = session
            .SourceAppUserModelId()
            .ok()
            .map(|id| id.to_string_lossy())
            .unwrap_or_default();
        let name = if source_app_id.is_empty() {
            String::new()
        } else {
            let parsing_name = if source_app_id.contains('!') {
                format!("shell:AppsFolder\\{source_app_id}")
            } else {
                source_app_id.clone()
            };
            muelle_shell::names::display_name(&parsing_name)
        };
        let track = events.clone();
        let playback = events.clone();
        let track_dirty = dirty.clone();
        let playback_dirty = dirty.clone();
        let order = playback_order.clone();
        let track_event = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                track_dirty.fetch_or(TRACK, Ordering::Release);
                track.mark(TRACK);
                Ok(())
            }))
            .ok();
        let playback_event = session
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                order.fetch_max(
                    playback.order.fetch_add(1, Ordering::AcqRel) + 1,
                    Ordering::Release,
                );
                playback_dirty.fetch_or(PLAYBACK, Ordering::Release);
                playback.mark(PLAYBACK);
                Ok(())
            }))
            .ok();
        Self {
            session,
            choice: Candidate {
                id,
                ..Default::default()
            },
            source_app_id,
            name,
            dirty,
            playback_order,
            track_event,
            playback_event,
            timeline_event: None,
            title: String::new(),
            artist: String::new(),
            artwork: None,
            needs_track: true,
        }
    }

    fn update_track(&mut self) {
        // A failed read belongs to this metadata change, not to the previous
        // song. Never pair yesterday's title/artist with the current session.
        self.title.clear();
        self.artist.clear();
        self.artwork = None;
        if let Some(properties) = self
            .session
            .TryGetMediaPropertiesAsync()
            .ok()
            .and_then(complete)
        {
            self.title = properties
                .Title()
                .map(|value| value.to_string_lossy())
                .unwrap_or_default();
            self.artist = properties
                .Artist()
                .map(|value| value.to_string_lossy())
                .unwrap_or_default();
            self.artwork = properties.Thumbnail().ok().and_then(read_artwork);
        }
    }

    fn watch_timeline(&mut self, enabled: bool, events: &Events) {
        if enabled && self.timeline_event.is_none() {
            let events = events.clone();
            self.timeline_event = self
                .session
                .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    events.mark(TIMELINE);
                    Ok(())
                }))
                .ok();
        } else if !enabled && let Some(token) = self.timeline_event.take() {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }

    fn session_info(&self) -> Option<SessionInfo> {
        let info = self.session.GetPlaybackInfo().ok()?;
        let status = info.PlaybackStatus().ok()?;
        if !matches!(status, Status::Playing | Status::Paused | Status::Changing) {
            return None;
        }
        let playing = matches!(status, Status::Playing | Status::Changing);
        let controls = info.Controls().ok()?;
        Some(SessionInfo {
            id: self.choice.id,
            source_app_id: self.source_app_id.clone(),
            name: self.name.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            playing,
            previous: controls.IsPreviousEnabled().unwrap_or(false),
            next: controls.IsNextEnabled().unwrap_or(false),
            toggle: controls.IsPlayPauseToggleEnabled().unwrap_or(false)
                || if playing {
                    controls.IsPauseEnabled()
                } else {
                    controls.IsPlayEnabled()
                }
                .unwrap_or(false),
            artwork: self.artwork.clone(),
        })
    }

    fn snapshot(&self, generation: u64, progress: bool) -> Option<Track> {
        let info = self.session.GetPlaybackInfo().ok()?;
        let status = info.PlaybackStatus().ok()?;
        if !matches!(status, Status::Playing | Status::Paused | Status::Changing) {
            return None;
        }
        let playing = matches!(status, Status::Playing | Status::Changing);
        let controls = info.Controls().ok()?;
        let timeline = progress
            .then(|| {
                let timeline = self.session.GetTimelineProperties().ok()?;
                let rate = if playing {
                    info.PlaybackRate()
                        .ok()
                        .and_then(|rate| rate.Value().ok())
                        .unwrap_or(1.0)
                } else {
                    0.0
                };
                let mut result = Timeline::new(
                    timeline.StartTime().ok()?.Duration,
                    timeline.EndTime().ok()?.Duration,
                    timeline.Position().ok()?.Duration,
                    timeline
                        .LastUpdatedTime()
                        .map(|time| timeline_age(time.UniversalTime, SystemTime::now()))
                        .unwrap_or_default(),
                    rate,
                )?;
                if status != Status::Changing
                    && controls.IsPlaybackPositionEnabled().unwrap_or(false)
                {
                    result.seek = SeekRange::new(
                        timeline.StartTime().ok()?.Duration,
                        timeline.EndTime().ok()?.Duration,
                        timeline.MinSeekTime().ok()?.Duration,
                        timeline.MaxSeekTime().ok()?.Duration,
                    );
                }
                Some(result)
            })
            .flatten();
        Some(Track {
            generation,
            player: self.choice.id,
            players: Vec::new(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            artwork: self.artwork.clone(),
            playing,
            timeline,
            previous: controls.IsPreviousEnabled().unwrap_or(false),
            next: controls.IsNextEnabled().unwrap_or(false),
            toggle: controls.IsPlayPauseToggleEnabled().unwrap_or(false)
                || if playing {
                    controls.IsPauseEnabled()
                } else {
                    controls.IsPlayEnabled()
                }
                .unwrap_or(false),
        })
    }

    fn command(&self, control: Control) {
        let operation = match control {
            Control::Previous => self.session.TrySkipPreviousAsync(),
            Control::Next => self.session.TrySkipNextAsync(),
            Control::PlayPause => {
                let Ok(info) = self.session.GetPlaybackInfo() else {
                    return;
                };
                if info
                    .Controls()
                    .and_then(|c| c.IsPlayPauseToggleEnabled())
                    .unwrap_or(false)
                {
                    self.session.TryTogglePlayPauseAsync()
                } else if info
                    .PlaybackStatus()
                    .is_ok_and(|status| matches!(status, Status::Playing | Status::Changing))
                {
                    self.session.TryPauseAsync()
                } else {
                    self.session.TryPlayAsync()
                }
            }
        };
        if let Ok(operation) = operation {
            // Keep commands ordered even if the player acknowledges one slowly.
            let _ = complete(operation);
        }
    }
    fn seek(&self, fraction: f64) -> bool {
        // Revalidate capability and range on the media worker: both can change
        // during an advert or live stream without replacing the session.
        let position = (|| {
            let info = self.session.GetPlaybackInfo().ok()?;
            if info.PlaybackStatus().ok()? == Status::Changing {
                return None;
            }
            if !info.Controls().ok()?.IsPlaybackPositionEnabled().ok()? {
                return None;
            }
            let timeline = self.session.GetTimelineProperties().ok()?;
            SeekRange::new(
                timeline.StartTime().ok()?.Duration,
                timeline.EndTime().ok()?.Duration,
                timeline.MinSeekTime().ok()?.Duration,
                timeline.MaxSeekTime().ok()?.Duration,
            )?
            .position(fraction)
        })();
        position
            .and_then(|position| {
                self.session
                    .TryChangePlaybackPositionAsync(position)
                    .ok()
                    .and_then(complete)
            })
            .unwrap_or(false)
    }
}

impl Drop for Current {
    fn drop(&mut self) {
        if let Some(token) = self.track_event {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback_event {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline_event {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

fn session_is_live(manager: &Manager, session: &Session) -> bool {
    manager
        .GetSessions()
        .is_ok_and(|sessions| sessions.into_iter().any(|candidate| &candidate == session))
}

#[expect(
    clippy::too_many_arguments,
    reason = "Worker thread shared atomics and channels"
)]
fn run(
    window: &AtomicIsize,
    message: u32,
    secondary: &(AtomicIsize, AtomicU32),
    state: &Mutex<Option<Track>>,
    sessions_state: &Mutex<Vec<SessionInfo>>,
    events: &Events,
    inbox: &Receiver<()>,
    requests: &Requests,
    progress: &AtomicBool,
) {
    let Some(manager) = Manager::RequestAsync().ok().and_then(complete) else {
        return;
    };
    let sessions = events.clone();
    let current_session = events.clone();
    let sessions_event = manager
        .SessionsChanged(&TypedEventHandler::new(move |_, _| {
            sessions.mark(SESSION);
            Ok(())
        }))
        .ok();
    let current_event = manager
        .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            current_session.mark(SESSION);
            Ok(())
        }))
        .ok();
    let mut players: Vec<Current> = Vec::new();
    let mut selection = Selection::default();
    let mut next_id = 0;
    let mut initialized = false;
    let mut generation: u64 = 0;
    events.mark(SESSION);
    while inbox.recv().is_ok() && window.load(Ordering::Acquire) != 0 {
        let dirty = events.dirty.swap(0, Ordering::AcqRel);
        if dirty & SESSION != 0
            && let Ok(sessions) = manager.GetSessions()
        {
            let sessions: Vec<_> = sessions.into_iter().collect();
            players.retain(|player| sessions.contains(&player.session));
            for session in sessions {
                if !players.iter().any(|player| player.session == session) {
                    next_id += 1;
                    let player = Current::new(session, next_id, events);
                    // At startup recency is unknown; Windows breaks ties. A
                    // newly connected player later can take over if playing.
                    if initialized {
                        player.playback_order.fetch_max(
                            events.order.fetch_add(1, Ordering::AcqRel) + 1,
                            Ordering::Release,
                        );
                    }
                    players.push(player);
                }
            }
            initialized = true;
        }
        for player in &mut players {
            let changed = player.dirty.swap(0, Ordering::AcqRel);
            player.needs_track |= changed & TRACK != 0;
            if changed & PLAYBACK != 0 {
                let status = player
                    .session
                    .GetPlaybackInfo()
                    .and_then(|info| info.PlaybackStatus())
                    .ok();
                player.choice.observe(
                    matches!(
                        status,
                        Some(Status::Playing | Status::Paused | Status::Changing)
                    ),
                    status == Some(Status::Playing),
                    player.playback_order.load(Ordering::Acquire),
                );
            }
        }
        let candidates: Vec<_> = players.iter().map(|player| player.choice).collect();
        let system = manager.GetCurrentSession().ok().and_then(|session| {
            players
                .iter()
                .find(|player| player.session == session)
                .map(|player| player.choice.id)
        });
        if let Some((id, order)) = requests
            .selection
            .lock()
            .ok()
            .and_then(|mut choice| choice.take())
        {
            selection.select(id, order, &candidates);
        }
        let previous = selection.selected;
        let selected = selection.update(&candidates, system);
        let switched = previous != selected;
        let progress = progress.load(Ordering::Acquire);
        for player in &mut players {
            player.watch_timeline(progress && Some(player.choice.id) == selected, events);
        }
        let available: Vec<_> = players
            .iter()
            .filter(|player| player.choice.available)
            .map(|player| Player {
                id: player.choice.id,
                name: player.name.clone(),
                playing: player.choice.playing,
            })
            .collect();
        for player in &mut players {
            if player.needs_track {
                if Some(player.choice.id) == selected {
                    generation = generation.wrapping_add(1);
                }
                player.update_track();
                player.needs_track = false;
            } else if switched && Some(player.choice.id) == selected {
                generation = generation.wrapping_add(1);
            }
        }
        let all_sessions: Vec<_> = players.iter().filter_map(Current::session_info).collect();
        let current = players
            .iter()
            .find(|player| Some(player.choice.id) == selected);
        let latest = current
            .and_then(|active| active.snapshot(generation, progress))
            .map(|mut track| {
                track.players = available;
                track
            });
        let sessions_changed = sessions_state
            .lock()
            .map(|mut list| {
                if *list != all_sessions {
                    *list = all_sessions;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        let track_changed = state
            .lock()
            .map(|mut snapshot| {
                if *snapshot != latest {
                    *snapshot = latest;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if track_changed || sessions_changed {
            let hwnd = window.load(Ordering::Acquire);
            if hwnd != 0 {
                // SAFETY: The worker only posts a value to the live owner.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(0), LPARAM(0));
                }
            }
            let sec_hwnd = secondary.0.load(Ordering::Acquire);
            let sec_msg = secondary.1.load(Ordering::Acquire);
            if sec_hwnd != 0 && sec_msg != 0 {
                // SAFETY: The worker only posts a notification to the live secondary listener.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(sec_hwnd as *mut _)),
                        sec_msg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        let mut navigated = false;
        for (target, control) in requests.buttons.try_iter().take(4) {
            if window.load(Ordering::Acquire) == 0 {
                break;
            }
            match target {
                CommandTarget::Generation(gen_id) => {
                    if gen_id == generation
                        && events.dirty.load(Ordering::Acquire) & (SESSION | TRACK | PLAYBACK) == 0
                        && let Some(active) = current
                        && session_is_live(&manager, &active.session)
                    {
                        active.command(control);
                        navigated |= matches!(control, Control::Previous | Control::Next);
                    }
                }
                CommandTarget::Player(player_id) => {
                    if let Some(active) =
                        players.iter().find(|player| player.choice.id == player_id)
                        && session_is_live(&manager, &active.session)
                    {
                        active.command(control);
                        if Some(player_id) == selected {
                            navigated |= matches!(control, Control::Previous | Control::Next);
                        }
                    }
                }
            }
        }
        let seek = requests
            .seek
            .lock()
            .ok()
            .and_then(|mut mailbox| mailbox.pending.take());
        if let Some(seek) = seek {
            let accepted = if window.load(Ordering::Acquire) != 0
                && !navigated
                && seek.generation == generation
                && events.dirty.load(Ordering::Acquire) & (SESSION | TRACK | PLAYBACK) == 0
                && let Some(active) = current
                && session_is_live(&manager, &active.session)
            {
                active.seek(seek.fraction)
            } else {
                false
            };
            if let Ok(mut mailbox) = requests.seek.lock() {
                mailbox.completed = Some((seek.serial, accepted));
            }
            // Read once after this user action, including rejection or a player
            // that omits the timeline event. Never add a polling timer.
            events.mark(TIMELINE);
        }
    }
    if let Some(token) = sessions_event {
        let _ = manager.RemoveSessionsChanged(token);
    }
    if let Some(token) = current_event {
        let _ = manager.RemoveCurrentSessionChanged(token);
    }
}

#[cfg(test)]
mod native_probe {
    use super::*;
    use anyhow::Context;

    #[test]
    fn the_player_selector_wraps_and_selection_never_sends_transport_commands() -> anyhow::Result<()>
    {
        let mut track = Track::test_fixture();
        track.player = 1;
        track.players = vec![
            Player {
                id: 1,
                name: "Spotify".into(),
                playing: true,
            },
            Player {
                id: 2,
                name: "Browser".into(),
                playing: false,
            },
            Player {
                id: 3,
                name: "Video".into(),
                playing: true,
            },
        ];
        assert_eq!(track.adjacent_player(-1), Some(3));
        assert_eq!(track.adjacent_player(1), Some(2));
        let mut watch = Watch::test_snapshot(track.clone());
        let (commands, requests) = mpsc::sync_channel(4);
        watch.commands = commands;
        watch.select(2);
        assert_eq!(
            *watch
                .selection
                .lock()
                .map_err(|_| anyhow::anyhow!("selection poisoned"))?,
            Some((2, 0))
        );
        assert!(
            requests.try_recv().is_err(),
            "choosing a player must not pause or play any session"
        );
        track.players.truncate(1);
        assert_eq!(track.adjacent_player(1), None);
        track.players.clear();
        assert_eq!(track.adjacent_player(-1), None);
        Ok(())
    }

    #[test]
    fn a_player_switch_invalidates_seek_and_content_even_for_identical_tracks() {
        let old = Track::test_fixture();
        let mut other = old.clone();
        other.player = 2;
        assert!(!old.same_seek_target(&other));
        assert!(!old.same_content(&other));
        assert!(!old.same_item(&other));
    }

    #[test]
    fn seeking_respects_nonzero_origins_player_limits_and_invalid_ranges() -> anyhow::Result<()> {
        let range = SeekRange::new(100, 1100, 300, 900).context("seek range")?;
        assert_eq!(range.position(0.0), Some(300));
        assert_eq!(range.position(0.5), Some(600));
        assert_eq!(range.position(1.0), Some(900));
        assert_eq!(range.position(-10.0), Some(300));
        assert_eq!(range.position(10.0), Some(900));
        assert_eq!(range.position(f64::NAN), None);
        assert_eq!(range.position(f64::INFINITY), None);
        for (start, end, min, max) in [
            (0, 0, 0, 0),
            (10, 0, 0, 10),
            (0, 100, 0, 0),
            (0, 100, 90, 20),
            (i64::MIN, i64::MAX, 0, 1),
        ] {
            assert!(SeekRange::new(start, end, min, max).is_none());
        }
        let timeline = Track::test_fixture().timeline.context("fixture")?;
        let preview = timeline.preview(0.5);
        assert_eq!(
            preview.position_at(Instant::now() + Duration::from_secs(90)),
            Duration::from_secs(120)
        );
        Ok(())
    }

    #[test]
    fn seek_mailbox_keeps_only_the_latest_destination_and_rejects_unavailable_progress()
    -> anyhow::Result<()> {
        let track = Track::test_fixture();
        let watch = Watch::test_snapshot(track.clone());
        let first = watch.seek(&track, 0.2).context("first seek")?;
        let last = watch.seek(&track, 0.8).context("last seek")?;
        assert!(last > first);
        assert!(watch.seek(&track, f64::NAN).is_none());
        assert!(watch.seek(&Track::default(), 0.5).is_none());
        let mut mailbox = watch
            .seek
            .lock()
            .map_err(|_| anyhow::anyhow!("mailbox poisoned"))?;
        let request = mailbox.pending.take().context("latest destination")?;
        assert_eq!(request.serial, last);
        assert_eq!(request.fraction, 0.8);
        assert_eq!(request.generation, track.generation);
        assert!(mailbox.pending.is_none());
        mailbox.completed = Some((last, true));
        drop(mailbox);
        assert_eq!(watch.seek_result(last), Some(true));
        Ok(())
    }

    #[test]
    fn skipping_tracks_discards_a_queued_seek_but_pausing_does_not() -> anyhow::Result<()> {
        let track = Track::test_fixture();
        let mut watch = Watch::test_snapshot(track.clone());
        let (commands, requests) = mpsc::sync_channel(4);
        watch.commands = commands;
        watch.seek(&track, 0.8).context("queued seek")?;
        watch.send(&track, Control::Next);
        assert!(matches!(requests.try_recv(), Ok((_, Control::Next))));
        assert!(
            watch
                .seek
                .lock()
                .map_err(|_| anyhow::anyhow!("mailbox poisoned"))?
                .pending
                .is_none()
        );
        let serial = watch.seek(&track, 0.4).context("seek while paused")?;
        watch.send(&track, Control::PlayPause);
        assert!(
            watch
                .seek
                .lock()
                .map_err(|_| anyhow::anyhow!("mailbox poisoned"))?
                .pending
                .is_some_and(|request| request.serial == serial)
        );
        Ok(())
    }

    #[test]
    fn seeks_are_invalidated_by_track_changes_or_updated_seek_limits() {
        let track = Track::test_fixture();
        let mut next = track.clone();
        next.generation += 1; // Same session and even the same title can be a new track.
        assert!(!track.same_seek_target(&next));
        next = track.clone();
        if let Some(timeline) = &mut next.timeline {
            timeline.seek = SeekRange::new(0, 2_400_000_000, 600_000_000, 2_400_000_000);
        }
        assert!(!track.same_seek_target(&next));
        assert!(
            track.same_content(&next),
            "changing only range limits needs no visual rebuild"
        );
        next.timeline = None;
        assert!(
            !track.same_content(&next),
            "losing seek support removes the interactive hit area"
        );
    }

    #[test]
    fn progress_uses_source_age_and_playback_rate_then_clamps_at_both_ends() -> anyhow::Result<()> {
        let mut timeline = Timeline::new(
            300_000_000,
            1_500_000_000,
            450_000_000,
            Duration::from_secs(5),
            2.0,
        )
        .context("finite playing timeline")?;
        let anchor = Instant::now();
        timeline.recorded = anchor;
        assert_eq!(timeline.position_at(anchor), Duration::from_secs(25));
        assert_eq!(
            timeline.position_at(anchor + Duration::from_secs(10)),
            Duration::from_secs(45)
        );
        assert!(timeline.advancing(anchor));
        assert_eq!(
            timeline.position_at(anchor + Duration::from_secs(100)),
            Duration::from_secs(120)
        );
        assert!(!timeline.advancing(anchor + Duration::from_secs(100)));
        timeline.rate = -2.0;
        assert_eq!(
            timeline.position_at(anchor + Duration::from_secs(100)),
            Duration::ZERO
        );
        assert!(!timeline.advancing(anchor + Duration::from_secs(100)));
        Ok(())
    }

    #[test]
    fn paused_live_and_invalid_timelines_do_not_invent_progress() -> anyhow::Result<()> {
        let paused = Timeline::new(0, 900_000_000, 150_000_000, Duration::from_secs(300), 0.0)
            .context("finite paused timeline")?;
        assert_eq!(
            paused.position_at(paused.recorded + Duration::from_secs(60)),
            Duration::from_secs(15)
        );
        assert!(!paused.advancing(paused.recorded));
        for (start, end) in [(0, 0), (100, 20), (i64::MIN, i64::MAX)] {
            assert!(Timeline::new(start, end, 0, Duration::ZERO, 1.0).is_none());
        }
        let normalized = Timeline::new(0, 900_000_000, -1, Duration::ZERO, f64::NAN)
            .context("normalized timeline")?;
        assert_eq!(normalized.position_at(normalized.recorded), Duration::ZERO);
        Ok(())
    }

    #[test]
    fn timeline_utc_age_ignores_missing_or_future_timestamps() {
        const UNIX_OFFSET: i64 = 116_444_736_000_000_000;
        let now = UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(
            timeline_age(UNIX_OFFSET + 970_000_000, now),
            Duration::from_secs(3)
        );
        assert_eq!(
            timeline_age(UNIX_OFFSET + 1_010_000_000, now),
            Duration::ZERO
        );
        assert_eq!(timeline_age(0, now), Duration::ZERO);
    }

    #[test]
    fn progress_visibility_wakes_the_worker_only_when_it_changes() {
        let (wake, inbox) = mpsc::sync_channel(1);
        let (commands, _requests) = mpsc::sync_channel(4);
        let watch = Watch {
            window: Arc::new(AtomicIsize::new(0)),
            secondary: Arc::new((AtomicIsize::new(0), AtomicU32::new(0))),
            state: Arc::new(Mutex::new(None)),
            sessions: Arc::new(Mutex::new(Vec::new())),
            events: Events {
                wake,
                dirty: Arc::new(AtomicU8::new(0)),
                order: Arc::new(AtomicU64::new(0)),
            },
            commands,
            seek: Arc::new(Mutex::new(SeekMailbox::default())),
            progress: Arc::new(AtomicBool::new(false)),
            selection: Arc::new(Mutex::new(None)),
        };
        watch.show_progress(false);
        assert!(inbox.try_recv().is_err());
        watch.show_progress(true);
        assert!(inbox.try_recv().is_ok());
        watch.show_progress(true);
        assert!(inbox.try_recv().is_err());
        watch.show_progress(false);
        assert!(inbox.try_recv().is_ok());
    }

    #[test]
    fn a_position_update_does_not_invalidate_track_content_but_transport_changes_do() {
        let old = Track::test_fixture();
        let mut new = old.clone();
        new.timeline = Timeline::new(0, 2_400_000_000, 840_000_000, Duration::ZERO, 1.0).map(
            |mut timeline| {
                timeline.seek = old.timeline.and_then(|timeline| timeline.seek);
                timeline
            },
        );
        assert!(old.same_content(&new));
        new.playing = false;
        assert!(!old.same_content(&new));
    }

    #[test]
    #[ignore = "Read-only artwork probe of the current Windows media session"]
    fn native_artwork_stream_stays_on_its_apartment_and_fallback_decodes()
    -> windows::core::Result<()> {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let result = (|| {
            use windows::{
                Storage::Streams::{
                    DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
                },
                core::Interface,
            };
            let check_stream = || -> Option<()> {
                let stream = InMemoryRandomAccessStream::new().ok()?;
                let writer =
                    DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0).ok()?).ok()?;
                writer
                    .WriteBytes(include_bytes!("../../../assets/media-fallback.png"))
                    .ok()?;
                complete(writer.StoreAsync().ok()?)?;
                let reference = RandomAccessStreamReference::CreateFromStream(&stream).ok()?;
                let image = read_artwork(reference.cast().ok()?)?;
                assert!(image.width > 0 && image.width <= 128 && image.width == image.height);
                Some(())
            };
            assert!(
                check_stream().is_some(),
                "Known local thumbnail stream did not decode"
            );
            let fallback = artwork(&Track::default())
                .is_some_and(|image| image.width > 0 && image.width <= 128);
            let Some(manager) = Manager::RequestAsync().ok().and_then(complete) else {
                return fallback;
            };
            if let Ok(session) = manager.GetCurrentSession() {
                let (wake, _inbox) = mpsc::sync_channel(1);
                let events = Events {
                    wake,
                    dirty: Arc::new(AtomicU8::new(0)),
                    order: Arc::new(AtomicU64::new(0)),
                };
                let mut current = Current::new(session, 1, &events);
                current.update_track();
                current.watch_timeline(true, &events);
                assert!(current.timeline_event.is_some());
                if let Some(track) = current.snapshot(1, true) {
                    if let Some(timeline) = track.timeline {
                        eprintln!(
                            "Native timeline: {} / {} seconds",
                            timeline.position_at(Instant::now()).as_secs(),
                            timeline.duration.as_secs()
                        );
                    } else {
                        eprintln!("Current session does not publish a finite timeline");
                    }
                }
                current.watch_timeline(false, &events);
                assert!(current.timeline_event.is_none());
                if let Some(image) = &current.artwork {
                    assert!(image.width <= 128 && image.height <= 128);
                    eprintln!("Windows media artwork: {}x{}", image.width, image.height);
                } else {
                    eprintln!(
                        "Current session provides no readable artwork; bundled fallback is available"
                    );
                }
            } else {
                eprintln!("No active media session; bundled fallback is available");
            }
            fallback
        })();
        unsafe {
            RoUninitialize();
        }
        assert!(result);
        Ok(())
    }

    #[test]
    #[ignore = "Requires the Windows media session service"]
    fn windows_media_manager_responds_in_mta() -> windows::core::Result<()> {
        // SAFETY: Initialize this test thread's apartment and release it
        // after the manager has been dropped.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let manager = Manager::RequestAsync().ok().and_then(complete);
        let connected = manager
            .as_ref()
            .is_some_and(|manager| manager.GetSessions().is_ok());
        drop(manager);
        // SAFETY: Balances this thread's successful initialization.
        unsafe {
            RoUninitialize();
        }
        assert!(connected);
        Ok(())
    }

    #[test]
    fn session_match_supports_store_desktop_browsers_pwas_and_unofficial_players() {
        let sessions = vec![
            SessionInfo {
                id: 1,
                source_app_id: "Spotify.exe".into(),
                name: "Spotify".into(),
                title: "EFO - Gitme".into(),
                artist: "EFO".into(),
                playing: false,
                previous: true,
                toggle: true,
                next: true,
                artwork: None,
            },
            SessionInfo {
                id: 2,
                source_app_id: "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App".into(),
                name: "Apple Music".into(),
                title: "Track One".into(),
                artist: "Artist".into(),
                playing: true,
                previous: true,
                toggle: true,
                next: true,
                artwork: None,
            },
            SessionInfo {
                id: 3,
                source_app_id: "Chrome".into(),
                name: "Google Chrome".into(),
                title: "Lo-Fi Mix - YouTube Music".into(),
                artist: "YouTube".into(),
                playing: true,
                previous: true,
                toggle: true,
                next: true,
                artwork: None,
            },
            SessionInfo {
                id: 4,
                source_app_id: "308046B0AF4A39CB".into(),
                name: "Firefox".into(),
                title: "Podcast Episode 42".into(),
                artist: "Host".into(),
                playing: false,
                previous: true,
                toggle: true,
                next: true,
                artwork: None,
            },
            SessionInfo {
                id: 5,
                source_app_id: "com.github.th-ch.youtube-music".into(),
                name: "YouTube Music".into(),
                title: "Midnight City".into(),
                artist: "M83".into(),
                playing: true,
                previous: true,
                toggle: true,
                next: true,
                artwork: None,
            },
        ];

        assert_eq!(
            match_session(
                &sessions,
                r"C:\Users\u\AppData\Roaming\Spotify\Spotify.exe",
                "Spotify"
            )
            .map(|s| s.id),
            Some(1)
        );
        assert_eq!(
            match_session(
                &sessions,
                r"shell:AppsFolder\AppleInc.AppleMusicWin_nzyj5cx40ttqa!App",
                "Apple Music"
            )
            .map(|s| s.id),
            Some(2)
        );
        assert_eq!(
            match_session(
                &sessions,
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                "Google Chrome"
            )
            .map(|s| s.id),
            Some(3)
        );
        assert_eq!(
            match_session(
                &sessions,
                r"C:\Program Files\Mozilla Firefox\firefox.exe",
                "Mozilla Firefox"
            )
            .map(|s| s.id),
            Some(4)
        );
        assert_eq!(
            match_session(
                &sessions,
                r"C:\Users\u\AppData\Local\Programs\youtube-music\YouTube Music.exe",
                "YouTube Music"
            )
            .map(|s| s.id),
            Some(5)
        );
        assert_eq!(
            match_session(&sessions, r"C:\Windows\notepad.exe", "Notepad").map(|s| s.id),
            None
        );
    }
}

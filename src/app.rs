//! Application state and input handling.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate};
use crossterm::event::{
    Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use futures::StreamExt;
use ratatui::DefaultTerminal;
use ratatui::layout::{Position, Rect};
use russh_sftp::client::SftpSession;
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::clipboard;
use crate::configedit::{self, HostSpec};
use crate::download;
use crate::hosts::{self, Host, Scan};
use crate::input::Input;
use crate::keys;
use crate::mouse::{self, Clicks, Selection};
use crate::onboarding::{self, Onboarding};
use crate::remote::{self, Entry, Forward, Kind};
use crate::session::{self, Session, State};
use crate::tailscale;
use crate::transfer::{self, Progress};
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Machines,
    Shell,
    Files,
}

pub enum Msg {
    Output,
    HostsLoaded(Scan),
    HostResolved(Host),
    /// What Tailscale answered; None if it took too long.
    Tailnet(Option<tailscale::Status>),
    /// How `ssh` would reach a tailnet machine; its alias is the destination.
    DeviceResolved(Host),
    SftpReady {
        session: u64,
        sftp: Arc<SftpSession>,
        home: String,
    },
    SftpFailed {
        session: u64,
        error: String,
    },
    Listing {
        session: u64,
        dir: String,
        result: Result<Vec<Entry>, String>,
    },
    Transfer {
        id: u64,
        progress: Progress,
    },
    KeyInstalled {
        alias: String,
        result: Result<bool, String>,
    },
    /// A new folder, rename or delete finished. Ok carries the toast text.
    FileOp {
        session: u64,
        dir: String,
        select: Option<String>,
        result: Result<String, String>,
    },
    Preview {
        session: u64,
        path: String,
        result: Result<(Vec<u8>, bool), String>,
    },
    Forward {
        session: u64,
        fwd: Forward,
        cancel: bool,
        result: Result<(), String>,
    },
    /// Where a typed path leads: the folder, and a file to select in it.
    Located {
        session: u64,
        typed: Input,
        result: Result<(String, Option<String>), String>,
    },
}

pub struct DownloadAsk {
    pub alias: String,
    pub remote_path: String,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub target: PathBuf,
}

pub const FORM_LABELS: [&str; 5] = ["Name", "Address", "User", "Port", "Key file"];
pub const FORM_HINTS: [&str; 5] = [
    "short name, e.g. proxmox",
    "IP or hostname",
    "optional, e.g. root",
    "optional, default 22",
    "optional, e.g. ~/.ssh/id_ed25519",
];

pub struct Form {
    /// Alias being edited; None when adding.
    pub editing: Option<String>,
    /// The tailnet machine being saved to the config, by its listed name.
    pub tailnet: Option<String>,
    /// Config file the machine is written to.
    pub file: PathBuf,
    pub fields: [Input; 5],
    pub focus: usize,
    pub error: Option<String>,
}

impl Form {
    fn spec(&self) -> HostSpec {
        let [alias, hostname, user, port, identity_file] = self.fields.each_ref().map(|f| f.as_str().to_string());
        HostSpec { alias, hostname, user, port, identity_file }
    }
}

pub struct PathInput {
    pub alias: String,
    pub remote_dir: String,
    pub input: Input,
    pub suggestions: Vec<String>,
    pub error: Option<String>,
}

/// How often Tailscale is asked who's online. The answer is local and takes a
/// few milliseconds.
const TAILNET_EVERY: Duration = Duration::from_secs(10);

/// Bytes of a file read for preview.
pub const PREVIEW_LIMIT: usize = 512 * 1024;

pub enum PreviewBody {
    Loading,
    /// Lines ready to draw, and whether the file goes on past what was read.
    Text(Vec<String>, bool),
    Binary,
    Failed(String),
}

pub struct Preview {
    pub alias: String,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub body: PreviewBody,
    pub scroll: usize,
    /// Columns scrolled sideways, and the width of the longest line.
    pub shift: usize,
    pub widest: usize,
    /// Text columns on screen, written while drawing.
    pub cols: Cell<usize>,
    /// Text rows on screen, written while drawing (for paging).
    pub page: Cell<usize>,
}

impl Preview {
    fn max_scroll(&self) -> usize {
        match &self.body {
            PreviewBody::Text(lines, _) => lines.len().saturating_sub(self.page.get().max(1)),
            _ => 0,
        }
    }
    fn scroll_by(&mut self, delta: isize) {
        self.scroll = self.scroll.saturating_add_signed(delta).min(self.max_scroll());
    }
}

/// Turn the start of a file into lines for the preview, or None if it looks
/// binary. Tabs become spaces; control characters can't reach the screen.
pub fn preview_lines(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    Some(
        text.lines()
            .map(|l| {
                let mut out = String::with_capacity(l.len());
                for c in l.chars() {
                    match c {
                        '\t' => out.push_str(&" ".repeat(4 - out.chars().count() % 4)),
                        c if c.is_control() => out.push('·'),
                        c => out.push(c),
                    }
                }
                out
            })
            .collect(),
    )
}

#[derive(Clone, PartialEq, Eq)]
pub enum NameOp {
    Mkdir,
    Rename(String),
    /// Jump to a typed path.
    GoTo,
    /// Which account to log in to a tailnet machine with.
    Login,
}

/// One-line entry for a new folder, a rename, a path to go to, or a user name.
pub struct NameInput {
    pub alias: String,
    /// The folder it's about; for a login, the machine's address.
    pub dir: String,
    pub op: NameOp,
    pub input: Input,
    pub error: Option<String>,
}

/// The port forwards card. `input` is Some while typing a new forward.
pub struct Forwards {
    pub alias: String,
    pub selected: usize,
    pub input: Option<Input>,
    pub error: Option<String>,
}

pub enum Popup {
    Download(DownloadAsk),
    Transfer(u64),
    /// Scroll offset, for short windows. Drawing keeps it in range.
    Help(Cell<u16>),
    Preview(Preview),
    Name(NameInput),
    ConfirmRemove {
        alias: String,
        dir: String,
        name: String,
        is_dir: bool,
    },
    Forwards(Forwards),
    ConfirmQuit(usize),
    ConfirmClose(String),
    HostForm(Form),
    ConfirmDelete {
        alias: String,
        file: PathBuf,
    },
    CopyKey {
        alias: String,
        key_path: PathBuf,
        key: String,
    },
    Upload(PathInput),
}

pub struct Transfer {
    pub id: u64,
    pub alias: String,
    pub remote_path: String,
    pub name: String,
    pub upload: bool,
    pub is_dir: bool,
    pub total: u64,
    pub done: u64,
    pub file: String,
    pub started: Instant,
    pub cancel: Arc<AtomicBool>,
    pub stamped: NaiveDate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Good,
    Bad,
}

pub struct Toast {
    pub text: String,
    pub tone: Tone,
    pub until: Instant,
}

/// Something clickable, recorded while drawing so clicks land on exactly what
/// is on screen.
#[derive(Clone, Copy)]
pub enum Hit {
    Machine(usize),
    File(usize),
    /// A key hint: clicking it presses the key.
    Key(KeyEvent),
    /// The transfer readout: clicking it opens the transfer's card.
    Transfers,
    /// A popup card's area (clicks outside it may close it).
    Card,
}

/// A mouse drag that started in the shell and follows the pointer anywhere.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Grab {
    /// Selecting text.
    Select,
    /// Reporting to the remote program (it asked for mouse events).
    Forward,
}

#[derive(Default, Clone, Copy)]
pub struct Panes {
    pub machines: Rect,
    pub shell: Option<Rect>,
    pub files: Option<Rect>,
    pub footer: Rect,
    pub too_small: bool,
}

pub struct App {
    tx: UnboundedSender<Msg>,
    pub hosts: Vec<Host>,
    pub hosts_loaded: bool,
    /// Every (alias, file) from the last config scan, for choosing where new
    /// machines go.
    scan_hosts: Vec<(String, PathBuf)>,
    /// Machines from the ssh config. `hosts` is these plus the tailnet's.
    config: Vec<Host>,
    /// Config machines whose address ssh hasn't told us yet.
    unresolved: HashSet<String>,
    /// What Tailscale last said.
    pub tailnet: tailscale::Status,
    tailnet_on: bool,
    /// Tailnet machines wait for the config's addresses the first time, so
    /// one that's in both never shows up twice.
    tailnet_ready: bool,
    tailnet_busy: bool,
    tailnet_asked: Instant,
    /// User and port per tailnet destination, as ssh resolves them.
    resolved: HashMap<String, Host>,
    asked: HashSet<String>,
    /// The account typed for a tailnet machine whose ssh config names none,
    /// by alias. Kept for this run; `e` saves it to the config.
    logins: HashMap<String, String>,
    /// Keeps a long machine list from starting hundreds of `ssh -G` at once.
    resolvers: Arc<Semaphore>,
    /// Also list tailnet machines that are offline or other people's.
    pub show_all: bool,
    /// First row of the machine list on screen.
    pub machines_scroll: Cell<usize>,
    pub selected: usize,
    pub focus: Focus,
    pub filter: Input,
    pub searching: bool,
    pending_select: Option<String>,
    pub sessions: HashMap<String, Session>,
    /// Machines whose session failed or dropped; held until you look at them.
    pub attention: HashSet<String>,
    pub popup: Option<Popup>,
    pub transfers: Vec<Transfer>,
    /// (alias, remote path) -> date stamped. Shown in the file list.
    pub stamps: HashMap<(String, String), NaiveDate>,
    pub toast: Option<Toast>,
    pub quit: bool,
    pub panes: Panes,
    pub downloads_dir: PathBuf,
    pub onboarding: Option<Onboarding>,
    /// The shell fills the window (alt+z).
    pub zoom: bool,
    /// Text selected in the shell pane with the mouse.
    pub selection: Option<Selection>,
    /// Clickable regions from the last frame, in drawing order.
    pub hits: RefCell<Vec<(Rect, Hit)>>,
    clicks: Clicks,
    grab: Option<Grab>,
    socket_dir: Result<PathBuf, String>,
    next_id: u64,
}

impl App {
    pub fn new(tx: UnboundedSender<Msg>, welcome: bool) -> Self {
        let downloads_dir = download::downloads_dir();
        let onboarding =
            welcome.then(|| Onboarding { step: 0, setup: onboarding::Setup::detect(downloads_dir.clone()) });
        Self {
            tx,
            hosts: Vec::new(),
            hosts_loaded: false,
            scan_hosts: Vec::new(),
            config: Vec::new(),
            unresolved: HashSet::new(),
            tailnet: tailscale::Status::Absent,
            tailnet_on: tailscale::enabled(),
            tailnet_ready: false,
            tailnet_busy: false,
            tailnet_asked: Instant::now(),
            resolved: HashMap::new(),
            asked: HashSet::new(),
            logins: HashMap::new(),
            resolvers: Arc::new(Semaphore::new(16)),
            show_all: false,
            machines_scroll: Cell::new(0),
            selected: 0,
            focus: Focus::Machines,
            filter: Input::default(),
            searching: false,
            pending_select: None,
            sessions: HashMap::new(),
            attention: HashSet::new(),
            popup: None,
            transfers: Vec::new(),
            stamps: HashMap::new(),
            toast: None,
            quit: false,
            panes: Panes::default(),
            downloads_dir,
            onboarding,
            zoom: false,
            selection: None,
            hits: RefCell::new(Vec::new()),
            clicks: Clicks::default(),
            grab: None,
            socket_dir: session::runtime_dir().map_err(|e| format!("{e:#}")),
            next_id: 1,
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn current_host(&self) -> Option<&Host> {
        self.hosts.get(self.selected).filter(|_| self.visible_hosts().contains(&self.selected))
    }

    pub fn current_session(&self) -> Option<&Session> {
        self.current_host().and_then(|h| self.sessions.get(&h.alias))
    }

    fn current_session_mut(&mut self) -> Option<&mut Session> {
        let alias = self.current_host()?.alias.clone();
        self.sessions.get_mut(&alias)
    }

    /// A tailnet machine that's offline or someone else's, kept out of the
    /// way until asked for. Never one you have open.
    fn is_tucked_away(&self, h: &Host) -> bool {
        h.is_tailnet()
            && h.device.as_ref().is_none_or(|d| !d.online || !d.mine)
            && !self.sessions.contains_key(&h.alias)
    }

    /// Indices of listed machines, in order. Searching looks through every
    /// machine, including the ones that are tucked away.
    pub fn visible_hosts(&self) -> Vec<usize> {
        let q = self.filter.as_str().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&q);
        self.hosts
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                if q.is_empty() {
                    return self.show_all || !self.is_tucked_away(h);
                }
                has(&h.alias)
                    || h.hostname.as_deref().is_some_and(has)
                    || h.device
                        .as_ref()
                        .is_some_and(|d| has(&d.dns_name) || d.ips.iter().any(|ip| has(&ip.to_string())))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Whether there's anything for `.` to show or tuck away.
    pub fn can_hide_hosts(&self) -> bool {
        self.hosts.iter().any(|h| self.is_tucked_away(h))
    }

    /// How many machines `.` would reveal.
    pub fn hidden_hosts(&self) -> usize {
        if self.show_all { 0 } else { self.hosts.iter().filter(|h| self.is_tucked_away(h)).count() }
    }

    fn move_selection(&mut self, delta: isize) {
        let vis = self.visible_hosts();
        if vis.is_empty() {
            return;
        }
        let pos = vis.iter().position(|&i| i == self.selected).unwrap_or(0) as isize;
        let next = (pos + delta).clamp(0, vis.len() as isize - 1) as usize;
        self.selected = vis[next];
    }

    fn snap_selection(&mut self) {
        let vis = self.visible_hosts();
        // The nearest machine still listed, so the cursor doesn't jump away.
        if let Some(&near) = vis.iter().min_by_key(|i| i.abs_diff(self.selected)) {
            self.selected = near;
        }
    }

    /// While searching, the likeliest machine is selected so enter can follow
    /// right away: the name itself, then names that start with or contain it.
    fn select_best_match(&mut self) {
        let q = self.filter.as_str().to_lowercase();
        let rank = |i: &usize| {
            let name = self.hosts[*i].alias.to_lowercase();
            match name.find(&q) {
                Some(0) if name == q => 0,
                Some(0) => 1,
                Some(_) => 2,
                None => 3,
            }
        };
        if !q.is_empty()
            && let Some(best) = self.visible_hosts().into_iter().min_by_key(rank)
        {
            self.selected = best;
        }
    }

    pub fn live_sessions(&self) -> usize {
        self.sessions.values().filter(|s| s.is_live()).count()
    }

    fn toast(&mut self, text: impl Into<String>, tone: Tone) {
        self.toast = Some(Toast { text: text.into(), tone, until: Instant::now() + Duration::from_secs(6) });
    }

    /// Record a clickable region (called while drawing).
    pub fn hit(&self, area: Rect, hit: Hit) {
        self.hits.borrow_mut().push((area, hit));
    }

    /// The topmost hit under (x, y). With a popup open, only the popup's own
    /// hits count.
    fn hit_at(&self, x: u16, y: u16) -> Option<Hit> {
        let hits = self.hits.borrow();
        let start = if self.popup.is_some() || self.onboarding.is_some() {
            hits.iter().rposition(|(_, h)| matches!(h, Hit::Card)).unwrap_or(hits.len())
        } else {
            0
        };
        hits[start..].iter().rev().find(|(r, _)| r.contains(Position { x, y })).map(|(_, h)| *h)
    }

    // ---------------------------------------------------------------- hosts

    pub fn load_hosts(&mut self) {
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(Msg::HostsLoaded(hosts::scan()));
        });
    }

    fn on_hosts(&mut self, scan: Scan) {
        let old: HashMap<String, Host> = self.hosts.iter().map(|h| (h.alias.clone(), h.clone())).collect();
        self.config = scan
            .hosts
            .iter()
            .map(|(a, file)| {
                let mut h = old.get(a).cloned().unwrap_or_else(|| Host::new(a.clone()));
                h.source = Some(file.clone());
                h.dest = None;
                h.device = None;
                h
            })
            .collect();
        self.hosts_loaded = true;
        self.unresolved = self.config.iter().filter(|h| h.hostname.is_none()).map(|h| h.alias.clone()).collect();
        // A changed `Host *` can change how tailnet machines are reached too.
        self.asked.clear();
        for h in &self.config {
            let (tx, slots, alias) = (self.tx.clone(), Arc::clone(&self.resolvers), h.alias.clone());
            tokio::spawn(async move {
                let _slot = slots.acquire().await;
                let _ = tx.send(Msg::HostResolved(hosts::resolve(&alias).await));
            });
        }
        self.scan_hosts = scan.hosts;
        let keep = self.pending_select.take();
        self.rebuild_hosts(keep);
    }

    /// Put the machine list together: the config's machines, then whatever
    /// the tailnet adds. `keep` (or the current machine) stays selected.
    fn rebuild_hosts(&mut self, keep: Option<String>) {
        let keep = keep.or_else(|| self.hosts.get(self.selected).map(|h| h.alias.clone()));
        let old = std::mem::take(&mut self.hosts);
        self.tailnet_ready |= self.hosts_loaded && self.unresolved.is_empty();
        let tailnet = match &self.tailnet {
            tailscale::Status::On(t) if self.tailnet_ready => Some(t),
            _ => None,
        };
        self.hosts = tailscale::merge(&self.config, tailnet);
        let local = hosts::local_user();
        for h in self.hosts.iter_mut().filter(|h| h.is_tailnet()) {
            if let Some(r) = self.resolved.get(h.dest()) {
                // ssh falls back to this computer's user name, which is
                // rarely the account on a server: treat that as not known.
                h.user = r.user.clone().filter(|u| Some(u) != local.as_ref());
                h.port = r.port;
            }
            if let Some(u) = self.logins.get(&h.alias) {
                h.user = Some(u.clone());
            }
        }
        // A machine that left the config or the tailnet stays listed until its
        // session is closed.
        let mut orphans: Vec<&String> =
            self.sessions.keys().filter(|a| !self.hosts.iter().any(|h| &h.alias == *a)).collect();
        orphans.sort();
        let orphans: Vec<Host> = orphans
            .into_iter()
            .map(|a| {
                let h = old.iter().find(|h| &h.alias == a).cloned().unwrap_or_else(|| Host::new(a.clone()));
                Host { source: None, device: None, ..h }
            })
            .collect();
        self.hosts.extend(orphans);
        self.hosts.sort_by_key(|h| h.is_tailnet());
        self.selected = keep
            .and_then(|k| self.hosts.iter().position(|h| h.alias == k))
            .unwrap_or(self.selected)
            .min(self.hosts.len().saturating_sub(1));
        self.snap_selection();
    }

    /// Ask Tailscale what's on the tailnet, unless it's still answering.
    pub fn poll_tailnet(&mut self) {
        if !self.tailnet_on || self.tailnet_busy {
            return;
        }
        self.tailnet_busy = true;
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let _ = tx.send(Msg::Tailnet(tailscale::status().await));
        });
    }

    /// Find out which user and port ssh would use for the tailnet machines on
    /// screen, once each.
    fn resolve_devices(&mut self) {
        let dests: Vec<String> = self
            .visible_hosts()
            .into_iter()
            .map(|i| &self.hosts[i])
            .filter(|h| h.is_tailnet() && !self.asked.contains(h.dest()))
            .map(|h| h.dest().to_string())
            .collect();
        for dest in dests {
            self.asked.insert(dest.clone());
            let (tx, slots) = (self.tx.clone(), Arc::clone(&self.resolvers));
            tokio::spawn(async move {
                let _slot = slots.acquire().await;
                let _ = tx.send(Msg::DeviceResolved(hosts::resolve(&dest).await));
            });
        }
    }

    fn open_add_form(&mut self) {
        let file = configedit::add_target(&self.scan_hosts);
        self.popup = Some(Popup::HostForm(Form {
            editing: None,
            tailnet: None,
            file,
            fields: Default::default(),
            focus: 0,
            error: None,
        }));
    }

    /// Save a tailnet machine to the ssh config, filled in as far as we know
    /// it. The user name is what's usually missing, so typing starts there.
    fn open_save_form(&mut self, h: &Host) {
        let user = h.user.clone().unwrap_or_default();
        let port = h.port.filter(|p| *p != 22).map(|p| p.to_string()).unwrap_or_default();
        self.popup = Some(Popup::HostForm(Form {
            editing: None,
            tailnet: Some(h.alias.clone()),
            file: configedit::add_target(&self.scan_hosts),
            fields: [h.alias.clone(), h.dest().to_string(), user, port, String::new()].map(Input::from),
            focus: 2,
            error: None,
        }));
    }

    fn open_edit_form(&mut self) {
        let Some(h) = self.current_host().cloned() else { return };
        if h.is_tailnet() {
            return self.open_save_form(&h);
        }
        let Some(file) = h.source.clone() else {
            return self.toast(format!("{} isn't in a config file", h.alias), Tone::Info);
        };
        if configedit::is_shared(&file, &h.alias) {
            return self.toast(
                format!("{} shares a Host line with other machines; edit {} by hand", h.alias, download::tilde(&file)),
                Tone::Info,
            );
        }
        match configedit::read_spec(&file, &h.alias) {
            Ok(s) => {
                self.popup = Some(Popup::HostForm(Form {
                    editing: Some(h.alias.clone()),
                    tailnet: None,
                    file,
                    fields: [s.alias, s.hostname, s.user, s.port, s.identity_file].map(Input::from),
                    focus: 1,
                    error: None,
                }))
            }
            Err(e) => self.toast(format!("{e:#}"), Tone::Bad),
        }
    }

    fn save_form(&mut self, mut form: Form) {
        let spec = match form.spec().validated() {
            Ok(s) => s,
            Err(e) => {
                form.error = Some(format!("{e:#}"));
                self.popup = Some(Popup::HostForm(form));
                return;
            }
        };
        if let Some(old) = &form.editing {
            if old != &spec.alias && self.sessions.get(old).is_some_and(|s| s.is_live()) {
                form.error = Some(format!("Disconnect {old} before renaming it"));
                self.popup = Some(Popup::HostForm(form));
                return;
            }
        } else if self.config.iter().any(|h| h.alias == spec.alias) {
            form.error = Some(format!("A machine named {} already exists", spec.alias));
            self.popup = Some(Popup::HostForm(form));
            return;
        } else if form.tailnet.as_ref() != Some(&spec.alias)
            && self.sessions.get(&spec.alias).is_some_and(|s| s.is_live())
        {
            // A tailnet machine of that name is open; its session would end up
            // under the new machine.
            form.error = Some(format!("Disconnect the {} on your tailnet first", spec.alias));
            self.popup = Some(Popup::HostForm(form));
            return;
        }
        let result = match &form.editing {
            Some(old) => configedit::modify(&form.file, |t| configedit::edit_in(t, old, &spec)),
            None => configedit::modify(&form.file, |t| configedit::add_to(t, &spec)),
        };
        match result {
            Ok(real) => {
                let (verb, to) = if form.editing.is_some() { ("Updated", "in") } else { ("Added", "to") };
                self.toast(format!("{verb} {} {to} {}", spec.alias, download::tilde(&real)), Tone::Good);
                self.filter.clear();
                self.pending_select = Some(spec.alias);
                self.load_hosts();
            }
            Err(e) => {
                form.error = Some(format!("{e:#}"));
                self.popup = Some(Popup::HostForm(form));
            }
        }
    }

    fn delete_host(&mut self, alias: &str, file: &std::path::Path) {
        if self.sessions.contains_key(alias) {
            self.close_session(alias);
        }
        match configedit::modify(file, |t| configedit::delete_in(t, alias)) {
            Ok(real) => {
                let name = real.file_name().unwrap_or_default().to_string_lossy().to_string();
                self.toast(format!("Removed {alias}. Backup: {name}.drawer.bak"), Tone::Good);
                self.load_hosts();
            }
            Err(e) => self.toast(format!("{e:#}"), Tone::Bad),
        }
    }

    fn ask_copy_key(&mut self) {
        let Some(h) = self.current_host().cloned() else { return };
        if self.sessions.get(&h.alias).map(|s| &s.state) != Some(&State::Connected) {
            return self.toast(format!("Connect to {} first (enter), then press K", h.alias), Tone::Info);
        }
        // Prefer the key this host is configured with, then the usual defaults.
        let mut candidates = Vec::new();
        if let Some(file) = &h.source
            && let Ok(spec) = configedit::read_spec(file, &h.alias)
            && !spec.identity_file.is_empty()
        {
            let p = hosts::expand(&spec.identity_file, &hosts::ssh_dir());
            candidates.push(PathBuf::from(format!("{}.pub", p.display())));
        }
        for n in ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"] {
            candidates.push(hosts::ssh_dir().join(n));
        }
        for p in candidates {
            if let Ok(text) = std::fs::read_to_string(&p) {
                let key = text.lines().next().unwrap_or("").trim().to_string();
                if remote::valid_pubkey(&key) {
                    self.popup = Some(Popup::CopyKey { alias: h.alias, key_path: p, key });
                    return;
                }
            }
        }
        self.toast("No SSH key found. Create one with: ssh-keygen -t ed25519", Tone::Info);
    }

    fn copy_key(&mut self, alias: String, key: String) {
        if !crate::session::SHARED {
            // Windows: no shared connection to add it over, so hand over the
            // command to paste into the shell, which is logged in.
            match remote::install_key_command(&key) {
                Some(cmd) => {
                    crate::clipboard::copy(&cmd);
                    self.toast(
                        format!("Copied a command that adds your key; paste it into {alias}'s shell"),
                        Tone::Info,
                    );
                }
                None => self.toast("That doesn't look like an SSH public key", Tone::Bad),
            }
            return;
        }
        let Some((dest, path)) = self.sessions.get(&alias).map(|s| (s.dest.clone(), s.control_path.clone())) else {
            return;
        };
        let tx = self.tx.clone();
        self.toast(format!("Copying key to {alias}…"), Tone::Info);
        tokio::spawn(async move {
            let result = remote::install_key(&dest, &path, &key).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::KeyInstalled { alias, result });
        });
    }

    // ------------------------------------------------------------- sessions

    fn connect_selected(&mut self) {
        let Some(host) = self.current_host().cloned() else { return };
        self.attention.remove(&host.alias);
        let session = self.sessions.get(&host.alias);
        if session.is_some_and(|s| s.is_live()) {
            self.focus = Focus::Shell;
            return;
        }
        // A tailnet machine the ssh config says nothing about: ask whose
        // account it is, and again if that one was turned down.
        let refused = session.is_some_and(|s| s.refused());
        if host.is_tailnet() && (host.user.is_none() || refused && self.logins.contains_key(&host.alias)) {
            let typed = self.logins.get(&host.alias).cloned().unwrap_or_default();
            self.popup = Some(Popup::Name(NameInput {
                alias: host.alias.clone(),
                dir: host.dest().to_string(),
                op: NameOp::Login,
                input: Input::from(typed),
                error: None,
            }));
            return;
        }
        self.connect(&host);
    }

    fn connect(&mut self, host: &Host) {
        // A typed login goes in the destination, so the file browser and
        // forwards, which reuse it, log in the same way.
        let dest = match self.logins.get(&host.alias) {
            Some(u) if host.is_tailnet() => format!("{u}@{}", host.dest()),
            _ => host.dest().to_string(),
        };
        let dir = match &self.socket_dir {
            Ok(d) => d.clone(),
            Err(e) => return self.toast(format!("Cannot connect: {e}"), Tone::Bad),
        };
        let (rows, cols) = self.shell_size();
        let id = self.id();
        let tx = self.tx.clone();
        match Session::spawn(id, &host.alias, &dest, rows, cols, &dir, move || {
            let _ = tx.send(Msg::Output);
        }) {
            Ok(s) => {
                self.sessions.insert(host.alias.clone(), s);
                self.focus = Focus::Shell;
            }
            Err(e) => self.toast(format!("{e:#}"), Tone::Bad),
        }
    }

    fn close_session(&mut self, alias: &str) {
        if let Some(mut s) = self.sessions.remove(alias) {
            s.kill();
        }
        for t in self.transfers.iter().filter(|t| t.alias == alias) {
            t.cancel.store(true, Ordering::Relaxed);
        }
        self.attention.remove(alias);
        if self.focus == Focus::Shell {
            self.focus = Focus::Machines;
        }
        self.rebuild_hosts(None);
    }

    /// Jump to the next machine with an open session, wrapping around.
    fn next_open(&mut self) {
        let open: Vec<usize> = (0..self.hosts.len())
            .filter(|&i| self.sessions.get(&self.hosts[i].alias).is_some_and(|s| s.is_live()))
            .collect();
        match open.iter().find(|&&i| i > self.selected).or(open.first()) {
            Some(&i) if i != self.selected => {
                self.filter.clear();
                self.searching = false;
                self.selected = i;
                self.focus = Focus::Shell;
            }
            Some(_) => self.toast("No other machine is open", Tone::Info),
            None => self.toast("No machine is open", Tone::Info),
        }
    }

    /// Bring a hidden transfer card back.
    fn show_transfers(&mut self) {
        if let Some(t) = self.transfers.first() {
            self.popup = Some(Popup::Transfer(t.id));
        }
    }

    /// The command that opens this machine in any terminal.
    fn ssh_command(h: &Host) -> String {
        let word = |s: &str| {
            let plain = s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:@".contains(c));
            if plain { s.to_string() } else { remote::shell_quote(s) }
        };
        match hosts::config_override() {
            Some(f) => format!("ssh -F {} {}", word(&f.to_string_lossy()), word(h.dest())),
            None => format!("ssh {}", word(h.dest())),
        }
    }

    /// Stop everything. Transfers get a moment to clear away what they hadn't
    /// finished: half a folder looks just like a whole one.
    async fn shutdown(&mut self, rx: &mut UnboundedReceiver<Msg>) {
        for t in &self.transfers {
            t.cancel.store(true, Ordering::Relaxed);
        }
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while !self.transfers.is_empty() {
                let Some(msg) = rx.recv().await else { break };
                self.on_msg(msg);
            }
        })
        .await;
        for (_, mut s) in self.sessions.drain() {
            s.kill();
        }
    }

    fn shell_size(&self) -> (u16, u16) {
        match self.panes.shell {
            Some(r) => (r.height.saturating_sub(2), r.width.saturating_sub(2)),
            None => (24, 80),
        }
    }

    /// Called every frame with the current screen size.
    pub fn apply_area(&mut self, area: Rect) {
        // Zoom only makes sense while the shell has focus.
        if self.focus != Focus::Shell {
            self.zoom = false;
        }
        self.panes = ui::layout(area, self.focus, self.zoom);
        if let Some(r) = self.panes.shell {
            let (rows, cols) = (r.height.saturating_sub(2), r.width.saturating_sub(2));
            for s in self.sessions.values_mut() {
                s.resize(rows, cols);
            }
        }
    }

    fn start_sftp(&mut self, alias: &str) {
        let Some(s) = self.sessions.get_mut(alias) else { return };
        if s.state != State::Connected || s.files.sftp.is_some() || s.sftp_starting {
            return;
        }
        s.sftp_starting = true;
        s.files.loading = true;
        s.files.error = None;
        let (id, dest, path, tx) = (s.id, s.dest.clone(), s.control_path.clone(), self.tx.clone());
        tokio::spawn(async move {
            let msg = match remote::connect(&dest, &path).await {
                Ok((sftp, home)) => Msg::SftpReady { session: id, sftp, home },
                Err(e) => Msg::SftpFailed { session: id, error: format!("{e:#}") },
            };
            let _ = tx.send(msg);
        });
    }

    fn list_dir(&mut self, alias: &str, dir: String) {
        let Some(s) = self.sessions.get_mut(alias) else { return };
        let Some(sftp) = s.files.sftp.clone() else { return };
        s.files.loading = true;
        s.files.error = None;
        let (id, tx) = (s.id, self.tx.clone());
        tokio::spawn(async move {
            let result = remote::list(&sftp, &dir).await;
            let _ = tx.send(Msg::Listing { session: id, dir, result });
        });
    }

    fn session_by_id(&mut self, id: u64) -> Option<&mut Session> {
        self.sessions.values_mut().find(|s| s.id == id)
    }

    // ------------------------------------------------------------- messages

    pub fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Output => {}
            Msg::HostsLoaded(scan) => self.on_hosts(scan),
            Msg::HostResolved(h) => {
                self.unresolved.remove(&h.alias);
                if let Some(slot) = self.config.iter_mut().find(|x| x.alias == h.alias) {
                    let source = slot.source.take();
                    *slot = Host { source, ..h };
                }
                self.rebuild_hosts(None);
            }
            Msg::Tailnet(answer) => {
                self.tailnet_busy = false;
                self.tailnet_asked = Instant::now();
                if let Some(status) = answer
                    && status != self.tailnet
                {
                    self.tailnet = status;
                    self.rebuild_hosts(None);
                }
            }
            Msg::DeviceResolved(h) => {
                self.resolved.insert(h.alias.clone(), h);
                self.rebuild_hosts(None);
            }
            Msg::Located { session, typed, result } => {
                let Some(s) = self.session_by_id(session) else { return };
                let (alias, cwd) = (s.alias.clone(), s.files.cwd.clone());
                match result {
                    Ok((dir, file)) => {
                        s.files.show_hidden |= file.as_ref().is_some_and(|f| f.starts_with('.'));
                        s.files.pending_select = file;
                        s.files.filter.clear();
                        self.list_dir(&alias, dir);
                    }
                    // Back to the input with what was typed, to fix it.
                    Err(e) if self.popup.is_none() => {
                        self.popup = Some(Popup::Name(NameInput {
                            alias,
                            dir: cwd,
                            op: NameOp::GoTo,
                            input: typed,
                            error: Some(e),
                        }))
                    }
                    Err(e) => self.toast(e, Tone::Bad),
                }
            }
            Msg::SftpReady { session, sftp, home } => {
                let Some(s) = self.session_by_id(session) else { return };
                s.sftp_starting = false;
                s.files.sftp = Some(sftp);
                s.files.home = home.clone();
                // A browser that had to reconnect picks up where it was.
                let dir = if s.files.cwd.is_empty() { home } else { s.files.cwd.clone() };
                let alias = s.alias.clone();
                self.list_dir(&alias, dir);
            }
            Msg::SftpFailed { session, error } => {
                let Some(s) = self.session_by_id(session) else { return };
                s.sftp_starting = false;
                s.files.loading = false;
                s.files.error = Some(error);
            }
            Msg::Listing { session, dir, result } => {
                let Some(s) = self.session_by_id(session) else { return };
                let f = &mut s.files;
                f.loading = false;
                match result {
                    Ok(entries) => {
                        let same_dir = f.cwd == dir;
                        let prev = if same_dir { f.current().map(|e| e.name) } else { f.came_from.take() };
                        let prev = f.pending_select.take().or(prev);
                        if !same_dir {
                            f.filter.clear();
                            f.filtering = false;
                        }
                        f.cwd = dir;
                        f.entries = entries;
                        f.resort();
                        f.error = None;
                        f.selected = prev.and_then(|n| f.visible().iter().position(|e| e.name == n)).unwrap_or(0);
                    }
                    Err(e) => {
                        f.came_from = None;
                        // Its connection is gone: r opens a new one.
                        let gone = remote::hung_up(&e);
                        if gone {
                            f.sftp = None;
                        }
                        f.error = Some(if gone { "the connection closed".into() } else { e });
                    }
                }
            }
            Msg::Transfer { id, progress } => self.on_transfer(id, progress),
            Msg::KeyInstalled { alias, result } => match result {
                Ok(true) => {
                    self.toast(format!("Key added to {alias}. Next login won't ask for a password."), Tone::Good)
                }
                Ok(false) => self.toast(format!("Your key was already on {alias}."), Tone::Info),
                Err(e) => self.toast(format!("Couldn't copy key to {alias}: {e}"), Tone::Bad),
            },
            Msg::FileOp { session, dir, select, result } => {
                let Some(s) = self.session_by_id(session) else { return };
                let alias = s.alias.clone();
                let refresh = s.files.cwd == dir;
                if refresh {
                    s.files.pending_select = select;
                }
                match result {
                    Ok(text) => self.toast(text, Tone::Good),
                    Err(e) => self.toast(e, Tone::Bad),
                }
                if refresh {
                    self.list_dir(&alias, dir);
                }
            }
            Msg::Preview { session, path, result } => {
                let alias = self.sessions.values().find(|s| s.id == session).map(|s| s.alias.clone());
                if let Some(Popup::Preview(p)) = &mut self.popup
                    && p.path == path
                    && Some(&p.alias) == alias.as_ref()
                {
                    p.body = match result {
                        Ok((bytes, more)) => match preview_lines(&bytes) {
                            Some(lines) => {
                                p.widest = lines.iter().map(|l| ui::width(l)).max().unwrap_or(0);
                                PreviewBody::Text(lines, more)
                            }
                            None => PreviewBody::Binary,
                        },
                        Err(e) => PreviewBody::Failed(e),
                    };
                }
            }
            Msg::Forward { session, fwd, cancel, result } => {
                let Some(s) = self.session_by_id(session) else { return };
                let alias = s.alias.clone();
                match result {
                    Ok(()) if cancel => {
                        s.forwards.retain(|f| f != &fwd);
                        self.toast(format!("Stopped forwarding localhost:{}", fwd.port()), Tone::Info);
                    }
                    Ok(()) => {
                        if !s.forwards.contains(&fwd) {
                            s.forwards.push(fwd.clone());
                        }
                        let text = match &fwd {
                            Forward::Socks { port } => format!("SOCKS proxy on localhost:{port} through {alias}"),
                            f => format!("localhost:{} now reaches {} on {alias}", f.port(), f.target()),
                        };
                        self.toast(text, Tone::Good);
                    }
                    Err(e) => {
                        let text = format!("Couldn't forward: {e}");
                        if let Some(Popup::Forwards(p)) = &mut self.popup
                            && p.alias == alias
                        {
                            // Back to the input with what was typed, to fix it.
                            if !cancel {
                                p.input = Some(fwd.spec().into());
                            }
                            p.error = Some(e);
                        }
                        self.toast(text, Tone::Bad);
                    }
                }
                if let Some(Popup::Forwards(p)) = &mut self.popup {
                    let n = self.sessions.get(&p.alias).map(|s| s.forwards.len()).unwrap_or(0);
                    p.selected = p.selected.min(n.saturating_sub(1));
                }
            }
        }
    }

    fn on_transfer(&mut self, id: u64, progress: Progress) {
        let Some(i) = self.transfers.iter().position(|t| t.id == id) else { return };
        match progress {
            Progress::Update { done, total, file } => {
                let t = &mut self.transfers[i];
                t.done = done;
                if total > 0 {
                    t.total = total;
                }
                if !file.is_empty() {
                    t.file = file;
                }
            }
            Progress::Done(result) => {
                let t = self.transfers.remove(i);
                if matches!(self.popup, Some(Popup::Transfer(p)) if p == id) {
                    self.popup = None;
                }
                match result {
                    Ok(shown) if t.upload => {
                        self.toast(format!("Uploaded {shown}"), Tone::Good);
                        let refresh = self
                            .sessions
                            .get(&t.alias)
                            .filter(|s| s.files.cwd == t.remote_path)
                            .map(|s| s.files.cwd.clone());
                        if let Some(dir) = refresh {
                            self.list_dir(&t.alias, dir);
                        }
                    }
                    Ok(shown) => {
                        self.stamps.insert((t.alias, t.remote_path), t.stamped);
                        self.toast(format!("Saved {shown}"), Tone::Good);
                    }
                    Err(e) if e == "Cancelled" => self.toast(format!("Cancelled {}", t.name), Tone::Info),
                    Err(e) => self.toast(format!("{} failed: {e}", t.name), Tone::Bad),
                }
            }
        }
    }

    /// Periodic housekeeping. Returns true if a redraw is needed.
    pub fn on_tick(&mut self) -> bool {
        let mut changed = false;
        let mut need_sftp = Vec::new();
        for s in self.sessions.values_mut() {
            if s.poll() {
                changed = true;
                match s.state {
                    State::Connected => need_sftp.push(s.alias.clone()),
                    State::Failed(_) | State::Ended(Some(1..)) => {
                        self.attention.insert(s.alias.clone());
                    }
                    _ => {}
                }
            }
        }
        if let Some(cur) = self.current_host().map(|h| h.alias.clone())
            && (self.focus != Focus::Machines || self.sessions.get(&cur).is_some_and(|s| s.is_live()))
        {
            self.attention.remove(&cur);
        }
        for a in need_sftp {
            self.start_sftp(&a);
        }
        if self.tailnet_asked.elapsed() >= TAILNET_EVERY {
            self.poll_tailnet();
        }
        self.resolve_devices();
        if self.toast.as_ref().is_some_and(|t| Instant::now() > t.until) {
            self.toast = None;
            changed = true;
        }
        // Transfers and logins show how long they've been at it.
        changed || !self.transfers.is_empty() || self.sessions.values().any(|s| s.state == State::Connecting)
    }

    // ---------------------------------------------------------------- input

    /// Handle one terminal event. Returns true if the screen needs a redraw.
    pub fn on_event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Paste(text) => self.on_paste(text),
            Event::Mouse(m) => return self.on_mouse(m),
            Event::Resize(..) => {}
            _ => return false,
        }
        true
    }

    // ---------------------------------------------------------------- mouse

    /// The shell pane's inside (without its border).
    fn shell_inner(&self) -> Option<Rect> {
        self.panes.shell.map(|r| Rect::new(r.x + 1, r.y + 1, r.width.saturating_sub(2), r.height.saturating_sub(2)))
    }

    /// Screen position to (row, col) inside the shell. `clamp` pins positions
    /// outside the pane to its nearest edge (for drags).
    fn shell_cell(&self, x: u16, y: u16, clamp: bool) -> Option<(u16, u16)> {
        let r = self.shell_inner().filter(|r| r.width > 0 && r.height > 0)?;
        if clamp {
            let col = x.clamp(r.left(), r.right() - 1) - r.x;
            let row = y.clamp(r.top(), r.bottom() - 1) - r.y;
            return Some((row, col));
        }
        r.contains(Position { x, y }).then(|| (y - r.y, x - r.x))
    }

    fn on_mouse(&mut self, m: MouseEvent) -> bool {
        use MouseEventKind as K;
        let (x, y) = (m.column, m.row);
        if self.onboarding.is_some() {
            if m.kind == K::Down(MouseButton::Left)
                && let Some(Hit::Key(k)) = self.hit_at(x, y)
            {
                self.on_key(k);
                return true;
            }
            return false;
        }
        // A drag that began in the shell follows the pointer anywhere.
        if let Some(grab) = self.grab
            && matches!(m.kind, K::Drag(_) | K::Up(_))
        {
            return self.on_grab(grab, m);
        }
        if self.popup.is_some() {
            return self.on_popup_mouse(m);
        }
        let in_rect = |r: Option<Rect>| r.is_some_and(|r| r.contains(Position { x, y }));
        let wheel = match m.kind {
            K::ScrollUp => Some(-1),
            K::ScrollDown => Some(1),
            _ => None,
        };
        if let Some(dir) = wheel {
            if in_rect(self.panes.shell) {
                self.shell_wheel(dir < 0, m);
            } else if in_rect(Some(self.panes.machines)) {
                self.move_selection(dir);
            } else if in_rect(self.panes.files)
                && let Some(s) = self.current_session_mut()
            {
                let f = &mut s.files;
                f.selected = f.selected.saturating_add_signed(dir).min(f.visible().len().saturating_sub(1));
            }
            return true;
        }
        match m.kind {
            K::Down(button) => {
                // A release lost outside the window must not leave a drag running.
                self.grab = None;
                if let Some(sel) = &mut self.selection {
                    sel.dragging = false;
                }
                if button == MouseButton::Left {
                    match self.hit_at(x, y) {
                        Some(Hit::Key(k)) => {
                            self.on_key(k);
                            return true;
                        }
                        Some(Hit::Transfers) => {
                            self.show_transfers();
                            return true;
                        }
                        _ => {}
                    }
                }
                if in_rect(self.panes.shell) {
                    self.focus = Focus::Shell;
                    self.shell_press(m);
                    return true;
                }
                if button != MouseButton::Left {
                    return false;
                }
                self.selection = None;
                let count = self.clicks.press(x, y);
                if in_rect(Some(self.panes.machines)) {
                    self.focus = Focus::Machines;
                    self.searching = false;
                    // Hits are from the last frame; the list may have changed since.
                    if let Some(Hit::Machine(i)) = self.hit_at(x, y)
                        && let Some(alias) = self.hosts.get(i).map(|h| h.alias.clone())
                    {
                        self.selected = i;
                        self.attention.remove(&alias);
                        if count == 2 {
                            self.connect_selected();
                        }
                    }
                } else if in_rect(self.panes.files) {
                    self.focus = Focus::Files;
                    if let Some(Hit::File(i)) = self.hit_at(x, y)
                        && let Some(s) = self.current_session_mut()
                    {
                        s.files.filtering = false;
                        s.files.selected = i.min(s.files.visible().len().saturating_sub(1));
                        if count == 2 {
                            self.on_files_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                    }
                }
                true
            }
            K::Moved => {
                // Hover reports, for programs that asked for every motion.
                if let Some((row, col)) = self.shell_cell(x, y, false)
                    && let Some(s) = self.current_session_mut()
                    && s.is_live()
                    && s.scrollback() == 0
                {
                    let (mode, enc) = s.mouse_mode();
                    if let Some(bytes) = mouse::encode(m.kind, m.modifiers, col, row, mode, enc) {
                        s.write(&bytes);
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn on_popup_mouse(&mut self, m: MouseEvent) -> bool {
        use MouseEventKind as K;
        let (x, y) = (m.column, m.row);
        match m.kind {
            K::ScrollUp | K::ScrollDown => {
                let up = m.kind == K::ScrollUp;
                match &mut self.popup {
                    Some(Popup::Preview(p)) => p.scroll_by(if up { -(mouse::WHEEL_LINES as isize) } else { 3 }),
                    Some(Popup::Help(s)) => {
                        s.set(if up { s.get().saturating_sub(2) } else { s.get().saturating_add(2) })
                    }
                    Some(Popup::Forwards(p)) if p.input.is_none() => {
                        let n = self.sessions.get(&p.alias).map(|s| s.forwards.len()).unwrap_or(0);
                        p.selected =
                            if up { p.selected.saturating_sub(1) } else { (p.selected + 1).min(n.saturating_sub(1)) };
                    }
                    _ => return false,
                }
                true
            }
            K::Down(MouseButton::Left) => {
                match self.hit_at(x, y) {
                    Some(Hit::Key(k)) => self.on_key(k),
                    Some(_) => {}
                    // Outside the card: read-only cards close, the rest stay put.
                    None => {
                        if matches!(self.popup, Some(Popup::Help(_) | Popup::Preview(_))) {
                            self.popup = None;
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn shell_press(&mut self, m: MouseEvent) {
        let (x, y) = (m.column, m.row);
        self.selection = None;
        // Clicks on the border only focus.
        let Some((row, col)) = self.shell_cell(x, y, false) else { return };
        let Some(s) = self.current_session_mut() else { return };
        let (mode, enc) = s.mouse_mode();
        let shift = m.modifiers.contains(KeyModifiers::SHIFT);
        if s.is_live() && mode != vt100::MouseProtocolMode::None && !shift && s.scrollback() == 0 {
            if let Some(bytes) = mouse::encode(m.kind, m.modifiers, col, row, mode, enc) {
                s.write(&bytes);
            }
            self.grab = Some(Grab::Forward);
            return;
        }
        if m.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        let alias = s.alias.clone();
        let parser = Arc::clone(&s.parser);
        let count = self.clicks.press(x, y);
        let span = match count {
            1 => Some((col, col)),
            2 => parser.lock().ok().and_then(|p| mouse::word_at(p.screen(), row, col)),
            _ => Some((0, self.shell_inner().map(|r| r.width.saturating_sub(1)).unwrap_or(0))),
        };
        let Some((a, b)) = span else { return };
        self.selection = Some(Selection { alias, anchor: (row, a), head: (row, b), dragging: count == 1 });
        if count == 1 {
            self.grab = Some(Grab::Select);
        } else {
            self.copy_selection();
        }
    }

    fn on_grab(&mut self, grab: Grab, m: MouseEvent) -> bool {
        let up = matches!(m.kind, MouseEventKind::Up(_));
        if up {
            self.grab = None;
        }
        let Some((row, col)) = self.shell_cell(m.column, m.row, true) else { return false };
        match grab {
            Grab::Forward => {
                if let Some(s) = self.current_session_mut()
                    && s.is_live()
                {
                    let (mode, enc) = s.mouse_mode();
                    if let Some(bytes) = mouse::encode(m.kind, m.modifiers, col, row, mode, enc) {
                        s.write(&bytes);
                    }
                }
                false
            }
            Grab::Select => {
                let Some(sel) = &mut self.selection else { return false };
                sel.head = (row, col);
                if up {
                    sel.dragging = false;
                    if sel.is_empty() {
                        self.selection = None;
                    } else {
                        self.copy_selection();
                    }
                }
                true
            }
        }
    }

    fn copy_selection(&mut self) {
        let Some(sel) = &self.selection else { return };
        let Some(s) = self.sessions.get(&sel.alias) else { return };
        let text = match s.parser.lock() {
            Ok(p) => sel.text(p.screen()),
            Err(_) => return,
        };
        if text.trim().is_empty() {
            return;
        }
        clipboard::copy(&text);
        let n = text.chars().count();
        self.toast(format!("Copied {n} character{}", if n == 1 { "" } else { "s" }), Tone::Good);
    }

    /// The wheel over the shell: the remote program gets it if it asked for
    /// the mouse; full-screen programs get arrow keys (like any terminal);
    /// otherwise it scrolls drawer's own scrollback.
    fn shell_wheel(&mut self, up: bool, m: MouseEvent) {
        let cell = self.shell_cell(m.column, m.row, true);
        self.selection = None;
        let Some(s) = self.current_session_mut() else { return };
        let shift = m.modifiers.contains(KeyModifiers::SHIFT);
        if s.is_live() && s.scrollback() == 0 && !shift {
            let (mode, enc) = s.mouse_mode();
            if mode != vt100::MouseProtocolMode::None {
                let (row, col) = cell.unwrap_or((0, 0));
                if let Some(bytes) = mouse::encode(m.kind, m.modifiers, col, row, mode, enc) {
                    s.write(&bytes);
                }
                return;
            }
            if s.alternate_screen() {
                let key = KeyEvent::new(if up { KeyCode::Up } else { KeyCode::Down }, KeyModifiers::NONE);
                if let Some(bytes) = keys::encode(key, s.app_cursor()) {
                    s.write(&bytes.repeat(mouse::WHEEL_LINES));
                }
                return;
            }
        }
        let n = mouse::WHEEL_LINES as isize;
        s.scroll_by(if up { n } else { -n });
    }

    fn on_paste(&mut self, text: String) {
        // Pasting into a text field: one line, no control characters.
        let clean: String = text.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).collect();
        match &mut self.popup {
            Some(Popup::HostForm(f)) => {
                f.fields[f.focus].insert(&clean);
                f.error = None;
                return;
            }
            Some(Popup::Upload(p)) => {
                p.input.insert(&clean);
                p.suggestions = complete(p.input.as_str()).1;
                p.error = None;
                return;
            }
            Some(Popup::Name(p)) => {
                p.input.insert(&clean);
                p.error = None;
                return;
            }
            Some(Popup::Forwards(p)) => {
                if let Some(input) = &mut p.input {
                    input.insert(&clean);
                    p.error = None;
                }
                return;
            }
            Some(_) => return,
            None => {}
        }
        if self.focus == Focus::Files
            && let Some(s) = self.current_session_mut()
            && s.files.filtering
        {
            s.files.filter.insert(&clean);
            s.files.selected = 0;
            return;
        }
        if self.searching {
            self.filter.insert(&clean);
            self.select_best_match();
            self.snap_selection();
            return;
        }
        if self.focus == Focus::Shell
            && let Some(s) = self.current_session_mut()
        {
            if s.bracketed_paste() {
                let mut v = b"\x1b[200~".to_vec();
                v.extend(text.replace("\x1b[201~", "").as_bytes());
                v.extend(b"\x1b[201~");
                s.write(&v);
            } else {
                s.write(text.as_bytes());
            }
        }
    }

    fn on_onboarding_key(&mut self, k: KeyEvent) {
        let Some(ob) = &mut self.onboarding else { return };
        let last = ob.step + 1 >= onboarding::STEPS;
        match k.code {
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab | KeyCode::Char(' ') if !last => ob.step += 1,
            KeyCode::Enter if !last => ob.step += 1,
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => ob.step = ob.step.saturating_sub(1),
            KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') | KeyCode::Right => {
                onboarding::mark_done();
                self.onboarding = None;
            }
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            _ => {}
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        if self.onboarding.is_some() {
            return self.on_onboarding_key(k);
        }
        // Typing clears a finished selection, like in any terminal.
        if self.selection.as_ref().is_some_and(|s| !s.dragging) {
            self.selection = None;
        }
        if self.popup.is_some() {
            return self.on_popup_key(k);
        }
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Char('1') if alt => {
                self.zoom = false;
                return self.focus = Focus::Machines;
            }
            KeyCode::Char('2') if alt => return self.focus = Focus::Shell,
            KeyCode::Char('3') if alt => {
                self.zoom = false;
                return self.focus = Focus::Files;
            }
            KeyCode::Char('z') | KeyCode::Char('Z') if alt => {
                self.zoom = !self.zoom;
                if self.zoom {
                    self.focus = Focus::Shell;
                }
                return;
            }
            KeyCode::Char('`') if alt => return self.next_open(),
            KeyCode::Char('q') if alt => return self.request_quit(),
            _ => {}
        }
        match self.focus {
            Focus::Machines => self.on_machines_key(k),
            Focus::Shell => self.on_shell_key(k),
            Focus::Files => self.on_files_key(k),
        }
    }

    fn request_quit(&mut self) {
        let live = self.live_sessions();
        if live > 0 { self.popup = Some(Popup::ConfirmQuit(live)) } else { self.quit = true }
    }

    fn on_common_key(&mut self, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Char('?') => self.popup = Some(Popup::Help(Cell::new(0))),
            KeyCode::Char('q') => self.request_quit(),
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => self.request_quit(),
            _ => return false,
        }
        true
    }

    fn on_search_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {
                self.searching = false;
                self.filter.clear();
            }
            KeyCode::Enter => {
                self.searching = false;
                self.connect_selected();
                // The search did its job; the whole list is back next time.
                self.filter.clear();
            }
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Down => self.move_selection(1),
            _ => {
                let before = self.filter.as_str().to_string();
                self.filter.key(k, 64);
                if self.filter.as_str() != before {
                    self.select_best_match();
                }
            }
        }
        self.snap_selection();
    }

    fn on_machines_key(&mut self, k: KeyEvent) {
        if self.searching {
            return self.on_search_key(k);
        }
        if self.on_common_key(k) {
            return;
        }
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Home | KeyCode::Char('g') => self.move_selection(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_selection(isize::MAX / 2),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.connect_selected(),
            KeyCode::Char('/') => self.searching = true,
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.snap_selection();
            }
            KeyCode::Char('.') if self.can_hide_hosts() => {
                self.show_all = !self.show_all;
                self.snap_selection();
            }
            KeyCode::Char('t') => self.show_transfers(),
            KeyCode::Char('y') => {
                if let Some(h) = self.current_host() {
                    let cmd = Self::ssh_command(h);
                    clipboard::copy(&cmd);
                    self.toast(format!("Copied {cmd}"), Tone::Good);
                }
            }
            KeyCode::Char('a') => self.open_add_form(),
            KeyCode::Char('e') => self.open_edit_form(),
            KeyCode::Char('D') => {
                if let Some(h) = self.current_host() {
                    match h.source.clone() {
                        Some(file) => self.popup = Some(Popup::ConfirmDelete { alias: h.alias.clone(), file }),
                        None if h.is_tailnet() => {
                            let msg = format!("{} comes from Tailscale; remove it in the admin console", h.alias);
                            self.toast(msg, Tone::Info)
                        }
                        None => {
                            let msg = format!("{} isn't in a config file", h.alias);
                            self.toast(msg, Tone::Info)
                        }
                    }
                }
            }
            KeyCode::Char('K') => self.ask_copy_key(),
            KeyCode::Char('f') => self.open_forwards(),
            KeyCode::Char('x') => {
                if let Some(h) = self.current_host() {
                    let alias = h.alias.clone();
                    match self.sessions.get(&alias) {
                        Some(s) if s.is_live() => self.popup = Some(Popup::ConfirmClose(alias)),
                        Some(_) => self.close_session(&alias),
                        None => {}
                    }
                }
            }
            KeyCode::Char('r') => {
                self.load_hosts();
                self.poll_tailnet();
                let what = if self.tailnet == tailscale::Status::Absent { "" } else { " and Tailscale" };
                self.toast(format!("Reloaded ssh config{what}"), Tone::Info);
            }
            KeyCode::Tab => self.focus = Focus::Shell,
            KeyCode::BackTab => self.focus = Focus::Files,
            _ => {}
        }
        if let Some(a) = self.current_host().map(|h| h.alias.clone()) {
            self.attention.remove(&a);
        }
    }

    fn on_shell_key(&mut self, k: KeyEvent) {
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let Some(s) = self.current_session_mut() else {
            // No session: behave like the machines pane so keys are not lost.
            match k.code {
                KeyCode::Enter => self.connect_selected(),
                KeyCode::Tab => self.focus = Focus::Files,
                KeyCode::BackTab => self.focus = Focus::Machines,
                KeyCode::Char('e') => self.open_edit_form(),
                _ => {
                    self.on_common_key(k);
                }
            }
            return;
        };
        let scrolled = s.scrollback() > 0;
        let half = s.half_page();
        let jump = shift || k.modifiers.contains(KeyModifiers::ALT);
        if !s.is_live() {
            match k.code {
                // What happened before the session ended stays readable.
                KeyCode::PageUp => s.scroll_by(half),
                KeyCode::PageDown => s.scroll_by(-half),
                KeyCode::Up => s.scroll_by(1),
                KeyCode::Down => s.scroll_by(-1),
                KeyCode::Esc if scrolled => s.set_scroll(0),
                KeyCode::Enter => self.connect_selected(),
                KeyCode::Char('x') => {
                    let a = s.alias.clone();
                    self.close_session(&a);
                }
                KeyCode::Tab => self.focus = Focus::Files,
                KeyCode::BackTab => self.focus = Focus::Machines,
                _ => {
                    self.on_common_key(k);
                }
            }
            return;
        }
        match k.code {
            // shift+pgup is the classic; many terminals (Ghostty, kitty) keep
            // it for themselves, so alt+pgup does the same.
            KeyCode::PageUp if jump => s.scroll_by(half),
            KeyCode::PageDown if jump => s.scroll_by(-half),
            // While scrolled back, the reading keys scroll instead of typing.
            KeyCode::PageUp if scrolled => s.scroll_by(half),
            KeyCode::PageDown if scrolled => s.scroll_by(-half),
            KeyCode::Up if scrolled => s.scroll_by(1),
            KeyCode::Down if scrolled => s.scroll_by(-1),
            KeyCode::Home if scrolled => s.set_scroll(usize::MAX),
            KeyCode::End | KeyCode::Esc if scrolled => s.set_scroll(0),
            _ => {
                if let Some(bytes) = keys::encode(k, s.app_cursor()) {
                    s.write(&bytes);
                }
            }
        }
    }

    fn on_files_filter_key(&mut self, k: KeyEvent) {
        let Some(s) = self.current_session_mut() else { return };
        let f = &mut s.files;
        let cur = f.current().map(|e| e.name);
        match k.code {
            KeyCode::Esc => {
                f.filtering = false;
                f.filter.clear();
                f.select_name(cur.as_deref());
            }
            KeyCode::Enter => f.filtering = false,
            KeyCode::Up => f.selected = f.selected.saturating_sub(1),
            KeyCode::Down => f.selected = (f.selected + 1).min(f.visible().len().saturating_sub(1)),
            KeyCode::Backspace if f.filter.is_empty() => f.filtering = false,
            _ => {
                let before = f.filter.as_str().len();
                f.filter.key(k, 128);
                match f.filter.as_str().len() {
                    n if n > before => f.selected = 0,
                    n if n < before => f.select_name(cur.as_deref()),
                    _ => {}
                }
            }
        }
    }

    fn on_files_key(&mut self, k: KeyEvent) {
        if self.current_session().is_some_and(|s| s.files.filtering) {
            return self.on_files_filter_key(k);
        }
        if self.on_common_key(k) {
            return;
        }
        match k.code {
            KeyCode::Tab => return self.focus = Focus::Machines,
            KeyCode::BackTab => return self.focus = Focus::Shell,
            KeyCode::Char('t') => return self.show_transfers(),
            // Nothing to browse yet: enter does what it does everywhere else.
            KeyCode::Enter if !self.current_session().is_some_and(|s| s.is_live()) => return self.connect_selected(),
            _ => {}
        }
        let Some(alias) = self.current_host().map(|h| h.alias.clone()) else { return };
        let page = self.panes.files.map(|r| r.height.saturating_sub(5) as usize).unwrap_or(10).max(1);
        let Some(s) = self.sessions.get_mut(&alias) else { return };
        if s.files.sftp.is_none() {
            if k.code == KeyCode::Char('r') && s.state == State::Connected {
                self.start_sftp(&alias);
            }
            return;
        }
        enum Act {
            None,
            List(String),
            Download(Entry),
            Upload(String),
            Preview(Entry),
            Name(NameOp),
            Remove(Entry),
            Copy(String),
            Cd(String),
            Note(&'static str),
        }
        let f = &mut s.files;
        let n = f.visible().len();
        let last = n.saturating_sub(1);
        let act = match k.code {
            KeyCode::Up | KeyCode::Char('k') => {
                f.selected = f.selected.saturating_sub(1);
                Act::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                f.selected = (f.selected + 1).min(last);
                Act::None
            }
            KeyCode::PageUp => {
                f.selected = f.selected.saturating_sub(page);
                Act::None
            }
            KeyCode::PageDown => {
                f.selected = (f.selected + page).min(last);
                Act::None
            }
            KeyCode::Home | KeyCode::Char('g') => {
                f.selected = 0;
                Act::None
            }
            KeyCode::End | KeyCode::Char('G') => {
                f.selected = last;
                Act::None
            }
            KeyCode::Char('.') => {
                let cur = f.current().map(|e| e.name);
                f.show_hidden = !f.show_hidden;
                f.selected = 0;
                f.select_name(cur.as_deref());
                Act::None
            }
            KeyCode::Char('/') => {
                f.filtering = true;
                Act::None
            }
            KeyCode::Esc if !f.filter.is_empty() => {
                let cur = f.current().map(|e| e.name);
                f.filter.clear();
                f.select_name(cur.as_deref());
                Act::None
            }
            KeyCode::Char('s') => {
                let cur = f.current().map(|e| e.name);
                f.sort = f.sort.next();
                f.resort();
                f.select_name(cur.as_deref());
                Act::None
            }
            KeyCode::Char('r') => Act::List(f.cwd.clone()),
            KeyCode::Char('~') => Act::List(f.home.clone()),
            KeyCode::Char('u') => Act::Upload(f.cwd.clone()),
            KeyCode::Char('n') => Act::Name(NameOp::Mkdir),
            KeyCode::Char(':') => Act::Name(NameOp::GoTo),
            KeyCode::Char('c') => Act::Cd(f.cwd.clone()),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace if f.cwd != "/" => {
                f.came_from = f.cwd.trim_end_matches('/').rsplit('/').next().map(str::to_string);
                Act::List(remote::parent(&f.cwd))
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => match f.current() {
                Some(e) if e.kind.is_dir() => Act::List(remote::join(&f.cwd, &e.name)),
                Some(e) if matches!(e.kind, Kind::File | Kind::LinkFile) => Act::Preview(e),
                _ => Act::None,
            },
            KeyCode::Char('p') | KeyCode::Char(' ') => match f.current() {
                Some(e) if matches!(e.kind, Kind::File | Kind::LinkFile) => Act::Preview(e),
                Some(e) if e.kind.is_dir() => Act::Note("That's a folder; open it with enter."),
                Some(_) => Act::Note("Only files can be previewed."),
                None => Act::None,
            },
            KeyCode::Char('d') => match f.current() {
                Some(e) if matches!(e.kind, Kind::File | Kind::LinkFile | Kind::Dir) => Act::Download(e),
                Some(e) if e.kind == Kind::LinkDir => {
                    Act::Note("That folder is a link; open it and download from inside.")
                }
                Some(_) => Act::Note("Only files and folders can be downloaded."),
                None => Act::None,
            },
            KeyCode::Char('R') => match f.current() {
                Some(e) => Act::Name(NameOp::Rename(e.name)),
                None => Act::None,
            },
            KeyCode::Char('D') | KeyCode::Delete => f.current().map(Act::Remove).unwrap_or(Act::None),
            KeyCode::Char('y') => match f.current() {
                Some(e) => Act::Copy(remote::join(&f.cwd, &e.name)),
                None => Act::Copy(f.cwd.clone()),
            },
            _ => Act::None,
        };
        let cwd = f.cwd.clone();
        match act {
            Act::None => {}
            Act::List(d) => self.list_dir(&alias, d),
            Act::Download(e) => {
                let path = remote::join(&cwd, &e.name);
                self.ask_download(alias, path, &e.name, e.size, e.kind == Kind::Dir);
            }
            Act::Upload(dir) => {
                let start = download::tilde(&dirs::home_dir().unwrap_or_default()) + "/";
                let mut p =
                    PathInput { alias, remote_dir: dir, input: start.into(), suggestions: Vec::new(), error: None };
                p.suggestions = complete(p.input.as_str()).1;
                self.popup = Some(Popup::Upload(p));
            }
            Act::Preview(e) => self.open_preview(&alias, &cwd, &e),
            Act::Name(op) => {
                let input = match &op {
                    NameOp::Rename(old) => Input::file_name(old),
                    NameOp::Mkdir | NameOp::GoTo | NameOp::Login => Input::default(),
                };
                self.popup = Some(Popup::Name(NameInput { alias, dir: cwd, op, input, error: None }));
            }
            Act::Remove(e) => {
                self.popup =
                    Some(Popup::ConfirmRemove { alias, dir: cwd, name: e.name.clone(), is_dir: e.kind == Kind::Dir })
            }
            Act::Copy(path) => {
                clipboard::copy(&path);
                self.toast(
                    format!("Copied {}", path.chars().filter(|c| !c.is_control()).collect::<String>()),
                    Tone::Good,
                );
            }
            Act::Cd(dir) => self.cd_shell(&alias, &dir),
            Act::Note(t) => self.toast(t, Tone::Info),
        }
    }

    fn ask_download(&mut self, alias: String, remote_path: String, raw_name: &str, size: u64, is_dir: bool) {
        let name = download::sanitize(raw_name);
        let target = download::preview_target(&self.downloads_dir, &name);
        self.popup = Some(Popup::Download(DownloadAsk { alias, remote_path, name, size, is_dir, target }));
    }

    fn open_preview(&mut self, alias: &str, dir: &str, e: &Entry) {
        let Some(s) = self.sessions.get(alias) else { return };
        let Some(sftp) = s.files.sftp.clone() else { return };
        let path = remote::join(dir, &e.name);
        let (id, tx, p) = (s.id, self.tx.clone(), path.clone());
        tokio::spawn(async move {
            let result = remote::read_head(&sftp, &p, PREVIEW_LIMIT).await;
            let _ = tx.send(Msg::Preview { session: id, path: p, result });
        });
        self.popup = Some(Popup::Preview(Preview {
            alias: alias.to_string(),
            path,
            name: e.name.clone(),
            size: e.size,
            body: PreviewBody::Loading,
            scroll: 0,
            shift: 0,
            widest: 0,
            cols: Cell::new(80),
            page: Cell::new(10),
        }));
    }

    /// Type `cd '<dir>'` into the shell, without pressing enter: whatever is
    /// running there gets to see it first.
    fn cd_shell(&mut self, alias: &str, dir: &str) {
        let Some(s) = self.sessions.get_mut(alias) else { return };
        if !s.is_live() {
            return self.toast("The shell isn't connected", Tone::Info);
        }
        if s.alternate_screen() {
            return self.toast("Close the full-screen program in the shell first", Tone::Info);
        }
        if dir.chars().any(char::is_control) {
            return self.toast("That folder's name has control characters; cd there by hand", Tone::Info);
        }
        s.write(format!("cd {}", remote::shell_quote(dir)).as_bytes());
        self.focus = Focus::Shell;
        self.toast("Press enter in the shell to go there", Tone::Info);
    }

    fn file_op(&mut self, alias: &str, dir: String, op: NameOp, name: String) {
        let Some(s) = self.sessions.get(alias) else { return };
        let Some(sftp) = s.files.sftp.clone() else {
            return self.toast("The file browser isn't connected", Tone::Bad);
        };
        let (id, tx) = (s.id, self.tx.clone());
        tokio::spawn(async move {
            let target = remote::join(&dir, &name);
            let result = match &op {
                NameOp::Mkdir => remote::make_dir(&sftp, &target).await.map(|_| format!("Created {name}/")),
                NameOp::Rename(old) => {
                    remote::rename(&sftp, &remote::join(&dir, old), &target).await.map(|_| format!("Renamed to {name}"))
                }
                NameOp::GoTo | NameOp::Login => return,
            };
            let select = result.is_ok().then_some(name);
            let _ = tx.send(Msg::FileOp { session: id, dir, select, result });
        });
    }

    /// Connect to a tailnet machine as the account just typed.
    fn log_in(&mut self, alias: &str, user: String) {
        self.logins.insert(alias.to_string(), user);
        self.rebuild_hosts(Some(alias.to_string()));
        if let Some(h) = self.hosts.iter().find(|h| h.alias == alias).cloned() {
            self.connect(&h);
        }
    }

    /// Show a typed path in the files pane.
    fn go_to(&mut self, p: NameInput) {
        let Some(s) = self.sessions.get(&p.alias) else { return };
        let Some(sftp) = s.files.sftp.clone() else {
            return self.toast("The file browser isn't connected", Tone::Bad);
        };
        let path = remote::absolute(p.input.as_str(), &p.dir, &s.files.home);
        let (session, tx, typed) = (s.id, self.tx.clone(), p.input);
        tokio::spawn(async move {
            let result = remote::locate(&sftp, &path)
                .await
                .map_err(|e| if e.to_lowercase().contains("no such file") { format!("Nothing at {path}") } else { e });
            let _ = tx.send(Msg::Located { session, typed, result });
        });
    }

    fn remove_entry(&mut self, alias: &str, dir: String, name: String) {
        let Some(s) = self.sessions.get(alias) else { return };
        let Some(sftp) = s.files.sftp.clone() else {
            return self.toast("The file browser isn't connected", Tone::Bad);
        };
        let (id, tx) = (s.id, self.tx.clone());
        self.toast(format!("Deleting {name}…"), Tone::Info);
        tokio::spawn(async move {
            let result = remote::remove(&sftp, &remote::join(&dir, &name))
                .await
                .map(|n| if n > 1 { format!("Deleted {name} ({n} items)") } else { format!("Deleted {name}") });
            let _ = tx.send(Msg::FileOp { session: id, dir, select: None, result });
        });
    }

    // ------------------------------------------------------------ forwards

    fn open_forwards(&mut self) {
        let Some(h) = self.current_host() else { return };
        let alias = h.alias.clone();
        match self.sessions.get(&alias) {
            Some(s) if s.state == State::Connected => {
                let input = s.forwards.is_empty().then(Input::default);
                self.popup = Some(Popup::Forwards(Forwards { alias, selected: 0, input, error: None }));
            }
            _ => self.toast(format!("Connect to {alias} first (enter), then press f"), Tone::Info),
        }
    }

    /// Open a URL in the default browser of the computer drawer runs on.
    fn open_url(&mut self, url: &str) {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        let spawned = std::process::Command::new(opener)
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                self.toast(format!("Opening {url}"), Tone::Info);
            }
            Err(_) => self.toast(format!("Couldn't run {opener}; open {url} yourself"), Tone::Bad),
        }
    }

    fn request_forward(&mut self, alias: &str, fwd: Forward, cancel: bool) {
        let Some(s) = self.sessions.get(alias) else { return };
        if s.state != State::Connected {
            return self.toast(format!("{alias} isn't connected"), Tone::Bad);
        }
        let (id, path, tx, dest) = (s.id, s.control_path.clone(), self.tx.clone(), s.dest.clone());
        tokio::spawn(async move {
            let result = remote::forward(&dest, &path, &fwd, cancel).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Forward { session: id, fwd, cancel, result });
        });
    }

    fn on_popup_key(&mut self, k: KeyEvent) {
        let Some(popup) = self.popup.take() else { return };
        let yes = matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter);
        let no = matches!(k.code, KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q'));
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match popup {
            Popup::Download(ask) => {
                if yes {
                    self.start_download(ask);
                } else if !no {
                    self.popup = Some(Popup::Download(ask));
                }
            }
            Popup::Transfer(id) => match k.code {
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    if let Some(t) = self.transfers.iter().find(|t| t.id == id) {
                        t.cancel.store(true, Ordering::Relaxed);
                    }
                }
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('h') => {}
                // More than one running: t goes through them.
                KeyCode::Char('t') => {
                    let i = self.transfers.iter().position(|t| t.id == id).map_or(0, |i| i + 1);
                    let next = self.transfers.get(i).or(self.transfers.first());
                    self.popup = next.map(|t| Popup::Transfer(t.id));
                }
                _ => self.popup = Some(Popup::Transfer(id)),
            },
            Popup::Help(scroll) => match k.code {
                KeyCode::Char('w') => {
                    self.onboarding =
                        Some(Onboarding { step: 0, setup: onboarding::Setup::detect(self.downloads_dir.clone()) });
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.popup = Some(Popup::Help(Cell::new(scroll.get().saturating_add(1))))
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.popup = Some(Popup::Help(Cell::new(scroll.get().saturating_sub(1))))
                }
                _ => {}
            },
            Popup::Preview(mut p) => {
                let page = p.page.get().max(1) as isize;
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('p') | KeyCode::Enter => return,
                    KeyCode::Down | KeyCode::Char('j') => p.scroll_by(1),
                    KeyCode::Up | KeyCode::Char('k') => p.scroll_by(-1),
                    KeyCode::PageDown | KeyCode::Char(' ') | KeyCode::Char('f') => p.scroll_by(page - 1),
                    KeyCode::PageUp | KeyCode::Char('b') => p.scroll_by(1 - page),
                    KeyCode::Right | KeyCode::Char('l') => {
                        p.shift = (p.shift + 8).min(p.widest.saturating_sub(p.cols.get()))
                    }
                    KeyCode::Left | KeyCode::Char('h') => p.shift = p.shift.saturating_sub(8),
                    KeyCode::Home | KeyCode::Char('g') => (p.scroll, p.shift) = (0, 0),
                    KeyCode::End | KeyCode::Char('G') => p.scroll = p.max_scroll(),
                    KeyCode::Char('d') => {
                        return self.ask_download(p.alias.clone(), p.path.clone(), &p.name, p.size, false);
                    }
                    KeyCode::Char('y') => {
                        clipboard::copy(&p.path);
                        self.toast(
                            format!("Copied {}", p.path.chars().filter(|c| !c.is_control()).collect::<String>()),
                            Tone::Good,
                        );
                    }
                    _ => {}
                }
                self.popup = Some(Popup::Preview(p));
            }
            Popup::Name(mut p) => {
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter if p.op == NameOp::GoTo => {
                        if !p.input.as_str().trim().is_empty() {
                            return self.go_to(p);
                        }
                        p.error = Some("Type a path".into());
                    }
                    KeyCode::Enter if p.op == NameOp::Login => match login_name(p.input.as_str()) {
                        Ok(user) => return self.log_in(&p.alias, user.to_string()),
                        Err(e) => p.error = Some(e.into()),
                    },
                    KeyCode::Enter => match remote::check_name(p.input.as_str()) {
                        Ok(name) if p.op == NameOp::Rename(name.to_string()) => return,
                        Ok(name) => {
                            let name = name.to_string();
                            return self.file_op(&p.alias, p.dir, p.op, name);
                        }
                        Err(e) => p.error = Some(e.into()),
                    },
                    _ => {
                        let max = match p.op {
                            NameOp::GoTo => 4096,
                            NameOp::Login => 32,
                            _ => 255,
                        };
                        if p.input.key(k, max) {
                            p.error = None;
                        }
                    }
                }
                self.popup = Some(Popup::Name(p));
            }
            Popup::ConfirmRemove { alias, dir, name, is_dir } => {
                // Destructive: only a literal y confirms, never Enter.
                if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    self.remove_entry(&alias, dir, name);
                } else if !no {
                    self.popup = Some(Popup::ConfirmRemove { alias, dir, name, is_dir });
                }
            }
            Popup::Forwards(mut p) => {
                let list: Vec<Forward> = self.sessions.get(&p.alias).map(|s| s.forwards.clone()).unwrap_or_default();
                if let Some(input) = &mut p.input {
                    match k.code {
                        KeyCode::Esc if list.is_empty() => return,
                        KeyCode::Esc => {
                            p.input = None;
                            p.error = None;
                        }
                        KeyCode::Enter => match Forward::parse(input.as_str()) {
                            Ok(fwd) if list.iter().any(|f| f.port() == fwd.port()) => {
                                p.error = Some(format!("localhost:{} is already forwarded", fwd.port()));
                            }
                            Ok(fwd) => {
                                let alias = p.alias.clone();
                                p.input = None;
                                p.error = None;
                                p.selected = list.len();
                                self.popup = Some(Popup::Forwards(p));
                                return self.request_forward(&alias, fwd, false);
                            }
                            Err(e) => p.error = Some(e),
                        },
                        _ => {
                            if input.key(k, 128) {
                                p.error = None;
                            }
                        }
                    }
                } else {
                    let sel = list.get(p.selected).cloned();
                    match k.code {
                        KeyCode::Esc | KeyCode::Char('q') => return,
                        KeyCode::Up | KeyCode::Char('k') => p.selected = p.selected.saturating_sub(1),
                        KeyCode::Down | KeyCode::Char('j') => {
                            p.selected = (p.selected + 1).min(list.len().saturating_sub(1))
                        }
                        KeyCode::Char('n') | KeyCode::Char('a') => {
                            p.input = Some(Input::default());
                            p.error = None;
                        }
                        KeyCode::Char('x') | KeyCode::Char('D') | KeyCode::Delete => {
                            if let Some(fwd) = sel {
                                let alias = p.alias.clone();
                                self.popup = Some(Popup::Forwards(p));
                                return self.request_forward(&alias, fwd, true);
                            }
                        }
                        KeyCode::Char('o') | KeyCode::Enter => match sel {
                            Some(Forward::Local { port, .. }) => self.open_url(&format!("http://localhost:{port}")),
                            Some(Forward::Socks { .. }) => {
                                self.toast("Point your browser's SOCKS proxy setting at it", Tone::Info)
                            }
                            None => {}
                        },
                        _ => {}
                    }
                }
                self.popup = Some(Popup::Forwards(p));
            }
            Popup::ConfirmQuit(n) => {
                if yes {
                    self.quit = true;
                } else if !no {
                    self.popup = Some(Popup::ConfirmQuit(n));
                }
            }
            Popup::ConfirmClose(alias) => {
                if yes {
                    self.close_session(&alias);
                } else if !no {
                    self.popup = Some(Popup::ConfirmClose(alias));
                }
            }
            Popup::ConfirmDelete { alias, file } => {
                // Destructive: only a literal y confirms, never Enter.
                if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    self.delete_host(&alias, &file);
                } else if !no {
                    self.popup = Some(Popup::ConfirmDelete { alias, file });
                }
            }
            Popup::CopyKey { alias, key_path, key } => {
                if yes {
                    self.copy_key(alias, key);
                } else if !no {
                    self.popup = Some(Popup::CopyKey { alias, key_path, key });
                }
            }
            Popup::HostForm(mut f) => {
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Char('s') if ctrl => return self.save_form(f),
                    KeyCode::Enter if f.focus == FORM_LABELS.len() - 1 => return self.save_form(f),
                    KeyCode::Enter | KeyCode::Tab | KeyCode::Down => f.focus = (f.focus + 1) % FORM_LABELS.len(),
                    KeyCode::BackTab | KeyCode::Up => f.focus = (f.focus + FORM_LABELS.len() - 1) % FORM_LABELS.len(),
                    _ => {
                        f.fields[f.focus].key(k, 1024);
                    }
                }
                f.error = None;
                self.popup = Some(Popup::HostForm(f));
            }
            Popup::Upload(mut p) => {
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => return self.start_upload(p),
                    KeyCode::Tab => {
                        // Completion works on what's before the cursor.
                        let (completed, sugg) = complete(p.input.split().0);
                        p.input.set_before(&completed);
                        p.suggestions = sugg;
                    }
                    _ => {
                        p.input.key(k, 4096);
                        p.suggestions = complete(p.input.as_str()).1;
                    }
                }
                p.error = None;
                self.popup = Some(Popup::Upload(p));
            }
        }
    }

    fn new_transfer(
        &mut self,
        alias: String,
        remote_path: String,
        name: String,
        upload: bool,
        is_dir: bool,
        total: u64,
    ) -> (u64, Arc<AtomicBool>) {
        let id = self.id();
        let cancel = Arc::new(AtomicBool::new(false));
        self.transfers.push(Transfer {
            id,
            alias,
            remote_path,
            file: name.clone(),
            name,
            upload,
            is_dir,
            total,
            done: 0,
            started: Instant::now(),
            cancel: Arc::clone(&cancel),
            stamped: Local::now().date_naive(),
        });
        self.popup = Some(Popup::Transfer(id));
        (id, cancel)
    }

    fn start_download(&mut self, ask: DownloadAsk) {
        let Some(sftp) = self.sessions.get(&ask.alias).and_then(|s| s.files.sftp.clone()) else {
            return self.toast("Connection closed before the download started", Tone::Bad);
        };
        let size = if ask.is_dir { 0 } else { ask.size };
        let (id, cancel) =
            self.new_transfer(ask.alias, ask.remote_path.clone(), ask.name.clone(), false, ask.is_dir, size);
        let tx = self.tx.clone();
        tokio::spawn(transfer::download(
            sftp,
            ask.remote_path,
            ask.is_dir,
            self.downloads_dir.clone(),
            ask.name,
            id,
            cancel,
            move |progress| {
                let _ = tx.send(Msg::Transfer { id, progress });
            },
        ));
    }

    fn start_upload(&mut self, mut p: PathInput) {
        let path = expand_local(p.input.as_str());
        let md = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => {
                p.error = Some("Nothing at that path".into());
                self.popup = Some(Popup::Upload(p));
                return;
            }
        };
        if !(md.is_file() || md.is_dir()) {
            p.error = Some("Pick a regular file or a folder".into());
            self.popup = Some(Popup::Upload(p));
            return;
        }
        let Some(sftp) = self.sessions.get(&p.alias).and_then(|s| s.files.sftp.clone()) else {
            return self.toast("Connection closed before the upload started", Tone::Bad);
        };
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let total = if md.is_file() { md.len() } else { 0 };
        let (id, cancel) = self.new_transfer(p.alias, p.remote_dir.clone(), name, true, md.is_dir(), total);
        let tx = self.tx.clone();
        tokio::spawn(transfer::upload(sftp, path, p.remote_dir, id, cancel, move |progress| {
            let _ = tx.send(Msg::Transfer { id, progress });
        }));
    }
}

// --------------------------------------------------------- path completion

fn expand_local(input: &str) -> PathBuf {
    let t = input.trim();
    if t == "~" {
        return dirs::home_dir().unwrap_or_default();
    }
    if let Some(rest) = t.strip_prefix("~/").or_else(|| t.strip_prefix("~\\").filter(|_| cfg!(windows))) {
        // `~//x` is still in the home folder; joining "/x" would leave it.
        return dirs::home_dir().unwrap_or_default().join(rest.trim_start_matches('/'));
    }
    PathBuf::from(t)
}

/// Shell-style completion for a local path. Returns the completed input and
/// up to 8 candidate names in the directory being typed into.
pub fn complete(input: &str) -> (String, Vec<String>) {
    // Windows takes either slash.
    let sep = if cfg!(windows) { input.rfind(['/', '\\']) } else { input.rfind('/') };
    let (dir_part, prefix) = match sep {
        Some(i) => (&input[..=i], &input[i + 1..]),
        None => ("", input),
    };
    let dir = expand_local(if dir_part.is_empty() { "." } else { dir_part });
    let Ok(rd) = std::fs::read_dir(&dir) else { return (input.to_string(), Vec::new()) };
    let mut names: Vec<(String, bool)> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().into_string().ok()?;
            if !n.starts_with(prefix) || (n.starts_with('.') && !prefix.starts_with('.')) {
                return None;
            }
            let is_dir = e.path().is_dir();
            Some((n, is_dir))
        })
        .collect();
    names.sort();
    let shown: Vec<String> = names.iter().take(8).map(|(n, d)| if *d { format!("{n}/") } else { n.clone() }).collect();
    let completed = match names.as_slice() {
        [] => input.to_string(),
        [(n, d)] => format!("{dir_part}{n}{}", if *d { "/" } else { "" }),
        many => {
            let first = &many[0].0;
            let mut common = first.len();
            for (n, _) in &many[1..] {
                common = common
                    .min(first.chars().zip(n.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum());
            }
            format!("{dir_part}{}", &first[..common])
        }
    };
    (completed, shown)
}

// -------------------------------------------------------------------- loop

pub async fn run(terminal: &mut DefaultTerminal, welcome: bool) -> anyhow::Result<()> {
    let (tx, mut rx) = unbounded_channel();
    let mut app = App::new(tx, welcome);
    app.load_hosts();
    app.poll_tailnet();
    let result = event_loop(terminal, &mut app, &mut rx).await;
    app.shutdown(&mut rx).await;
    result
}

async fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    rx: &mut UnboundedReceiver<Msg>,
) -> anyhow::Result<()> {
    let stop = told_to_stop();
    tokio::pin!(stop);
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let frame = Duration::from_millis(16);
    let mut last_draw = Instant::now() - frame;
    let mut dirty = true;

    loop {
        if dirty && last_draw.elapsed() >= frame {
            terminal.draw(|f| {
                app.apply_area(f.area());
                ui::draw(f, app);
            })?;
            last_draw = Instant::now();
            dirty = false;
        }
        if app.quit {
            return Ok(());
        }
        let next_frame = tokio::time::Instant::from_std(last_draw + frame);
        tokio::select! {
            ev = events.next() => match ev {
                Some(Ok(ev)) => { if app.on_event(ev) { dirty = true; } }
                Some(Err(e)) => return Err(e.into()),
                None => return Ok(()),
            },
            _ = &mut stop => return Ok(()),
            Some(msg) = rx.recv() => {
                app.on_msg(msg);
                while let Ok(m) = rx.try_recv() { app.on_msg(m); }
                dirty = true;
            }
            _ = tick.tick() => { if app.on_tick() { dirty = true; } }
            _ = tokio::time::sleep_until(next_frame), if dirty => {}
        }
    }
}

/// Waits until the terminal window closes, or something asks drawer to end.
async fn told_to_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut closed), Ok(mut end)) = (signal(SignalKind::hangup()), signal(SignalKind::terminate())) {
            tokio::select! {
                _ = closed.recv() => {}
                _ = end.recv() => {}
            }
            return;
        }
    }
    #[cfg(windows)]
    if let Ok(mut closed) = tokio::signal::windows::ctrl_close() {
        closed.recv().await;
        return;
    }
    std::future::pending().await
}

/// A user name ssh will take as one: what the config editor allows too.
fn login_name(s: &str) -> Result<&str, &'static str> {
    let s = s.trim();
    if s.is_empty() {
        return Err("Type the user name");
    }
    if s.len() > 32 || s.starts_with('-') || !s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err("Letters, digits, . _ and - only");
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_text_and_binary() {
        assert_eq!(preview_lines(b"a\tb\r\nline 2\x1b[31m\n").unwrap(), vec!["a   b", "line 2·[31m"]);
        assert_eq!(preview_lines("héllo".as_bytes()).unwrap(), vec!["héllo"]);
        assert!(preview_lines(b"\x7fELF\x02\x01\x00\x00").is_none());
        assert!(preview_lines(b"").unwrap().is_empty());
    }

    fn device(name: &str, online: bool, mine: bool) -> tailscale::Device {
        tailscale::Device {
            name: name.into(),
            dns_name: format!("{name}.tail1234.ts.net"),
            ips: vec!["100.64.0.9".parse().unwrap()],
            online,
            mine,
            ..Default::default()
        }
    }

    fn listed(app: &App) -> Vec<&str> {
        app.visible_hosts().into_iter().map(|i| app.hosts[i].alias.as_str()).collect()
    }

    fn tailnet_app() -> App {
        let mut app = App::new(unbounded_channel().0, false);
        app.config = vec![Host { hostname: Some("192.168.1.2".into()), source: Some("/c".into()), ..Host::new("nas") }];
        app.hosts_loaded = true;
        app.on_msg(Msg::Tailnet(Some(tailscale::Status::On(tailscale::Tailnet {
            name: "tail1234.ts.net".into(),
            dns: true,
            devices: vec![
                device("attic-pi", false, true),
                device("media", true, true),
                device("pi", true, true),
                device("sams-laptop", true, false),
            ],
        }))));
        app
    }

    #[test]
    fn tailnet_machines_list_themselves() {
        let mut app = tailnet_app();
        assert_eq!(listed(&app), ["nas", "media", "pi"]);
        assert_eq!(app.hidden_hosts(), 2);
        app.on_key(KeyCode::Char('.').into());
        assert_eq!(listed(&app), ["nas", "media", "pi", "sams-laptop", "attic-pi"]);
        app.on_key(KeyCode::Char('.').into());

        // The machine you're on stays selected when others come and go.
        app.on_key(KeyCode::Char('G').into());
        assert_eq!(app.current_host().unwrap().alias, "pi");
        app.on_msg(Msg::Tailnet(None));
        assert_eq!(listed(&app).len(), 3, "no answer changes nothing");
        app.on_msg(Msg::Tailnet(Some(tailscale::Status::On(tailscale::Tailnet {
            dns: true,
            devices: vec![device("attic-pi", true, true), device("pi", true, true)],
            ..Default::default()
        }))));
        assert_eq!((listed(&app), app.selected), (vec!["nas", "attic-pi", "pi"], 2));
        app.on_msg(Msg::Tailnet(Some(tailscale::Status::Off("off"))));
        assert_eq!(listed(&app), ["nas"]);
        assert_eq!(app.current_host().unwrap().alias, "nas");
    }

    #[test]
    fn search_finds_hidden_machines_and_picks_the_best() {
        let mut app = tailnet_app();
        let mut press = |keys: &str| {
            for c in keys.chars() {
                app.on_key(KeyCode::Char(c).into());
            }
            (listed(&app).join(" "), app.current_host().map(|h| h.alias.clone()).unwrap_or_default())
        };
        // `pi` is in both names; the exact one wins.
        assert_eq!(press("/pi"), ("pi attic-pi".into(), "pi".into()));
        app.on_key(KeyCode::Esc.into());
        for c in "/attic".chars() {
            app.on_key(KeyCode::Char(c).into());
        }
        assert_eq!(app.current_host().unwrap().alias, "attic-pi");
        // Leaving the search tucks it away again and lands next to it.
        app.on_key(KeyCode::Esc.into());
        assert_eq!(listed(&app), ["nas", "media", "pi"]);
        assert!(app.current_host().is_some());
    }

    #[test]
    fn saving_a_tailnet_machine_fills_the_form() {
        let mut app = tailnet_app();
        app.on_msg(Msg::DeviceResolved(Host {
            user: Some("someone-else".into()),
            port: Some(2222),
            ..Host::new("pi.tail1234.ts.net")
        }));
        app.on_key(KeyCode::Char('G').into());
        app.on_key(KeyCode::Char('e').into());
        let Some(Popup::HostForm(f)) = &app.popup else { panic!("no form") };
        let fields: Vec<_> = f.fields.iter().map(|f| f.as_str()).collect();
        assert_eq!(fields, ["pi", "pi.tail1234.ts.net", "someone-else", "2222", ""]);
        assert_eq!((f.focus, f.tailnet.as_deref()), (2, Some("pi")));
        assert!(f.spec().validated().is_ok());
    }

    #[test]
    fn a_tailnet_machine_asks_which_account_first() {
        let mut app = tailnet_app();
        app.socket_dir = Err("no ssh in tests".into());
        // ssh falls back to this computer's user name, so that says nothing.
        app.on_msg(Msg::DeviceResolved(Host { user: hosts::local_user(), ..Host::new("pi.tail1234.ts.net") }));
        app.on_key(KeyCode::Char('G').into());
        assert_eq!(
            app.current_host().map(|h| (h.alias.as_str(), h.address())),
            Some(("pi", "pi.tail1234.ts.net".into()))
        );
        let login = |app: &App| match &app.popup {
            Some(Popup::Name(p)) if p.op == NameOp::Login => {
                Some((p.dir.clone(), p.input.as_str().to_string(), p.error.clone()))
            }
            _ => None,
        };
        app.on_key(KeyCode::Enter.into());
        assert_eq!(login(&app), Some(("pi.tail1234.ts.net".into(), String::new(), None)));
        app.on_key(KeyCode::Enter.into());
        assert_eq!(login(&app).and_then(|l| l.2).as_deref(), Some("Type the user name"));
        for c in "admin".chars() {
            app.on_key(KeyCode::Char(c).into());
        }
        app.on_key(KeyCode::Enter.into());
        assert!(app.popup.is_none());
        // From now on it's shown, used without asking, and offered for saving.
        assert_eq!(app.current_host().unwrap().address(), "admin@pi.tail1234.ts.net");
        app.on_key(KeyCode::Enter.into());
        assert!(app.popup.is_none());
        app.focus = Focus::Machines;
        app.on_key(KeyCode::Char('e').into());
        let Some(Popup::HostForm(f)) = &app.popup else { panic!("no form") };
        assert_eq!(f.fields[2].as_str(), "admin");
    }

    #[test]
    fn a_user_name_from_the_config_is_used_as_it_is() {
        let mut app = tailnet_app();
        app.on_msg(Msg::DeviceResolved(Host { user: Some("pi-admin".into()), ..Host::new("pi.tail1234.ts.net") }));
        app.socket_dir = Err("no ssh in tests".into());
        app.on_key(KeyCode::Char('G').into());
        app.on_key(KeyCode::Enter.into());
        assert!(app.popup.is_none());
    }

    #[test]
    fn login_names_are_checked() {
        assert_eq!(login_name(" admin "), Ok("admin"));
        assert_eq!(login_name("first.last-2_x"), Ok("first.last-2_x"));
        for bad in ["", "  ", "-oProxyCommand=x", "a b", "root@evil", "ä", &"a".repeat(33)] {
            assert!(login_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn home_paths_stay_in_the_home_folder() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_local("~"), home);
        assert_eq!(expand_local("~/a.txt"), home.join("a.txt"));
        assert_eq!(expand_local("~//a.txt"), home.join("a.txt"));
        assert_eq!(expand_local("/etc/hosts"), PathBuf::from("/etc/hosts"));
    }

    #[test]
    fn completes_paths() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().display().to_string();
        std::fs::create_dir(t.path().join("photos")).unwrap();
        std::fs::write(t.path().join("report-a.pdf"), "").unwrap();
        std::fs::write(t.path().join("report-b.pdf"), "").unwrap();
        std::fs::write(t.path().join(".hidden"), "").unwrap();
        assert_eq!(complete(&format!("{d}/ph")).0, format!("{d}/photos/"));
        let (c, s) = complete(&format!("{d}/rep"));
        assert_eq!(c, format!("{d}/report-"));
        assert_eq!(s, vec!["report-a.pdf", "report-b.pdf"]);
        assert!(!complete(&format!("{d}/")).1.contains(&".hidden".to_string()));
        assert!(complete(&format!("{d}/.h")).1.contains(&".hidden".to_string()));
    }
}

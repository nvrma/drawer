//! One live SSH session: the system `ssh` client in a PTY, acting as the
//! control master so the file browser can reuse its authenticated connection.
//!
//! Security model: OpenSSH does all host-key verification and authentication.
//! Fingerprint prompts and password prompts appear in the shell pane and go
//! straight from the keyboard to `ssh`; drawer never parses or stores them.

use std::cell::Cell;
use std::io::{Read, Write};
use std::num::NonZeroU16;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use russh_sftp::client::SftpSession;

use crate::answers::Answers;
use crate::input::Input;
use crate::remote::{Entry, Forward};

pub const SCROLLBACK: usize = 5000;

/// The terminal inside the shell pane.
pub type Emulator = vt100::Parser<Answers>;

fn cells(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

pub fn emulator(rows: u16, cols: u16) -> Emulator {
    vt100::Parser::new_with_callbacks(cells(rows), cells(cols), SCROLLBACK, Answers::default())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Waiting on host key / password / network.
    Connecting,
    Connected,
    /// The shell exited after a successful login.
    Ended(Option<u32>),
    /// ssh gave up before logging in (refused, bad password, host key mismatch).
    Failed(Option<u32>),
}

/// How the file list is ordered. Folders always come first.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Name,
    /// Newest first.
    Modified,
    /// Largest first.
    Size,
}

impl Sort {
    pub fn next(self) -> Self {
        match self {
            Sort::Name => Sort::Modified,
            Sort::Modified => Sort::Size,
            Sort::Size => Sort::Name,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Sort::Name => "name",
            Sort::Modified => "newest",
            Sort::Size => "largest",
        }
    }
}

#[derive(Default)]
pub struct Files {
    pub sftp: Option<Arc<SftpSession>>,
    pub home: String,
    pub cwd: String,
    pub entries: Vec<Entry>,
    pub selected: usize,
    /// First row on screen, kept between frames so the list only moves when
    /// the selection would leave it.
    pub scroll: Cell<usize>,
    pub show_hidden: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Remember the selected name per directory so `h` lands where you were.
    pub came_from: Option<String>,
    /// Name to select once the next listing arrives (after rename, new folder).
    pub pending_select: Option<String>,
    /// Narrow the list to names containing this (case-insensitive).
    pub filter: Input,
    /// Typing goes into `filter`.
    pub filtering: bool,
    pub sort: Sort,
}

impl Files {
    pub fn visible(&self) -> Vec<&Entry> {
        let q = self.filter.as_str().to_lowercase();
        self.entries
            .iter()
            .filter(|e| self.show_hidden || !e.name.starts_with('.'))
            .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
            .collect()
    }
    pub fn hidden_count(&self) -> usize {
        if self.show_hidden { 0 } else { self.entries.iter().filter(|e| e.name.starts_with('.')).count() }
    }
    pub fn current(&self) -> Option<Entry> {
        self.visible().get(self.selected).map(|e| (*e).clone())
    }

    /// Re-order `entries` for the current sort, folders first.
    pub fn resort(&mut self) {
        let by_name =
            |a: &Entry, b: &Entry| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.name.cmp(&b.name));
        let sort = self.sort;
        self.entries.sort_by(|a, b| {
            b.kind.is_dir().cmp(&a.kind.is_dir()).then_with(|| match sort {
                Sort::Name => by_name(a, b),
                Sort::Modified => b.mtime.cmp(&a.mtime).then_with(|| by_name(a, b)),
                Sort::Size => b.size.cmp(&a.size).then_with(|| by_name(a, b)),
            })
        });
    }

    /// Select the entry called `name` if it is visible, else keep the index in range.
    pub fn select_name(&mut self, name: Option<&str>) {
        let vis = self.visible();
        self.selected = name
            .and_then(|n| vis.iter().position(|e| e.name == n))
            .unwrap_or(self.selected)
            .min(vis.len().saturating_sub(1));
    }
}

pub struct Session {
    pub id: u64,
    pub alias: String,
    /// What `ssh` was told to connect to: the alias, or a tailnet name.
    pub dest: String,
    pub started: Instant,
    pub parser: Arc<Mutex<Emulator>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    pub control_path: PathBuf,
    /// When the shell last printed anything.
    quiet_since: Arc<Mutex<Instant>>,
    pub state: State,
    pub size: (u16, u16),
    pub files: Files,
    pub sftp_starting: bool,
    /// Port forwards added through this session's control connection.
    pub forwards: Vec<Forward>,
}

/// Whether sessions share one connection through an OpenSSH control socket.
/// Windows' OpenSSH can't multiplex, so there the file browser, key copy and
/// port forwards each open a connection of their own, which needs a key.
pub const SHARED: bool = cfg!(unix);

/// Windows has no control sockets; this is only a name to tell sessions apart.
#[cfg(not(unix))]
pub fn runtime_dir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("drawer");
    std::fs::create_dir_all(&dir).context("cannot create drawer's temp folder")?;
    Ok(dir)
}

/// Private directory for control sockets: $XDG_RUNTIME_DIR/drawer, or
/// /tmp/drawer-<uid>. Refuses to use a directory that is a symlink, not ours,
/// or readable by anyone else.
#[cfg(unix)]
pub fn runtime_dir() -> Result<PathBuf> {
    let uid = unsafe { libc::getuid() };
    let dir = match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(base) if base.is_dir() => base.join("drawer"),
        _ => std::env::temp_dir().join(format!("drawer-{uid}")),
    };
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).context("cannot create socket directory"),
    }
    let md = std::fs::symlink_metadata(&dir)?;
    if !md.is_dir() || md.uid() != uid {
        anyhow::bail!("{} is not a directory owned by you", dir.display());
    }
    if md.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

impl Session {
    pub fn spawn(
        id: u64,
        alias: &str,
        dest: &str,
        rows: u16,
        cols: u16,
        socket_dir: &Path,
        on_output: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let rows = rows.max(2);
        let cols = cols.max(10);
        let control_path = socket_dir.join(format!("{}-{id}.sock", std::process::id()));
        let _ = std::fs::remove_file(&control_path);

        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .context("cannot open a pseudo-terminal")?;

        let mut cmd = CommandBuilder::new("ssh");
        cmd.args(crate::hosts::base_args());
        if SHARED {
            cmd.args(["-o", "ControlMaster=yes", "-o"]);
            cmd.arg(format!("ControlPath={}", control_path.display()));
            cmd.args(["-o", "ControlPersist=no"]);
        }
        cmd.args(["--", dest]);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        if let Some(home) = dirs::home_dir() {
            cmd.cwd(home);
        }
        let child = pair.slave.spawn_command(cmd).context("cannot start ssh (is OpenSSH installed?)")?;
        drop(pair.slave);

        let parser = Arc::new(Mutex::new(emulator(rows, cols)));
        let mut reader = pair.master.try_clone_reader()?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        let p = Arc::clone(&parser);
        let w = Arc::clone(&writer);
        let quiet_since = Arc::new(Mutex::new(Instant::now()));
        let q = Arc::clone(&quiet_since);
        std::thread::Builder::new().name(format!("pty-{id}")).spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut replies = Vec::new();
                        if let Ok(mut parser) = p.lock() {
                            parser.process(&buf[..n]);
                            replies = parser.callbacks_mut().take();
                        }
                        // Sent once the parser is free again, so a slow
                        // connection can't hold up drawing.
                        if !replies.is_empty()
                            && let Ok(mut w) = w.lock()
                        {
                            let _ = w.write_all(&replies).and_then(|_| w.flush());
                        }
                        if let Ok(mut t) = q.lock() {
                            *t = Instant::now();
                        }
                        on_output();
                    }
                }
            }
            on_output();
        })?;

        Ok(Self {
            id,
            alias: alias.to_string(),
            dest: dest.to_string(),
            started: Instant::now(),
            parser,
            writer,
            master: pair.master,
            child,
            control_path,
            quiet_since,
            state: State::Connecting,
            size: (rows, cols),
            files: Files::default(),
            sftp_starting: false,
            forwards: Vec::new(),
        })
    }

    pub fn is_live(&self) -> bool {
        matches!(self.state, State::Connecting | State::Connected)
    }

    /// ssh gave up because the machine turned the login down: a wrong user
    /// name or password, or a key it doesn't take.
    pub fn refused(&self) -> bool {
        matches!(self.state, State::Failed(_))
            && self.parser.lock().is_ok_and(|p| p.screen().contents().contains("Permission denied"))
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if !self.is_live() {
            return;
        }
        if self.scrollback() != 0 {
            self.set_scroll(0);
        }
        if let Ok(mut w) = self.writer.lock() {
            let _ = w.write_all(bytes).and_then(|_| w.flush());
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(2), cols.max(10));
        if (rows, cols) == self.size {
            return;
        }
        self.size = (rows, cols);
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
        if let Ok(mut p) = self.parser.lock() {
            p.set_size(cells(rows), cells(cols));
        }
    }

    /// How many lines the view is scrolled back (0 = live). Read from the
    /// emulator each time: new output while scrolled back moves the offset so
    /// the text you're reading stays put.
    pub fn scrollback(&self) -> usize {
        self.parser.lock().map(|p| p.screen().scrollback()).unwrap_or(0)
    }

    pub fn set_scroll(&mut self, lines: usize) {
        if let Ok(mut p) = self.parser.lock() {
            p.screen_mut().set_scrollback(lines);
        }
    }

    /// Scroll back (positive) or toward live (negative), clamped.
    pub fn scroll_by(&mut self, delta: isize) {
        let cur = self.scrollback();
        self.set_scroll(cur.saturating_add_signed(delta));
    }

    /// Nothing has been printed yet.
    pub fn is_blank(&self) -> bool {
        self.parser.lock().map(|p| p.screen().contents().trim().is_empty()).unwrap_or(false)
    }

    pub fn half_page(&self) -> isize {
        (self.size.0 / 2).max(1) as isize
    }

    /// A full-screen program (vim, htop, less) is showing.
    pub fn alternate_screen(&self) -> bool {
        self.parser.lock().map(|p| p.screen().alternate_screen()).unwrap_or(false)
    }

    /// The mouse mode and encoding the remote program asked for.
    pub fn mouse_mode(&self) -> (vt100::MouseProtocolMode, vt100::MouseProtocolEncoding) {
        self.parser
            .lock()
            .map(|p| (p.screen().mouse_protocol_mode(), p.screen().mouse_protocol_encoding()))
            .unwrap_or_default()
    }

    pub fn app_cursor(&self) -> bool {
        self.parser.lock().map(|p| p.screen().application_cursor()).unwrap_or(false)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser.lock().map(|p| p.screen().bracketed_paste()).unwrap_or(false)
    }

    /// Advance the state machine. Returns true if anything changed.
    pub fn poll(&mut self) -> bool {
        if !self.is_live() {
            return false;
        }
        if let Ok(Some(status)) = self.child.try_wait() {
            let code = Some(status.exit_code());
            self.state = if self.state == State::Connected { State::Ended(code) } else { State::Failed(code) };
            self.files.sftp = None;
            // Forwards live in the master process, so they ended with it.
            self.forwards.clear();
            return true;
        }
        // OpenSSH only opens the control socket after authentication succeeds.
        let in_now = if SHARED { self.control_path.exists() } else { self.looks_logged_in() };
        if self.state == State::Connecting && in_now {
            self.state = State::Connected;
            return true;
        }
        false
    }

    /// Without a control socket (Windows), the login is done once the machine
    /// has printed something that isn't one of ssh's own questions, and then
    /// gone quiet for a moment.
    fn looks_logged_in(&self) -> bool {
        let quiet = self.quiet_since.lock().map(|t| t.elapsed().as_millis() >= 700).unwrap_or(false);
        let text = self.parser.lock().map(|p| p.screen().contents()).unwrap_or_default();
        quiet && signed_in(&text)
    }
}

/// Whether a screen that ssh has been writing to shows a logged-in machine
/// rather than a question from ssh, or nothing yet.
pub fn signed_in(screen: &str) -> bool {
    let Some(last) = screen.lines().rev().map(str::trim).find(|l| !l.is_empty()) else { return false };
    let last = last.to_lowercase();
    let asking = ["password", "passphrase", "(yes/no", "fingerprint", "verification code", "one-time", "pin for"];
    let failing = ["permission denied", "connection refused", "timed out", "could not resolve", "connection closed"];
    !asking.iter().chain(failing.iter()).any(|w| last.contains(w)) && !last.starts_with("warning: permanently added")
}

impl Session {
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.try_wait();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
        if !SHARED {
            crate::remote::end_forwards(&self.control_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_told_from_ssh_asking() {
        assert!(!signed_in(""));
        assert!(!signed_in("nv@box's password: "));
        assert!(!signed_in("Are you sure you want to continue connecting (yes/no/[fingerprint])? "));
        assert!(!signed_in("Enter passphrase for key 'C:\\Users\\nv/.ssh/id_ed25519': "));
        assert!(!signed_in("nv@box: Permission denied (publickey,password)."));
        assert!(!signed_in("Warning: Permanently added 'box' (ED25519) to the list of known hosts.\n"));
        assert!(signed_in("Welcome to Ubuntu 24.04\n\nnv@box:~$ "));
        assert!(signed_in("Last login: Fri Dec 19\n[nv@box ~]# "));
    }

    /// The pane narrows while something prints: an emoji cut in half at the
    /// edge used to end the session, and the app's screen with it.
    #[test]
    fn narrowing_through_a_wide_character_is_fine() {
        let mut p = emulator(5, 12);
        p.process("0123456789🚀".as_bytes());
        p.set_size(cells(5), cells(11));
        p.process(b"\r0123456789abc");
        assert!(p.screen().contents().starts_with("0123456789abc"), "{:?}", p.screen().contents());
    }

    /// Lines pushed out by a shorter pane go to the scrollback, not away.
    #[test]
    fn a_shorter_pane_keeps_its_lines() {
        let mut p = emulator(10, 20);
        for i in 0..9 {
            p.process(format!("line {i}\r\n").as_bytes());
        }
        p.set_size(cells(4), cells(20));
        p.screen_mut().set_scrollback(usize::MAX);
        assert!(p.screen().contents().starts_with("line 0\n"), "{:?}", p.screen().contents());
    }

    use crate::remote::Kind;

    fn e(name: &str, kind: Kind, size: u64, mtime: i64) -> Entry {
        Entry { name: name.into(), kind, size, mtime: Some(mtime) }
    }

    #[test]
    fn sort_and_filter_keep_folders_first() {
        let mut f = Files {
            entries: vec![
                e("b.log", Kind::File, 10, 300),
                e("src", Kind::Dir, 0, 100),
                e("A.txt", Kind::File, 500, 200),
                e(".env", Kind::File, 1, 400),
            ],
            ..Default::default()
        };
        f.resort();
        let names = |f: &Files| f.visible().iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&f), ["src", "A.txt", "b.log"]);
        f.sort = Sort::Modified;
        f.resort();
        assert_eq!(names(&f), ["src", "b.log", "A.txt"]);
        f.sort = Sort::Size;
        f.resort();
        assert_eq!(names(&f), ["src", "A.txt", "b.log"]);
        f.filter = "LOG".into();
        assert_eq!(names(&f), ["b.log"]);
        f.filter.clear();
        f.show_hidden = true;
        assert_eq!(f.visible().len(), 4);
        f.selected = 3;
        f.select_name(Some("src"));
        assert_eq!(f.selected, 0);
        f.filter = "zzz".into();
        f.select_name(None);
        assert_eq!(f.selected, 0);
    }
}

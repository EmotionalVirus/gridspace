//! The Team tab: who is working on what across the team bus (team.rs reads
//! it). An overview per project (Claude chats, Codex jobs), a page per Codex
//! job (conversation, live steps, outputs) and a page per project (published
//! pages, every output).
//!
//! The bus is read off the UI thread: `team_poll` runs `team::load` (plus the
//! open job's events tail and thread) in `spawn_blocking`, and the result
//! comes back as `Msg::TeamLoaded`. A tick that finds a read still running is
//! skipped. While the Team view is closed the read is light: the snapshot
//! only (for questions and the badge), no thread, steps, outputs or thumbnails.

use crate::team::{self, Agent, Artifact, EventTail, Job, Media, Question, Snapshot, Step, StepKind, Who};
use crate::theme::{chrome, mix};
use crate::workspace::{prompt_line, Pane, Status};
use crate::{ago, dot, open_link, style, App, MainView, Msg};
use iced::widget::{button, column, container, image, mouse_area, row, scrollable, space, text, Column, Row};
use iced::{Alignment, Border, Color, Element, Font, Length, Task, Theme};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Finished jobs shown per project before "Show all".
const FINISHED_SHOWN: usize = 5;
/// Thumbnail width (px).
const THUMB_W: f32 = 160.0;
/// Width thumbnails are decoded at (twice `THUMB_W`, sharp when scaled).
const THUMB_DECODE_W: u32 = 320;
/// Tallest decoded thumbnail, so a very tall picture stays small too.
const THUMB_DECODE_H: u32 = 640;
/// Messages a job page shows, newest last; older ones stay in thread.md.
const MESSAGES_SHOWN: usize = 100;
/// Pictures a page shows as thumbnails, newest first; older ones (and every
/// video) are file chips.
const THUMBS_MAX: usize = 24;
/// New thumbnails decoded per read of the bus; the rest wait for the next
/// read, so a folder of big renders never holds up the job's live steps.
const THUMB_DECODES_PER_READ: usize = 8;

/// What the Team tab has read and where you are in it.
pub struct TeamState {
    pub dir: Option<PathBuf>,
    pub snap: Snapshot,
    /// The Codex job whose page is open.
    pub job: Option<String>,
    /// The project whose page is open (under an open job, Back returns here).
    pub project: Option<String>,
    /// The open job's thread.md and live steps (from the last read).
    pub thread: Vec<team::Message>,
    pub steps: Vec<Step>,
    /// Output files that exist (resolved paths), from the last read.
    pub exists: HashSet<PathBuf>,
    /// Pictures' thumbnails, decoded by the background read (never in view
    /// code, which runs on the UI thread). A picture without one is a chip.
    pub thumbs: HashMap<PathBuf, image::Handle>,
    /// Follows the open job's events.jsonl; replaced when the job or turn changes.
    tail: Arc<Mutex<Option<EventTail>>>,
    /// Decoded thumbnails kept between reads.
    thumb_cache: Arc<Mutex<ThumbCache>>,
    polling: bool,
    /// The running read is a full one (Team view open).
    polling_full: bool,
    /// A job or the Team view was opened while a read was running: read
    /// again when it ends.
    repoll: bool,
    /// The first read has come back.
    pub loaded: bool,
    /// Projects whose "Ended" chats are unfolded.
    ended_open: HashSet<String>,
    /// Projects showing every finished job.
    all_jobs: HashSet<String>,
    /// Question ids in the order they were toasted: a question toast's key is
    /// `question_key(index)` into this.
    pub question_ids: Vec<String>,
    /// Questions seen this run (toasted or not): each pops at most once.
    pub notified: HashSet<String>,
    /// Titles of the question toasts sent (for the dump).
    pub toast_titles: Vec<String>,
}

impl TeamState {
    pub fn new(dir: Option<PathBuf>, job: Option<String>) -> Self {
        TeamState {
            dir,
            snap: Snapshot::default(),
            job,
            project: None,
            thread: Vec::new(),
            steps: Vec::new(),
            exists: HashSet::new(),
            thumbs: HashMap::new(),
            tail: Arc::new(Mutex::new(None)),
            thumb_cache: Arc::default(),
            polling: false,
            polling_full: false,
            repoll: false,
            loaded: false,
            ended_open: HashSet::new(),
            all_jobs: HashSet::new(),
            question_ids: Vec::new(),
            notified: HashSet::new(),
            toast_titles: Vec::new(),
        }
    }

    /// A folder is set: show the tab and read the folder.
    pub fn enabled(&self) -> bool {
        self.dir.is_some()
    }
}

/// One background read of the bus.
#[derive(Debug, Clone, Default)]
pub struct TeamPoll {
    snap: Snapshot,
    /// The job the thread and steps belong to.
    job: Option<String>,
    thread: Vec<team::Message>,
    steps: Vec<Step>,
    exists: HashSet<PathBuf>,
    thumbs: HashMap<PathBuf, image::Handle>,
    /// Snapshot only (Team view closed): keep the shown thread, steps,
    /// outputs and thumbnails.
    light: bool,
    /// The read itself crashed: keep what is shown.
    failed: bool,
}

/// Thumbnails by file, kept between reads: a file is decoded again only
/// when its modified time or size changes. One that will not decode is kept
/// without a thumbnail (a chip) until it changes.
#[derive(Default)]
struct ThumbCache {
    entries: HashMap<PathBuf, ThumbEntry>,
}

struct ThumbEntry {
    stamp: (SystemTime, u64),
    handle: Option<image::Handle>,
}

impl ThumbCache {
    /// Thumbnails for `paths`: unchanged files from the cache, new or changed
    /// ones decoded (at most `budget`; a changed file over budget keeps its old
    /// thumbnail until the next call). Files not in `paths` are dropped.
    fn update(&mut self, paths: &[PathBuf], mut budget: usize) -> HashMap<PathBuf, image::Handle> {
        let mut keep: HashMap<PathBuf, ThumbEntry> = HashMap::new();
        for p in paths {
            if keep.contains_key(p) {
                continue;
            }
            let Some(stamp) = file_stamp(p) else { continue };
            let entry = match self.entries.remove(p) {
                Some(e) if e.stamp == stamp => e,
                old if budget == 0 => match old {
                    Some(e) => e,
                    None => continue,
                },
                _ => {
                    budget -= 1;
                    ThumbEntry { stamp, handle: decode_thumb(p) }
                }
            };
            keep.insert(p.clone(), entry);
        }
        self.entries = keep;
        self.entries.iter().filter_map(|(p, e)| Some((p.clone(), e.handle.clone()?))).collect()
    }
}

/// A file's modified time and size; None when it cannot be read.
fn file_stamp(p: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(p).ok()?;
    if !m.is_file() {
        return None;
    }
    Some((m.modified().ok()?, m.len()))
}

/// The size a `w` x `h` picture is decoded at: scaled down to fit
/// `THUMB_DECODE_W` x `THUMB_DECODE_H`, keeping its shape (smaller ones as
/// they are, never under 1 px).
fn thumb_size(w: u32, h: u32) -> (u32, u32) {
    let (w64, h64) = (u64::from(w), u64::from(h));
    let (bw, bh) = (u64::from(THUMB_DECODE_W), u64::from(THUMB_DECODE_H));
    if w64 <= bw && h64 <= bh {
        return (w, h);
    }
    // Scale by whichever side is further over its bound.
    if w64 * bh >= h64 * bw {
        (THUMB_DECODE_W, (h64 * bw / w64).max(1) as u32)
    } else {
        ((w64 * bh / h64).max(1) as u32, THUMB_DECODE_H)
    }
}

/// A picture scaled down by `thumb_size`, ready to draw. None when it does
/// not decode.
fn decode_thumb(p: &Path) -> Option<image::Handle> {
    let img = ::image::ImageReader::open(p).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let (tw, th) = thumb_size(w, h);
    let img = if (tw, th) != (w, h) { img.thumbnail_exact(tw, th) } else { img };
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Some(image::Handle::from_rgba(w, h, rgba.into_raw()))
}

/// The newest `THUMBS_MAX` existing pictures among these jobs' outputs.
fn newest_pictures(jobs: &[Job], exists: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    project_outputs(jobs)
        .into_iter()
        .filter(|(_, a)| a.media() == Media::Image)
        .map(|(j, a)| artifact_path(j, a))
        .filter(|p| exists.contains(p) && seen.insert(p.clone()))
        .take(THUMBS_MAX)
        .collect()
}

/// The pictures that get thumbnails: each project's newest, plus the open
/// job's newest (its page shows them even when the project has newer ones).
fn thumb_paths(snap: &Snapshot, job: Option<&str>, exists: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = snap.groups.iter().flat_map(|g| newest_pictures(&g.jobs, exists)).collect();
    if let Some(j) = job.and_then(|id| snap.job(id)) {
        v.extend(newest_pictures(std::slice::from_ref(j), exists));
    }
    v
}

#[derive(Debug, Clone)]
pub enum TeamMsg {
    OpenJob(String),
    OpenProject(String),
    Back,
    ToggleEnded(String),
    ToggleAllJobs(String),
    FocusPane(u64),
    OpenUrl(String),
    OpenFile(PathBuf),
    /// An open finished; the error, if it failed.
    Opened(Option<String>),
    /// A question in the Needs-you inbox (by id).
    OpenQuestion(String),
}

fn tm(m: TeamMsg) -> Msg {
    Msg::Team(m)
}

// ---------------------------------------------------------------- pure helpers

/// A Codex job's state as one chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    Running,
    Done,
    Blocked,
    Question,
    Failed,
    Died,
}

impl Chip {
    pub fn label(self) -> &'static str {
        match self {
            Chip::Running => "running",
            Chip::Done => "done",
            Chip::Blocked => "blocked",
            Chip::Question => "question",
            Chip::Failed => "failed",
            Chip::Died => "died",
        }
    }

    fn color(self) -> Color {
        let c = chrome();
        match self {
            Chip::Running => c.accent,
            Chip::Done => c.green,
            Chip::Blocked | Chip::Question | Chip::Failed => c.attention,
            Chip::Died => c.grey,
        }
    }
}

/// meta's `state` plus the report's STATUS line, as a chip.
pub fn job_chip(state: &str, status: Option<&str>) -> Chip {
    match state {
        "new" | "running" => Chip::Running,
        "failed" => Chip::Failed,
        "died" => Chip::Died,
        _ => match status {
            Some("blocked") => Chip::Blocked,
            Some("question") => Chip::Question,
            Some("error") => Chip::Failed,
            _ => Chip::Done,
        },
    }
}

/// "just now" / "5 min ago" / "3 h ago" / "2 d ago" from unix seconds; empty when unknown.
pub fn age(t: Option<i64>, now: i64) -> String {
    let Some(t) = t else { return String::new() };
    let s = (now - t).max(0);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=172_799 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86_400),
    }
}

/// The open pane a chat runs in: the pane showing its session; else, when it
/// reported from this gridspace (same pipe), the pane id it gave, as long as
/// that pane is open and has not reported another session. `panes` is
/// (pane id, session).
pub fn match_pane(agent: &Agent, panes: &[(u64, Option<&str>)], pipe: &str) -> Option<u64> {
    if let Some((id, _)) = panes.iter().find(|(_, s)| *s == Some(agent.session.as_str())) {
        return Some(*id);
    }
    let id = agent.pane?;
    let same_pipe = agent.gridspace_pipe.as_deref() == Some(pipe);
    (same_pipe && panes.iter().any(|(p, s)| *p == id && s.is_none())).then_some(id)
}

/// An agent is open in a pane with this status (it has started and not exited).
fn agent_open(s: Status) -> bool {
    matches!(s, Status::Ready | Status::Working | Status::NeedsYou | Status::Done)
}

/// A project's chats: those shown (with their pane, if open) in the given
/// order, and those that ended (no pane and not live).
pub fn sort_chats<'a>(
    agents: &'a [Agent],
    panes: &[(u64, Option<&str>)],
    pipe: &str,
    open_sessions: &HashSet<String>,
    now: i64,
) -> (Vec<(&'a Agent, Option<u64>)>, Vec<&'a Agent>) {
    let mut shown = Vec::new();
    let mut ended = Vec::new();
    for a in agents {
        match match_pane(a, panes, pipe) {
            Some(p) => shown.push((a, Some(p))),
            None if team::is_live(a, open_sessions, now) => shown.push((a, None)),
            None => ended.push(a),
        }
    }
    (shown, ended)
}

/// A project's jobs: running ones, the finished ones to show (newest first,
/// `FINISHED_SHOWN` unless `all`), and how many finished ones are hidden.
pub fn split_jobs(jobs: &[Job], all: bool) -> (Vec<&Job>, Vec<&Job>, usize) {
    let (running, finished): (Vec<&Job>, Vec<&Job>) = jobs.iter().partition(|j| j.is_running());
    let keep = if all { finished.len() } else { FINISHED_SHOWN.min(finished.len()) };
    let hidden = finished.len() - keep;
    (running, finished.into_iter().take(keep).collect(), hidden)
}

/// Every output of these jobs, newest first (job created, then turn).
pub fn project_outputs(jobs: &[Job]) -> Vec<(&Job, &Artifact)> {
    let mut v: Vec<(&Job, &Artifact)> = jobs.iter().flat_map(|j| j.artifacts.iter().map(move |a| (j, a))).collect();
    v.sort_by(|a, b| (b.0.created, b.1.turn).cmp(&(a.0.created, a.1.turn)));
    v
}

/// Open panes with a chat session that is on no team (no agents file, and
/// not claimed by a chat through its pane id). Returns pane ids in order.
pub fn unteamed(panes: &[(u64, Option<&str>)], snap: &Snapshot, claimed: &HashSet<u64>) -> Vec<u64> {
    panes
        .iter()
        .filter(|(id, s)| s.is_some_and(|s| snap.agent(s).is_none()) && !claimed.contains(id))
        .map(|(id, _)| *id)
        .collect()
}

/// The fence a line opens or closes: its character (` or ~), its length and
/// whether only spaces follow it (a closing fence needs that).
fn fence(line: &str) -> Option<(char, usize, bool)> {
    let t = line.trim_start();
    let c = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = t.chars().take_while(|x| *x == c).count();
    (n >= 3).then(|| (c, n, t[n..].trim().is_empty()))
}

/// A message body cut at ``` / ~~~ fences: (is code, text), blank segments
/// dropped. As in Markdown, only a bare fence of the same character and at
/// least the same length closes one.
pub fn split_fences(body: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut open: Option<(char, usize)> = None;
    let mut cur: Vec<&str> = Vec::new();
    let flush = |out: &mut Vec<(bool, String)>, cur: &mut Vec<&str>, code: bool| {
        let joined = cur.join("\n");
        let trimmed = if code { joined.trim_end_matches('\n') } else { joined.trim_matches('\n') };
        if !trimmed.trim().is_empty() {
            out.push((code, trimmed.to_string()));
        }
        cur.clear();
    };
    for line in body.lines() {
        match (open, fence(line)) {
            (None, Some((c, n, _))) => {
                flush(&mut out, &mut cur, false);
                open = Some((c, n));
            }
            (Some((oc, on)), Some((c, n, true))) if c == oc && n >= on => {
                flush(&mut out, &mut cur, true);
                open = None;
            }
            _ => cur.push(line),
        }
    }
    flush(&mut out, &mut cur, open.is_some());
    out
}

/// "1 chat live · 2 jobs running"; empty when both are 0.
pub fn counts(live: usize, running: usize) -> String {
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let mut parts = Vec::new();
    if live > 0 {
        parts.push(format!("{live} chat{} live", s(live)));
    }
    if running > 0 {
        parts.push(format!("{running} job{} running", s(running)));
    }
    parts.join(" · ")
}

/// Toast keys from here up are questions (key - QUESTION_KEY = index into
/// `TeamState::question_ids`); lower keys are pane ids.
pub const QUESTION_KEY: u64 = 1 << 40;

pub fn question_key(index: usize) -> u64 {
    QUESTION_KEY + index as u64
}

/// The question index a toast key stands for; None for a pane's key.
pub fn question_index(key: u64) -> Option<usize> {
    key.checked_sub(QUESTION_KEY).map(|i| i as usize)
}

/// Where a click on a question goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The asking chat's open pane.
    Pane(u64),
    /// No pane: the Team view at the question's Codex job.
    Job(String),
    /// Neither: the Team overview.
    Overview,
}

/// The asking chat's pane (matched like the Team tab's chat rows), else its
/// job's page when the job is known, else the overview.
pub fn question_target(q: &Question, snap: &Snapshot, panes: &[(u64, Option<&str>)], pipe: &str) -> Target {
    if let Some(session) = q.session.as_deref() {
        let pane = match snap.agent(session) {
            Some(agent) => match_pane(agent, panes, pipe),
            None => panes.iter().find(|(_, s)| *s == Some(session)).map(|(id, _)| *id),
        };
        if let Some(id) = pane {
            return Target::Pane(id);
        }
    }
    match q.job.as_deref() {
        Some(job) if snap.job(job).is_some() => Target::Job(job.to_string()),
        _ => Target::Overview,
    }
}

/// A project's display name ("Skylark"); its id when unknown.
pub fn project_name<'a>(snap: &'a Snapshot, id: &'a str) -> &'a str {
    snap.projects
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.name.as_str())
        .or_else(|| snap.groups.iter().find(|g| g.project.id == id).map(|g| g.project.name.as_str()))
        .unwrap_or(id)
}

/// Title and body of a question's Windows notification.
pub fn question_toast(q: &Question, project: &str) -> (String, String) {
    (format!("Question · {project}"), q.question.trim().chars().take(300).collect())
}

/// An output's file: as written when absolute, else under the job's cwd.
fn artifact_path(job: &Job, a: &Artifact) -> PathBuf {
    let p = Path::new(&a.path);
    if p.is_absolute() || job.cwd.is_empty() {
        p.to_path_buf()
    } else {
        Path::new(&job.cwd).join(p)
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// The blocking part of a poll (runs in `spawn_blocking`). `full` false:
/// the snapshot only.
fn read_bus(
    dir: &Path,
    job: Option<String>,
    full: bool,
    tail: &Mutex<Option<EventTail>>,
    cache: &Mutex<ThumbCache>,
) -> TeamPoll {
    let snap = team::load(dir);
    if !full {
        return TeamPoll { snap, job, light: true, ..Default::default() };
    }
    let mut thread = Vec::new();
    let mut steps = Vec::new();
    if let Some(id) = job.as_deref() {
        if let Some(j) = snap.job(id) {
            let path = j.events_path();
            let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
            if guard.as_ref().is_none_or(|t| t.path() != path) {
                *guard = Some(EventTail::new(path));
            }
            if let Some(t) = guard.as_mut() {
                t.poll();
                steps = t.steps().to_vec();
            }
        }
        thread = team::thread(dir, id);
    }
    let exists = snap
        .groups
        .iter()
        .flat_map(|g| &g.jobs)
        .flat_map(|j| j.artifacts.iter().map(move |a| artifact_path(j, a)))
        .filter(|p| p.exists())
        .collect();
    let wanted = thumb_paths(&snap, job.as_deref(), &exists);
    let thumbs = cache.lock().unwrap_or_else(|e| e.into_inner()).update(&wanted, THUMB_DECODES_PER_READ);
    TeamPoll { snap, job, thread, steps, exists, thumbs, light: false, failed: false }
}

// ---------------------------------------------------------------- styles

fn bubble(bg: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(bg.into()),
        text_color: Some(chrome().text),
        border: Border { radius: 8.0.into(), ..Default::default() },
        ..Default::default()
    }
}

fn code_box(_: &Theme) -> container::Style {
    let c = chrome();
    container::Style {
        background: Some(mix(c.card, c.side, 0.6).into()),
        border: Border { width: 1.0, color: c.border, radius: 4.0.into() },
        ..Default::default()
    }
}

fn greyed() -> Color {
    let c = chrome();
    mix(c.muted, c.side, 0.45)
}

fn chip<'a>(color: Color, label: &str) -> Element<'a, Msg> {
    row![dot(color), text(label.to_string()).size(11).color(style::muted())].spacing(5).align_y(Alignment::Center).into()
}

fn heading<'a>(label: &str) -> Element<'a, Msg> {
    text(label.to_string()).size(12).color(style::muted()).into()
}

fn link_button<'a>(label: String, msg: Msg) -> Element<'a, Msg> {
    button(text(label).size(11)).padding([2, 6]).style(style::ghost_button).on_press(msg).into()
}

fn back_button<'a>() -> Element<'a, Msg> {
    button(text("← Back").size(13)).padding([5, 10]).style(style::preset_button).on_press(tm(TeamMsg::Back)).into()
}

fn section<'a>(content: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    container(content).width(Length::Fill).padding(10).style(style::sidebar).into()
}

// ---------------------------------------------------------------- App side

impl App {
    /// Starts a background read of the bus, unless one is running: in full
    /// while the Team view is open, else the snapshot only. A full read wanted
    /// while a light one runs follows it.
    pub(crate) fn team_poll(&mut self) -> Task<Msg> {
        let Some(dir) = self.team.dir.clone() else { return Task::none() };
        let full = self.view == MainView::Team;
        if self.team.polling {
            if full && !self.team.polling_full {
                self.team.repoll = true;
            }
            return Task::none();
        }
        self.team.polling = true;
        self.team.polling_full = full;
        let job = self.team.job.clone();
        let tail = self.team.tail.clone();
        let cache = self.team.thumb_cache.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || read_bus(&dir, job, full, &tail, &cache))
                    .await
                    .unwrap_or_else(|_| TeamPoll { failed: true, ..Default::default() })
            },
            |p| Msg::TeamLoaded(Arc::new(p)),
        )
    }

    pub(crate) fn team_loaded(&mut self, p: Arc<TeamPoll>) -> Task<Msg> {
        self.team.polling = false;
        self.team.polling_full = false;
        let p = Arc::try_unwrap(p).unwrap_or_else(|a| (*a).clone());
        if !p.failed {
            if !p.light {
                if p.job == self.team.job {
                    self.team.thread = p.thread;
                    self.team.steps = p.steps;
                }
                self.team.exists = p.exists;
                self.team.thumbs = p.thumbs;
            } else if let Some(id) = self.team.job.as_deref() {
                // The open job moved to a new turn: its old steps are not
                // this turn's (the next full read brings the new ones).
                let turn = |s: &Snapshot| s.job(id).map(|j| j.turn);
                if turn(&p.snap) != turn(&self.team.snap) {
                    self.team.steps.clear();
                }
            }
            self.team.snap = p.snap;
            self.team.loaded = true;
            self.team_notify();
        }
        if std::mem::take(&mut self.team.repoll) {
            return self.team_poll();
        }
        Task::none()
    }

    pub(crate) fn team_msg(&mut self, m: TeamMsg) -> Task<Msg> {
        match m {
            TeamMsg::OpenJob(id) => {
                if self.team.job.as_deref() != Some(id.as_str()) {
                    self.team.thread.clear();
                    self.team.steps.clear();
                }
                self.team.job = Some(id);
                if self.team.polling {
                    self.team.repoll = true;
                    return Task::none();
                }
                return self.team_poll();
            }
            TeamMsg::OpenProject(id) => {
                self.team.job = None;
                self.team.project = Some(id);
            }
            TeamMsg::Back => {
                if self.team.job.take().is_none() {
                    self.team.project = None;
                }
            }
            TeamMsg::ToggleEnded(p) => {
                if !self.team.ended_open.remove(&p) {
                    self.team.ended_open.insert(p);
                }
            }
            TeamMsg::ToggleAllJobs(p) => {
                if !self.team.all_jobs.remove(&p) {
                    self.team.all_jobs.insert(p);
                }
            }
            TeamMsg::FocusPane(id) => return self.focus_pane(id),
            TeamMsg::OpenQuestion(id) => return self.open_question(&id),
            TeamMsg::OpenUrl(url) => return self.team_open(iced_term::LinkTarget::Url(url)),
            TeamMsg::OpenFile(path) => return self.team_open(iced_term::LinkTarget::Path(path)),
            TeamMsg::Opened(err) => {
                if err.is_some() {
                    self.notice = err;
                }
            }
        }
        Task::none()
    }

    /// Opens a page or shows a file in Explorer (recorded for the dump;
    /// `--no-open` only records). Off the screen thread: an output can be on
    /// a network share, where checking the path can take seconds.
    fn team_open(&mut self, target: iced_term::LinkTarget) -> Task<Msg> {
        self.opened.push(format!("{target:?}"));
        if self.opts.no_open {
            return Task::none();
        }
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || open_link(&target))
                    .await
                    .unwrap_or_else(|e| Err(format!("could not open: {e}")))
            },
            |r| tm(TeamMsg::Opened(r.err())),
        )
    }

    // ------------------------------------------------------------ questions

    /// Needs-you count: panes plus unanswered questions (title, inbox badge).
    pub(crate) fn waiting(&self) -> usize {
        self.inbox().len() + self.team.snap.questions.len()
    }

    /// A question was clicked (inbox row or toast): its chat's pane, else
    /// its job's page, else the Team overview. A question that is gone
    /// (answered since) opens the overview.
    pub(crate) fn open_question(&mut self, id: &str) -> Task<Msg> {
        let target = {
            let panes = self.team_panes();
            match self.team.snap.questions.iter().find(|q| q.id == id) {
                Some(q) => question_target(q, &self.team.snap, &panes, &self.pipe),
                None => Target::Overview,
            }
        };
        match target {
            Target::Pane(pane) => self.focus_pane(pane),
            Target::Job(job) => {
                self.view = MainView::Team;
                self.team.project = None;
                self.team_msg(TeamMsg::OpenJob(job))
            }
            Target::Overview => {
                self.view = MainView::Team;
                self.team.job = None;
                self.team.project = None;
                self.team_poll()
            }
        }
    }

    /// A question toast was clicked (`index` from its key).
    pub(crate) fn open_question_toast(&mut self, index: usize) -> Task<Msg> {
        let id = self.team.question_ids.get(index).cloned().unwrap_or_default();
        self.open_question(&id)
    }

    /// Unanswered questions not seen yet this run: one toast each, gated like
    /// pane toasts; marked seen either way, so an old question pops at most
    /// once per run.
    fn team_notify(&mut self) {
        let show = (self.config.toasts && !self.window_focused) || self.opts.quiet_toasts;
        let fresh: Vec<Question> =
            self.team.snap.questions.iter().filter(|q| !self.team.notified.contains(&q.id)).cloned().collect();
        for q in fresh {
            self.team.notified.insert(q.id.clone());
            if !show {
                continue;
            }
            let index = match self.team.question_ids.iter().position(|id| *id == q.id) {
                Some(i) => i,
                None => {
                    self.team.question_ids.push(q.id.clone());
                    self.team.question_ids.len() - 1
                }
            };
            let (title, body) = question_toast(&q, project_name(&self.team.snap, &q.project));
            // Only toasts Windows took are recorded (the dump's "team toast"
            // lines). A failed one is not retried: the question stays in
            // Needs-you and the notice says why.
            if self.team_toast(question_key(index), &title, &body) {
                self.team.toast_titles.push(title);
            }
        }
    }

    /// Shows a Windows notification under `key` (same toaster as panes).
    /// True when Windows took it.
    fn team_toast(&mut self, key: u64, title: &str, body: &str) -> bool {
        if self.toasts_failed {
            return false;
        }
        if self.toaster.is_none() {
            match crate::notify::Toaster::new(crate::ICON_PNG, self.opts.quiet_toasts) {
                Ok(t) => self.toaster = Some(t),
                Err(e) => {
                    self.notice = Some(format!("Windows notifications are off: {e}"));
                    self.toasts_failed = true;
                    return false;
                }
            }
        }
        match self.toaster.as_mut().map(|t| t.show(key, title, body)) {
            Some(Ok(())) => true,
            Some(Err(e)) => {
                self.notice = Some(format!("Windows notification failed: {e}"));
                false
            }
            None => false,
        }
    }

    /// Needs-you rows for the unanswered questions (newest first), styled
    /// like the pane rows.
    pub(crate) fn team_inbox_rows(&self) -> Vec<Element<'_, Msg>> {
        let now = team::unix_now();
        self.team
            .snap
            .questions
            .iter()
            .map(|q| {
                button(
                    column![
                        row![
                            dot(style::status_color(Status::NeedsYou)),
                            text(format!("{} · question", project_name(&self.team.snap, &q.project))).size(13),
                            space().width(Length::Fill),
                            text(age(q.asked, now)).size(11).color(style::muted()),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        text(q.question.trim()).size(12).color(style::muted()).wrapping(text::Wrapping::Word),
                    ]
                    .spacing(3),
                )
                .width(Length::Fill)
                .padding(8)
                .style(style::ws_button)
                .on_press(tm(TeamMsg::OpenQuestion(q.id.clone())))
                .into()
            })
            .collect()
    }

    /// The Team lines of `--dump`.
    pub(crate) fn team_dump(&self) -> String {
        let mut out = String::new();
        for g in &self.team.snap.groups {
            let running = g.jobs.iter().filter(|j| j.is_running()).count();
            out.push_str(&format!("team group {} chats={} jobs={} running={running}\n", g.project.id, g.agents.len(), g.jobs.len()));
        }
        let view = match (&self.team.job, &self.team.project) {
            (Some(job), _) => format!("job:{job}"),
            (None, Some(p)) => format!("project:{p}"),
            _ => "overview".into(),
        };
        out.push_str(&format!("team view {view}\n"));
        let mut thumbs: Vec<String> = self.team.thumbs.keys().map(|p| file_name(p)).collect();
        thumbs.sort();
        out.push_str(&format!("team thumbs {}: {}\n", thumbs.len(), thumbs.join(" ")));
        if let Some(id) = &self.team.job {
            let (state, outputs) = match self.team.snap.job(id) {
                Some(j) => (j.state.as_str(), j.artifacts.len()),
                None => ("missing", 0),
            };
            out.push_str(&format!(
                "team job {id} state={state} msgs={} steps={} outputs={outputs}\n",
                self.team.thread.len(),
                self.team.steps.len()
            ));
        }
        for q in &self.team.snap.questions {
            out.push_str(&format!("team question {} notified={}\n", q.id, self.team.notified.contains(&q.id)));
        }
        for t in &self.team.toast_titles {
            out.push_str(&format!("team toast {t}\n"));
        }
        out
    }

    /// (pane id, session) of every open pane but Codex ones (the bus lists
    /// Claude chats; Codex jobs run in their own windows) and but panes whose
    /// agent exited with its session id still set: panes with an agent open
    /// first, then by workspace and number.
    fn team_panes(&self) -> Vec<(u64, Option<&str>)> {
        // A pane whose Claude exited keeps its old session id: leave it out,
        // or that chat would still look open there and take question clicks.
        let mut panes: Vec<&Pane> =
            self.panes.values().filter(|p| !p.codex && (p.session.is_none() || agent_open(p.status))).collect();
        let order = |ws: u64| self.workspaces.iter().position(|w| w.id == ws).unwrap_or(usize::MAX);
        panes.sort_by_key(|p| (!agent_open(p.status), order(p.workspace), p.number));
        panes.into_iter().map(|p| (p.id, p.session.as_deref())).collect()
    }

    /// "pane 3", or "skylark · pane 3" when there are several workspaces.
    fn team_pane_label(&self, p: &Pane) -> String {
        match self.ws(p.workspace) {
            Some(w) if self.workspaces.len() > 1 => format!("{} · pane {}", w.name, p.number),
            _ => format!("pane {}", p.number),
        }
    }

    pub(crate) fn view_team(&self) -> Element<'_, Msg> {
        let body = match (&self.team.job, &self.team.project) {
            (Some(id), _) => self.team_job_view(id),
            (None, Some(p)) => self.team_project_view(p),
            _ => self.team_overview(),
        };
        container(body).width(Length::Fill).height(Length::Fill).padding(6).into()
    }

    // ------------------------------------------------------------ overview

    fn team_overview(&self) -> Element<'_, Msg> {
        let now = team::unix_now();
        let snap = &self.team.snap;
        let panes = self.team_panes();
        let open: HashSet<String> = panes.iter().filter_map(|(_, s)| s.map(str::to_string)).collect();
        let mut claimed: HashSet<u64> = HashSet::new();
        let mut col = Column::new().spacing(6);
        if !self.team.loaded {
            col = col.push(section(text("Reading the team bus…").size(12).color(style::muted())));
        } else if snap.groups.iter().all(|g| g.is_empty()) {
            col = col.push(section(
                text(format!("Nobody on the team bus yet ({}).", self.team.dir.as_deref().unwrap_or(std::path::Path::new("")).display())).size(12).color(style::muted()),
            ));
        }
        for g in &snap.groups {
            let (shown, ended) = sort_chats(&g.agents, &panes, &self.pipe, &open, now);
            claimed.extend(shown.iter().filter_map(|(_, p)| *p));
            if g.is_empty() {
                continue;
            }
            let live = g.agents.iter().filter(|a| team::is_live(a, &open, now)).count();
            let running = g.jobs.iter().filter(|j| j.is_running()).count();
            let header = row![
                button(text(g.project.name.clone()).size(15).color(style::text_strong()))
                    .padding([2, 6])
                    .style(style::ws_button)
                    .on_press(tm(TeamMsg::OpenProject(g.project.id.clone()))),
                text(counts(live, running)).size(12).color(style::muted()),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            // Claude chats.
            let mut chats = column![heading("Claude chats")].spacing(4);
            if g.agents.is_empty() {
                chats = chats.push(text("No chats").size(12).color(style::muted()));
            }
            for (a, pane) in &shown {
                chats = chats.push(self.team_chat_row(a, pane.and_then(|id| self.panes.get(&id)), now));
            }
            if !ended.is_empty() {
                let open_ended = self.team.ended_open.contains(&g.project.id);
                let arrow = if open_ended { "▾" } else { "▸" };
                chats = chats.push(link_button(
                    format!("{arrow} Ended ({})", ended.len()),
                    tm(TeamMsg::ToggleEnded(g.project.id.clone())),
                ));
                if open_ended {
                    for a in &ended {
                        chats = chats.push(
                            container(
                                column![
                                    text(a.doing.clone().unwrap_or_else(|| "Claude chat".into())).size(12).color(style::muted()),
                                    text(format!("ended · {}", age(a.updated, now))).size(11).color(greyed()),
                                ]
                                .spacing(2),
                            )
                            .padding([4, 8]),
                        );
                    }
                }
            }

            // Codex jobs.
            let mut jobs = column![heading("Codex jobs")].spacing(4);
            if g.jobs.is_empty() {
                jobs = jobs.push(text("No jobs").size(12).color(style::muted()));
            }
            let all = self.team.all_jobs.contains(&g.project.id);
            let (running_jobs, finished, hidden) = split_jobs(&g.jobs, all);
            for j in running_jobs.into_iter().chain(finished) {
                jobs = jobs.push(self.team_job_row(j, now));
            }
            if hidden > 0 {
                jobs = jobs.push(link_button(format!("Show all ({} more)", hidden), tm(TeamMsg::ToggleAllJobs(g.project.id.clone()))));
            } else if all && g.jobs.iter().filter(|j| !j.is_running()).count() > FINISHED_SHOWN {
                jobs = jobs.push(link_button("Show fewer".into(), tm(TeamMsg::ToggleAllJobs(g.project.id.clone()))));
            }

            col = col.push(section(
                column![
                    header,
                    row![
                        container(chats).width(Length::FillPortion(1)),
                        container(jobs).width(Length::FillPortion(1))
                    ]
                    .spacing(12)
                ]
                .spacing(8),
            ));
        }

        let loose = unteamed(&panes, snap, &claimed);
        if !loose.is_empty() {
            let mut list = column![
                text("Not on a team yet").size(15),
                text("Chats in open panes that have not joined a project.").size(11).color(style::muted())
            ]
            .spacing(4);
            for p in loose.iter().filter_map(|id| self.panes.get(id)) {
                let line = p.last_prompt.as_deref().and_then(prompt_line).unwrap_or_else(|| "No prompt yet".into());
                list = list.push(
                    button(
                        column![
                            row![
                                dot(style::status_color(p.status)),
                                text(self.team_pane_label(p)).size(13),
                                space().width(Length::Fill),
                                text(ago(p.changed)).size(11).color(style::muted()),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                            text(line).size(12).color(style::muted()),
                        ]
                        .spacing(3),
                    )
                    .width(Length::Fill)
                    .padding(8)
                    .style(style::ws_button)
                    .on_press(tm(TeamMsg::FocusPane(p.id))),
                );
            }
            col = col.push(section(list));
        }
        scrollable(col).height(Length::Fill).into()
    }

    fn team_chat_row<'a>(&'a self, a: &'a Agent, pane: Option<&'a Pane>, now: i64) -> Element<'a, Msg> {
        let doing = a.doing.clone().unwrap_or_else(|| "Claude chat".into());
        let (state, where_) = match pane {
            Some(p) => (chip(style::status_color(p.status), p.status.label()), self.team_pane_label(p)),
            None => (chip(chrome().grey, "no pane"), String::new()),
        };
        let mut meta = row![state].spacing(8).align_y(Alignment::Center);
        let updated = age(a.updated, now);
        if !updated.is_empty() {
            meta = meta.push(text(updated).size(11).color(style::muted()));
        }
        button(
            column![
                row![
                    text(doing).size(13).width(Length::Fill),
                    text(where_).size(11).color(style::muted()),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                meta,
            ]
            .spacing(3),
        )
        .width(Length::Fill)
        .padding(8)
        .style(style::ws_button)
        .on_press_maybe(pane.map(|p| tm(TeamMsg::FocusPane(p.id))))
        .into()
    }

    fn team_job_row<'a>(&'a self, j: &'a Job, now: i64) -> Element<'a, Msg> {
        let c = job_chip(&j.state, j.status.as_deref());
        let mut meta = row![chip(c.color(), c.label())].spacing(8).align_y(Alignment::Center);
        if j.turn > 0 {
            meta = meta.push(text(format!("turn {}", j.turn)).size(11).color(style::muted()));
        }
        if j.kind != "job" && !j.kind.is_empty() {
            meta = meta.push(text(j.kind.clone()).size(11).color(style::muted()));
        }
        button(
            column![
                row![
                    text(j.title.clone()).size(13).width(Length::Fill),
                    text(age(j.ended.or(j.started).or(j.created), now)).size(11).color(style::muted()),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                meta,
            ]
            .spacing(3),
        )
        .width(Length::Fill)
        .padding(8)
        .style(style::ws_button)
        .on_press(tm(TeamMsg::OpenJob(j.id.clone())))
        .into()
    }

    // ------------------------------------------------------------ job page

    fn team_job_view<'a>(&'a self, id: &'a str) -> Element<'a, Msg> {
        let now = team::unix_now();
        let snap = &self.team.snap;
        let Some(job) = snap.job(id) else {
            let msg = if self.team.loaded { format!("Job {id} is not on the team bus.") } else { "Reading the team bus…".into() };
            return column![row![back_button()], section(text(msg).size(12).color(style::muted()))].spacing(6).into();
        };
        let project = snap.groups.iter().find(|g| g.project.id == job.project).map(|g| g.project.name.clone()).unwrap_or(job.project.clone());
        let c = job_chip(&job.state, job.status.as_deref());
        let mut facts = row![
            link_button(project, tm(TeamMsg::OpenProject(job.project.clone()))),
            chip(c.color(), c.label()),
            text(if job.kind.is_empty() { "job".to_string() } else { job.kind.clone() }).size(11).color(style::muted()),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if job.turn > 0 {
            facts = facts.push(text(format!("turn {}", job.turn)).size(11).color(style::muted()));
        }
        let when = age(job.ended.or(job.started).or(job.created), now);
        if !when.is_empty() {
            facts = facts.push(text(when).size(11).color(style::muted()));
        }
        if let Some(lead) = &job.lead {
            let panes = self.team_panes();
            let agent = snap.agent(lead).cloned().unwrap_or_else(|| Agent {
                session: lead.clone(),
                kind: "claude".into(),
                project: job.project.clone(),
                doing: None,
                pane: None,
                gridspace_pipe: None,
                updated: None,
            });
            match match_pane(&agent, &panes, &self.pipe).and_then(|id| self.panes.get(&id)) {
                Some(p) => facts = facts.push(link_button(format!("lead chat · {}", self.team_pane_label(p)), tm(TeamMsg::FocusPane(p.id)))),
                None => facts = facts.push(text("lead chat · no pane").size(11).color(style::muted())),
            }
        }
        let header = container(
            column![
                row![back_button(), text(job.title.clone()).size(16).color(style::text_strong())].spacing(10).align_y(Alignment::Center),
                facts,
            ]
            .spacing(6),
        )
        .width(Length::Fill)
        .padding([8, 10])
        .style(style::sidebar);

        // Conversation.
        let mut convo = column![text("Conversation").size(14)].spacing(10);
        if self.team.thread.is_empty() {
            convo = convo.push(text("No messages yet.").size(12).color(style::muted()));
        }
        let hidden = self.team.thread.len().saturating_sub(MESSAGES_SHOWN);
        if hidden > 0 {
            convo = convo.push(
                row![
                    text(format!("{hidden} earlier messages are not shown.")).size(11).color(style::muted()),
                    link_button("Open thread.md".into(), tm(TeamMsg::OpenFile(job.dir.join("thread.md")))),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        for m in &self.team.thread[hidden..] {
            convo = convo.push(self.team_message(m, now));
        }
        let conversation = container(scrollable(convo).height(Length::Fill))
            .width(Length::FillPortion(3))
            .height(Length::Fill)
            .padding(10)
            .style(style::sidebar);

        // Steps.
        let mut steps = Column::new().spacing(4);
        for s in &self.team.steps {
            steps = steps.push(team_step(s));
        }
        if job.is_running() {
            steps = steps.push(text("running…").size(12).color(chrome().accent));
        } else if self.team.steps.is_empty() {
            steps = steps.push(text("No steps recorded for this turn.").size(12).color(style::muted()));
        }
        let steps_box = container(
            column![text("Steps").size(14), scrollable(steps).anchor_bottom().height(Length::Fill).width(Length::Fill)].spacing(8),
        )
        .width(Length::Fill)
        .height(Length::FillPortion(3))
        .padding(10)
        .style(style::sidebar);

        // Outputs.
        let outs = project_outputs(std::slice::from_ref(job));
        let shown: HashSet<PathBuf> = newest_pictures(std::slice::from_ref(job), &self.team.exists).into_iter().collect();
        let outputs: Element<'_, Msg> = if outs.is_empty() {
            text("No outputs yet.").size(12).color(style::muted()).into()
        } else {
            Row::with_children(outs.iter().map(|(j, a)| self.team_output(j, a, &shown))).spacing(8).wrap().vertical_spacing(8).into()
        };
        let outputs_box = container(column![text("Outputs").size(14), scrollable(outputs).height(Length::Fill)].spacing(8))
            .width(Length::Fill)
            .height(Length::FillPortion(2))
            .padding(10)
            .style(style::sidebar);

        column![
            header,
            row![conversation, column![steps_box, outputs_box].spacing(6).width(Length::FillPortion(2))]
                .spacing(6)
                .height(Length::Fill)
        ]
        .spacing(6)
        .into()
    }

    fn team_message<'a>(&'a self, m: &'a team::Message, now: i64) -> Element<'a, Msg> {
        let when = age(m.time, now);
        if m.who == Who::System {
            let mut line = m.header.clone();
            if !when.is_empty() {
                line = format!("{line} · {when}");
            }
            let mut col = column![text(line).size(11).color(style::muted())].spacing(2);
            if !m.body.is_empty() {
                col = col.push(text(m.body.clone()).size(12).color(style::muted()));
            }
            return container(col).padding([0, 8]).into();
        }
        let c = chrome();
        let tint = if m.who == Who::Claude { c.accent } else { c.teal };
        let mut body = column![row![
            text(m.header.clone()).size(11).color(style::muted()),
            space().width(Length::Fill),
            text(when).size(11).color(style::muted()),
        ]
        .spacing(8)]
        .spacing(6);
        for (code, seg) in split_fences(&m.body) {
            if code {
                body = body.push(
                    container(text(seg).size(12).font(Font::MONOSPACE)).width(Length::Fill).padding([6, 8]).style(code_box),
                );
            } else {
                body = body.push(text(seg).size(13).wrapping(text::Wrapping::Word));
            }
        }
        let b = container(body).width(Length::Fill).padding([8, 10]).style(bubble(mix(c.card, tint, 0.16)));
        // Claude (the lead) on the right, Codex on the left.
        if m.who == Who::Claude {
            row![space().width(48), b].into()
        } else {
            row![b, space().width(48)].into()
        }
    }

    /// One output: a thumbnail (one of the page's newest pictures in `shown`,
    /// once the background read has decoded it), a chip (other files), or
    /// the name greyed out (missing).
    fn team_output<'a>(&'a self, job: &Job, a: &Artifact, shown: &HashSet<PathBuf>) -> Element<'a, Msg> {
        let path = artifact_path(job, a);
        let name = file_name(&path);
        if !self.team.exists.contains(&path) {
            return container(text(name).size(12).color(greyed())).padding([4, 8]).into();
        }
        let open = tm(TeamMsg::OpenFile(path.clone()));
        let thumb = if shown.contains(&path) { self.team.thumbs.get(&path) } else { None };
        if let Some(handle) = thumb {
            return mouse_area(
                column![
                    image(handle.clone()).width(THUMB_W),
                    text(name).size(11).color(style::muted()).wrapping(text::Wrapping::WordOrGlyph),
                ]
                .spacing(4)
                .width(THUMB_W),
            )
            .on_press(open)
            .interaction(iced::mouse::Interaction::Pointer)
            .into();
        }
        button(text(name).size(12)).padding([4, 8]).style(style::preset_button).on_press(open).into()
    }

    // ------------------------------------------------------------ project page

    fn team_project_view<'a>(&'a self, id: &'a str) -> Element<'a, Msg> {
        let now = team::unix_now();
        let Some(g) = self.team.snap.groups.iter().find(|g| g.project.id == id) else {
            return column![row![back_button()], section(text(format!("Project {id} is not on the team bus.")).size(12).color(style::muted()))]
                .spacing(6)
                .into();
        };
        let running = g.jobs.iter().filter(|j| j.is_running()).count();
        let header = container(
            row![
                back_button(),
                text(g.project.name.clone()).size(16).color(style::text_strong()),
                text(counts(0, running)).size(12).color(style::muted()),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([8, 10])
        .style(style::sidebar);

        let mut pages = column![text("Pages").size(14)].spacing(4);
        if g.pages.is_empty() {
            pages = pages.push(text("No pages published yet.").size(12).color(style::muted()));
        }
        for p in &g.pages {
            pages = pages.push(
                button(
                    row![
                        text(p.title.clone()).size(13).width(Length::Fill),
                        text(age(p.updated, now)).size(11).color(style::muted()),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding(8)
                .style(style::ws_button)
                .on_press(tm(TeamMsg::OpenUrl(p.url.clone()))),
            );
        }

        let outs = project_outputs(&g.jobs);
        // Only the newest THUMBS_MAX pictures are thumbnails; older ones are chips.
        let shown: HashSet<PathBuf> = newest_pictures(&g.jobs, &self.team.exists).into_iter().collect();
        let grid: Element<'_, Msg> = if outs.is_empty() {
            text("No outputs yet.").size(12).color(style::muted()).into()
        } else {
            Row::with_children(outs.iter().map(|(j, a)| self.team_output(j, a, &shown))).spacing(8).wrap().vertical_spacing(8).into()
        };
        let outputs = column![text("Outputs").size(14), grid].spacing(8);

        scrollable(column![header, section(pages), section(outputs)].spacing(6)).height(Length::Fill).into()
    }
}

fn team_step<'a>(s: &Step) -> Element<'a, Msg> {
    let c = chrome();
    let color = match s.kind {
        StepKind::Error => c.attention,
        StepKind::Thinking | StepKind::Start | StepKind::Done | StepKind::Unknown => c.muted,
        _ => c.text,
    };
    let label = if s.running { format!("{} …", s.text) } else { s.text.clone() };
    text(label).size(12).color(color).wrapping(text::Wrapping::WordOrGlyph).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_fit_both_sides() {
        assert_eq!(thumb_size(200, 100), (200, 100), "small: as is");
        assert_eq!(thumb_size(4000, 3000), (320, 240));
        assert_eq!(thumb_size(100, 50_000), (1, 640), "very tall: height bound, width never 0");
        assert_eq!(thumb_size(320, 2000), (102, 640));
        assert_eq!(thumb_size(50_000, 10), (320, 1));
        let (w, h) = thumb_size(1, 1_000_000);
        assert!(w <= THUMB_DECODE_W && h <= THUMB_DECODE_H && w >= 1);
    }

    fn agent(session: &str, pane: Option<u64>, pipe: Option<&str>, updated: Option<i64>) -> Agent {
        Agent {
            session: session.into(),
            kind: "claude".into(),
            project: "p".into(),
            doing: None,
            pane,
            gridspace_pipe: pipe.map(str::to_string),
            updated,
        }
    }

    fn job(id: &str, state: &str, created: i64, artifacts: &[(&str, u32)]) -> Job {
        Job {
            id: id.into(),
            to: "codex".into(),
            kind: "job".into(),
            cwd: String::new(),
            sandbox: String::new(),
            created: Some(created),
            project: "p".into(),
            lead: None,
            title: id.into(),
            turn: 1,
            state: state.into(),
            status: None,
            session: None,
            pid: None,
            started: None,
            ended: None,
            exit: None,
            artifacts: artifacts.iter().map(|(p, t)| Artifact { path: (*p).into(), turn: *t }).collect(),
            dir: PathBuf::new(),
        }
    }

    #[test]
    fn chips_follow_state_then_status() {
        assert_eq!(job_chip("running", None), Chip::Running);
        assert_eq!(job_chip("new", Some("done")), Chip::Running);
        assert_eq!(job_chip("ended", Some("done")), Chip::Done);
        assert_eq!(job_chip("ended", None), Chip::Done);
        assert_eq!(job_chip("ended", Some("no-status-line")), Chip::Done);
        assert_eq!(job_chip("ended", Some("blocked")), Chip::Blocked);
        assert_eq!(job_chip("ended", Some("question")), Chip::Question);
        assert_eq!(job_chip("ended", Some("error")), Chip::Failed);
        assert_eq!(job_chip("failed", Some("error")), Chip::Failed);
        assert_eq!(job_chip("died", None), Chip::Died);
        assert_eq!(Chip::Question.label(), "question");
    }

    #[test]
    fn ages() {
        assert_eq!(age(None, 100), "");
        assert_eq!(age(Some(100), 130), "just now");
        assert_eq!(age(Some(0), 300), "5 min ago");
        assert_eq!(age(Some(0), 3 * 3600), "3 h ago");
        assert_eq!(age(Some(0), 3 * 86_400), "3 d ago");
        assert_eq!(age(Some(500), 100), "just now");
    }

    #[test]
    fn pane_by_session_then_pipe_fallback() {
        let panes = [(1, Some("a")), (2, None), (3, Some("c"))];
        // Session match wins.
        assert_eq!(match_pane(&agent("c", Some(2), Some("pipe"), None), &panes, "pipe"), Some(3));
        // Fallback: same pipe, pane open, pane has no session yet.
        assert_eq!(match_pane(&agent("x", Some(2), Some("pipe"), None), &panes, "pipe"), Some(2));
        // Another gridspace's pipe: its pane ids mean nothing here.
        assert_eq!(match_pane(&agent("x", Some(2), Some("other"), None), &panes, "pipe"), None);
        // The pane now runs another chat.
        assert_eq!(match_pane(&agent("x", Some(1), Some("pipe"), None), &panes, "pipe"), None);
        // Pane closed.
        assert_eq!(match_pane(&agent("x", Some(9), Some("pipe"), None), &panes, "pipe"), None);
        assert_eq!(match_pane(&agent("x", None, Some("pipe"), None), &panes, "pipe"), None);
    }

    #[test]
    fn chats_split_into_shown_and_ended() {
        let now = 100_000;
        let agents = vec![
            agent("open", None, None, Some(0)),
            agent("live", None, None, Some(now - 60)),
            agent("old", None, None, Some(now - team::LIVE_SECS - 1)),
            agent("never", None, None, None),
        ];
        let panes = [(7, Some("open"))];
        let open: HashSet<String> = ["open".to_string()].into();
        let (shown, ended) = sort_chats(&agents, &panes, "pipe", &open, now);
        let shown: Vec<(&str, Option<u64>)> = shown.iter().map(|(a, p)| (a.session.as_str(), *p)).collect();
        assert_eq!(shown, vec![("open", Some(7)), ("live", None)]);
        let ended: Vec<&str> = ended.iter().map(|a| a.session.as_str()).collect();
        assert_eq!(ended, vec!["old", "never"]);
    }

    #[test]
    fn finished_jobs_cut_at_five() {
        let mut jobs = vec![job("run", "running", 100, &[])];
        for i in 0..7 {
            jobs.push(job(&format!("d{i}"), "ended", 90 - i, &[]));
        }
        let (running, finished, hidden) = split_jobs(&jobs, false);
        assert_eq!(running.len(), 1);
        assert_eq!(finished.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(), vec!["d0", "d1", "d2", "d3", "d4"]);
        assert_eq!(hidden, 2);
        let (_, finished, hidden) = split_jobs(&jobs, true);
        assert_eq!((finished.len(), hidden), (7, 0));
        let (_, finished, hidden) = split_jobs(&jobs[..3], false);
        assert_eq!((finished.len(), hidden), (2, 0));
    }

    #[test]
    fn outputs_newest_first() {
        let jobs = vec![job("new", "ended", 200, &[("a.png", 1), ("b.png", 2)]), job("old", "ended", 100, &[("c.png", 3)])];
        let order: Vec<&str> = project_outputs(&jobs).iter().map(|(_, a)| a.path.as_str()).collect();
        assert_eq!(order, vec!["b.png", "a.png", "c.png"]);
    }

    #[test]
    fn unteamed_panes_skip_known_and_claimed() {
        let mut snap = Snapshot::default();
        snap.groups.push(team::Group {
            project: team::Project { id: "p".into(), name: "P".into(), roots: Vec::new() },
            agents: vec![agent("known", None, None, None)],
            jobs: Vec::new(),
            pages: Vec::new(),
        });
        let panes = [(1, Some("known")), (2, Some("loose")), (3, None), (4, Some("claimed"))];
        let claimed: HashSet<u64> = [4].into();
        assert_eq!(unteamed(&panes, &snap, &claimed), vec![2]);
    }

    #[test]
    fn fences_split_code_from_prose() {
        let body = "Here is the plan.\n\n```rust\nfn main() {}\n```\nDone.";
        assert_eq!(
            split_fences(body),
            vec![(false, "Here is the plan.".to_string()), (true, "fn main() {}".to_string()), (false, "Done.".to_string())]
        );
        assert_eq!(split_fences("plain"), vec![(false, "plain".to_string())]);
        // An unclosed fence still shows its code.
        assert_eq!(split_fences("```\nx"), vec![(true, "x".to_string())]);
        // A ``` line inside a ~~~~ fence is code; only ~~~~ (or longer) closes it.
        assert_eq!(
            split_fences("~~~~\na\n```\nb\n~~~\nc\n~~~~~\nafter"),
            vec![(true, "a\n```\nb\n~~~\nc".to_string()), (false, "after".to_string())]
        );
        // A fence with text after it does not close.
        assert_eq!(split_fences("```\nx\n```rust\n```"), vec![(true, "x\n```rust".to_string())]);
        assert!(split_fences("\n\n").is_empty());
    }

    #[test]
    fn count_line() {
        assert_eq!(counts(0, 0), "");
        assert_eq!(counts(1, 0), "1 chat live");
        assert_eq!(counts(2, 1), "2 chats live · 1 job running");
        assert_eq!(counts(0, 3), "3 jobs running");
    }

    #[test]
    fn toast_keys_split_questions_from_panes() {
        assert_eq!(question_index(0), None);
        assert_eq!(question_index(7), None);
        assert_eq!(question_index(QUESTION_KEY - 1), None);
        assert_eq!(question_index(question_key(0)), Some(0));
        assert_eq!(question_index(question_key(3)), Some(3));
        assert_eq!(question_key(0), 1 << 40);
    }

    fn question(session: Option<&str>, job: Option<&str>) -> Question {
        Question {
            id: "q1".into(),
            project: "p".into(),
            from: "claude".into(),
            session: session.map(str::to_string),
            job: job.map(str::to_string),
            question: "  Elbow or hand first?\n".into(),
            asked: Some(0),
        }
    }

    fn snapshot() -> Snapshot {
        let project = team::Project { id: "p".into(), name: "Skylark".into(), roots: Vec::new() };
        Snapshot {
            projects: vec![project.clone()],
            groups: vec![team::Group {
                project,
                agents: vec![agent("s-pipe", Some(9), Some("pipe"), None)],
                jobs: vec![job("crawl-1", "running", 1, &[])],
                pages: Vec::new(),
            }],
            questions: Vec::new(),
        }
    }

    #[test]
    fn question_goes_to_pane_then_job_then_overview() {
        let snap = snapshot();
        let panes = [(3, Some("s-live")), (9, None)];
        // The pane showing the asking session (no agent record needed).
        assert_eq!(question_target(&question(Some("s-live"), Some("crawl-1")), &snap, &panes, "pipe"), Target::Pane(3));
        // The agent's pane from this gridspace (pipe fallback, like chat rows).
        assert_eq!(question_target(&question(Some("s-pipe"), None), &snap, &panes, "pipe"), Target::Pane(9));
        assert_eq!(question_target(&question(Some("s-pipe"), None), &snap, &panes, "other"), Target::Overview);
        // No pane: the job's page, when the job is known.
        assert_eq!(question_target(&question(Some("gone"), Some("crawl-1")), &snap, &panes, "pipe"), Target::Job("crawl-1".into()));
        assert_eq!(question_target(&question(None, Some("crawl-1")), &snap, &[], "pipe"), Target::Job("crawl-1".into()));
        assert_eq!(question_target(&question(None, Some("nope")), &snap, &panes, "pipe"), Target::Overview);
        assert_eq!(question_target(&question(None, None), &snap, &panes, "pipe"), Target::Overview);
    }

    #[test]
    fn question_toast_text() {
        let snap = snapshot();
        let q = question(None, None);
        let (title, body) = question_toast(&q, project_name(&snap, &q.project));
        assert_eq!(title, "Question · Skylark");
        assert_eq!(body, "Elbow or hand first?");
        assert_eq!(project_name(&snap, "unknown"), "unknown");
        let long = Question { question: "x".repeat(400), ..q };
        assert_eq!(question_toast(&long, "p").1.chars().count(), 300);
    }

    #[test]
    fn thumbnails_decode_once_per_change() {
        let dir = std::env::temp_dir().join(format!("gridspace-thumbs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (big, small, bad, gone) = (dir.join("big.png"), dir.join("small.jpg"), dir.join("bad.png"), dir.join("gone.png"));
        ::image::RgbImage::from_pixel(1000, 750, ::image::Rgb([200, 40, 40])).save(&big).unwrap();
        ::image::RgbImage::new(100, 50).save(&small).unwrap();
        std::fs::write(&bad, b"not a picture").unwrap();
        let size = |h: &image::Handle| match h {
            image::Handle::Rgba { width, height, .. } => (*width, *height),
            _ => (0, 0),
        };

        let mut cache = ThumbCache::default();
        let paths = vec![big.clone(), small.clone(), bad.clone(), gone.clone(), big.clone()];
        let first = cache.update(&paths, 8);
        assert_eq!(first.len(), 2, "a broken or missing file gets no thumbnail");
        assert_eq!(size(&first[&big]), (320, 240));
        assert_eq!(size(&first[&small]), (100, 50), "never scaled up");
        // Unchanged files: the same handles, nothing decoded (no budget needed).
        let again = cache.update(&paths, 0);
        assert_eq!(again[&big].id(), first[&big].id());
        assert_eq!(again.len(), 2);
        // A changed file is decoded again; the others are not.
        ::image::RgbImage::from_fn(640, 640, |x, y| ::image::Rgb([x as u8, y as u8, 7])).save(&big).unwrap();
        let changed = cache.update(&paths, 8);
        assert_ne!(changed[&big].id(), first[&big].id());
        assert_eq!(size(&changed[&big]), (320, 320));
        assert_eq!(changed[&small].id(), first[&small].id());
        // Files no longer wanted are dropped.
        assert_eq!(cache.update(std::slice::from_ref(&small), 8).len(), 1);
        assert_eq!(cache.entries.len(), 1);

        // Over budget: the rest wait for the next read.
        let mut fresh = ThumbCache::default();
        let two = [big.clone(), small.clone()];
        assert_eq!(fresh.update(&two, 1).len(), 1);
        assert_eq!(fresh.update(&two, 1).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_newest_pictures_get_thumbnails() {
        let names: Vec<String> = (0..30).map(|i| format!(r"C:\out\r{i:02}.png")).collect();
        let arts: Vec<(&str, u32)> = names.iter().enumerate().map(|(i, n)| (n.as_str(), i as u32)).collect();
        let mut a = job("a", "done", 1, &arts);
        a.artifacts.push(Artifact { path: r"C:\out\clip.mp4".into(), turn: 99 });
        let exists: HashSet<PathBuf> = a.artifacts.iter().map(|x| PathBuf::from(&x.path)).collect();
        let v = newest_pictures(std::slice::from_ref(&a), &exists);
        assert_eq!(v.len(), THUMBS_MAX);
        assert_eq!(v[0], PathBuf::from(r"C:\out\r29.png"));
        assert!(!v.contains(&PathBuf::from(r"C:\out\r05.png")), "older than the newest 24");
        assert!(!v.iter().any(|p| p.extension().is_some_and(|e| e == "mp4")), "videos stay chips");
        // A missing file is skipped, not counted.
        let fewer: HashSet<PathBuf> = exists.iter().filter(|p| !p.ends_with("r29.png")).cloned().collect();
        assert_eq!(newest_pictures(std::slice::from_ref(&a), &fewer)[0], PathBuf::from(r"C:\out\r28.png"));
    }
}

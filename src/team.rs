//! Team tab data: the "team bus", a folder where Claude chats (leads) and Codex
//! jobs talk through files. The contract for those files is docs/team-tab.md;
//! this module only reads them.
//!
//! The UI calls these plain functions from its subscription tick (every ~2 s):
//! `load` re-reads only the files whose size or modified time changed since
//! the last call, and `EventTail` reads only the bytes appended to a Codex
//! events.jsonl since its last poll. Bad or half-written files are skipped
//! (the last good copy stays) and read again once they change; unknown fields
//! and event types are tolerated. Nothing here panics on file contents.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Project id for anything no project claims.
pub const OTHER: &str = "other";
/// A chat counts as live this long after its last `updated` (docs/team-tab.md).
pub const LIVE_SECS: i64 = 6 * 3600;

// ---------------------------------------------------------------- types

/// One entry of projects.json.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Path prefixes (see `project_for`).
    pub roots: Vec<String>,
}

impl Project {
    fn other() -> Self {
        Project { id: OTHER.into(), name: "Other".into(), roots: Vec::new() }
    }

    /// A project id that is used somewhere but missing from projects.json.
    fn unknown(id: &str) -> Self {
        Project { id: id.into(), name: id.into(), roots: Vec::new() }
    }
}

/// A Claude chat that joined a project (agents/<session>.json).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub session: String,
    /// `claude` (the only kind so far).
    pub kind: String,
    pub project: String,
    pub doing: Option<String>,
    pub pane: Option<u64>,
    pub gridspace_pipe: Option<String>,
    /// Unix seconds.
    pub updated: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Media {
    Image,
    Video,
    Other,
}

/// A file from a Codex report's ARTIFACTS section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub path: String,
    /// Turn that produced it (0 = unknown).
    pub turn: u32,
}

impl Artifact {
    /// Picture, video or something else, by extension.
    pub fn media(&self) -> Media {
        let name = self.path.rsplit(['\\', '/']).next().unwrap_or("");
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tga" | "tif" | "tiff" => Media::Image,
            "mp4" | "webm" | "mov" | "mkv" | "avi" | "m4v" => Media::Video,
            _ => Media::Other,
        }
    }
}

/// A Codex job (jobs/<id>/meta.json).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub to: String,
    /// `job` or `review`.
    pub kind: String,
    pub cwd: String,
    pub sandbox: String,
    /// Unix seconds.
    pub created: Option<i64>,
    /// meta's `project`; for older jobs without one, from `cwd` via projects.json.
    pub project: String,
    /// Claude session that sent it.
    pub lead: Option<String>,
    /// meta's `title`; else brief.md's first `# ` heading or first line (80 chars); else the id.
    pub title: String,
    /// Current/last turn, 1-based (0 if not started).
    pub turn: u32,
    /// `new` / `running` / `ended` / `failed` / `died` (others kept as written).
    pub state: String,
    /// From the report's STATUS line: `done` / `blocked` / `question` / `no-status-line` / `error`.
    pub status: Option<String>,
    /// Codex thread id.
    pub session: Option<String>,
    pub pid: Option<u64>,
    pub started: Option<i64>,
    pub ended: Option<i64>,
    /// As written (a number, or text such as "ECHO is off.").
    pub exit: Option<String>,
    pub artifacts: Vec<Artifact>,
    /// The job's folder.
    pub dir: PathBuf,
}

impl Job {
    /// events.jsonl of the current turn.
    pub fn events_path(&self) -> PathBuf {
        self.turn_events_path(self.turn.max(1))
    }

    pub fn turn_events_path(&self, turn: u32) -> PathBuf {
        self.dir.join(format!("turn-{turn}")).join("events.jsonl")
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state.as_str(), "new" | "running")
    }
}

/// A page Claude published (projects/<project>/pages.jsonl, last line per url).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub url: String,
    pub by: Option<String>,
    pub session: Option<String>,
    pub updated: Option<i64>,
    pub project: String,
}

/// An unanswered question for the owner (inbox-<owner>/<id>.json).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub project: String,
    pub from: String,
    /// The asking chat (for jumping to its pane).
    pub session: Option<String>,
    pub job: Option<String>,
    pub question: String,
    pub asked: Option<i64>,
}

/// One project's team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub project: Project,
    /// Newest `updated` first.
    pub agents: Vec<Agent>,
    /// Newest `created` first.
    pub jobs: Vec<Job>,
    /// Newest `updated` first.
    pub pages: Vec<Page>,
}

impl Group {
    fn new(project: Project) -> Self {
        Group { project, agents: Vec::new(), jobs: Vec::new(), pages: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.agents.is_empty() && self.jobs.is_empty() && self.pages.is_empty()
    }
}

/// Everything the Team tab shows, from one `load`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub projects: Vec<Project>,
    /// Every project of projects.json in its order (also when empty), then
    /// ids missing from projects.json (by id), then Other when it has anything.
    pub groups: Vec<Group>,
    /// Unanswered only, newest first.
    pub questions: Vec<Question>,
}

impl Snapshot {
    pub fn job(&self, id: &str) -> Option<&Job> {
        self.groups.iter().flat_map(|g| &g.jobs).find(|j| j.id == id)
    }

    pub fn agent(&self, session: &str) -> Option<&Agent> {
        self.groups.iter().flat_map(|g| &g.agents).find(|a| a.session == session)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Claude,
    Codex,
    System,
}

/// One section of a job's thread.md.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub who: Who,
    /// The header without its time, e.g. `Claude → Codex (brief)` (the whole
    /// header when it has no readable time).
    pub header: String,
    /// Unix seconds.
    pub time: Option<i64>,
    /// Markdown, leading blank lines and trailing whitespace removed.
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// thread / turn started
    Start,
    Thinking,
    Command,
    Change,
    Tool,
    Search,
    Todo,
    Said,
    /// turn completed (with token usage)
    Done,
    Error,
    /// An event or item type this version does not know; `text` is the raw type.
    Unknown,
}

/// One line of Codex's live progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub kind: StepKind,
    /// Short and one line, e.g. "ran `git status` (exit 0)".
    pub text: String,
    /// Codex item id; later events for the same item replace this step.
    pub item: Option<String>,
    /// From item.started / item.updated: still going.
    pub running: bool,
}

// ---------------------------------------------------------------- rules

/// The project a path belongs to: the one whose root is the longest
/// case-insensitive plain string prefix (`/` read as `\`); else `other`.
pub fn project_for<'a>(projects: &'a [Project], path: &str) -> &'a str {
    let path = norm_path(path);
    let mut best: Option<(&'a str, usize)> = None;
    for p in projects {
        for root in &p.roots {
            let root = norm_path(root);
            if !root.is_empty() && path.starts_with(&root) && best.is_none_or(|(_, n)| root.len() > n) {
                best = Some((&p.id, root.len()));
            }
        }
    }
    best.map_or(OTHER, |(id, _)| id)
}

fn norm_path(s: &str) -> String {
    s.trim().replace('/', "\\").to_lowercase()
}

/// A chat is live when its session is in an open pane, or it reported in
/// the last 6 hours. `now` in unix seconds.
pub fn is_live(agent: &Agent, open_sessions: &HashSet<String>, now: i64) -> bool {
    open_sessions.contains(&agent.session) || agent.updated.is_some_and(|u| now - u < LIVE_SECS)
}

pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// ISO 8601 UTC to unix seconds. Takes `2026-12-14T03:04:05Z` and the older
/// `2026-12-14 03:04:05Z`, plus fractions of a second, a `+hh:mm` offset or
/// no zone (read as UTC).
pub fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || !s.is_char_boundary(19) {
        return None;
    }
    let digits = |from: usize, to: usize| -> Option<i64> {
        let part = &b[from..to];
        if part.iter().all(u8::is_ascii_digit) {
            std::str::from_utf8(part).ok()?.parse().ok()
        } else {
            None
        }
    };
    if b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let (h, mi, sec) = (digits(11, 13)?, digits(14, 16)?, digits(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return None;
        }
        rest = &frac[n..];
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hm = rest[1..].replace(':', "");
            if hm.len() != 4 || !hm.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let (oh, om): (i64, i64) = (hm[..2].parse().ok()?, hm[2..].parse().ok()?);
            sign * (oh * 3600 + om * 60)
        }
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A job title from its brief: the first `# ` heading, else the first
/// non-empty line, at most 80 characters.
pub fn title_from_brief(brief: &str) -> Option<String> {
    let heading = brief.lines().find_map(|l| l.strip_prefix("# ")).map(str::trim).filter(|t| !t.is_empty());
    let line = heading.or_else(|| {
        brief.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty())
    })?;
    Some(clip(line, 80))
}

// ---------------------------------------------------------------- load

/// Size + modified time: a file is read again only when one changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

struct Entry<T> {
    stamp: Stamp,
    /// Last good parse.
    value: Option<T>,
    seen: bool,
}

struct FileCache<T> {
    map: HashMap<PathBuf, Entry<T>>,
    /// Files read so far (for tests).
    reads: usize,
}

impl<T> Default for FileCache<T> {
    fn default() -> Self {
        FileCache { map: HashMap::new(), reads: 0 }
    }
}

impl<T: Clone> FileCache<T> {
    /// The parsed file, read again only if it changed. When the new contents
    /// do not parse (half-written), the last good value stays and the file is
    /// read again once it changes. A file that cannot be opened is retried on
    /// the next call.
    fn get(&mut self, path: &Path, parse: impl FnOnce(&str) -> Option<T>) -> Option<T> {
        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        let stamp = Stamp { len: meta.len(), modified: meta.modified().ok() };
        if let Some(e) = self.map.get_mut(path) {
            e.seen = true;
            if e.stamp == stamp {
                return e.value.clone();
            }
        }
        let Ok(bytes) = std::fs::read(path) else {
            return self.map.get(path).and_then(|e| e.value.clone());
        };
        self.reads += 1;
        let text = String::from_utf8_lossy(&bytes);
        let parsed = parse(text.strip_prefix('\u{feff}').unwrap_or(&text));
        let e = self.map.entry(path.to_path_buf()).or_insert(Entry { stamp, value: None, seen: true });
        e.stamp = stamp;
        e.seen = true;
        if parsed.is_some() {
            e.value = parsed;
        }
        e.value.clone()
    }

    /// Forgets files not asked for since the last sweep (deleted ones).
    fn sweep(&mut self) {
        self.map.retain(|_, e| std::mem::replace(&mut e.seen, false));
    }
}

/// Parsed team-bus files, kept between polls. One per team folder in use.
#[derive(Default)]
pub struct Cache {
    projects: FileCache<Vec<Project>>,
    agents: FileCache<Agent>,
    jobs: FileCache<Job>,
    pages: FileCache<Vec<Page>>,
    /// Inner None = answered.
    questions: FileCache<Option<Question>>,
}

impl Cache {
    pub fn load(&mut self, dir: &Path) -> Snapshot {
        let projects = self.projects.get(&dir.join("projects.json"), parse_projects).unwrap_or_default();

        let mut agents = Vec::new();
        for path in files(&dir.join("agents"), "json") {
            let stem = file_stem(&path);
            agents.extend(self.agents.get(&path, |t| parse_agent(t, &stem)));
        }

        let mut jobs = Vec::new();
        for job_dir in subdirs(&dir.join("jobs")) {
            if let Some(mut job) = self.jobs.get(&job_dir.join("meta.json"), |t| parse_job(t, &job_dir)) {
                if job.project.is_empty() {
                    job.project = project_for(&projects, &job.cwd).to_string();
                }
                jobs.push(job);
            }
        }

        let mut pages = Vec::new();
        for project_dir in subdirs(&dir.join("projects")) {
            let id = file_name(&project_dir);
            pages.extend(self.pages.get(&project_dir.join("pages.jsonl"), |t| Some(parse_pages(t, &id))).unwrap_or_default());
        }

        let mut questions = Vec::new();
        for inbox in subdirs(dir).into_iter().filter(|d| is_owner_inbox(&file_name(d))) {
            for path in files(&inbox, "json") {
                let stem = file_stem(&path);
                questions.extend(self.questions.get(&path, |t| parse_question(t, &stem)).flatten());
            }
        }

        self.projects.sweep();
        self.agents.sweep();
        self.jobs.sweep();
        self.pages.sweep();
        self.questions.sweep();
        build(projects, agents, jobs, pages, questions)
    }
}

/// `inbox-<owner>` holds questions for the person; the agents' own inboxes
/// hold messages between them.
fn is_owner_inbox(dir_name: &str) -> bool {
    dir_name.starts_with("inbox-") && !matches!(dir_name, "inbox-claude" | "inbox-codex")
}

/// Reads the team folder `dir`, re-reading only files that
/// changed since the last call (a process-wide `Cache`).
pub fn load(dir: &Path) -> Snapshot {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    cache.load(dir)
}

fn build(projects: Vec<Project>, agents: Vec<Agent>, jobs: Vec<Job>, pages: Vec<Page>, mut questions: Vec<Question>) -> Snapshot {
    let mut groups: Vec<Group> = projects.iter().cloned().map(Group::new).collect();
    let known = groups.len();
    fn slot(groups: &mut Vec<Group>, id: &str) -> usize {
        let id = if id.trim().is_empty() { OTHER } else { id };
        if let Some(i) = groups.iter().position(|g| g.project.id == id) {
            return i;
        }
        groups.push(Group::new(if id == OTHER { Project::other() } else { Project::unknown(id) }));
        groups.len() - 1
    }
    for a in agents {
        let i = slot(&mut groups, &a.project);
        groups[i].agents.push(a);
    }
    for j in jobs {
        let i = slot(&mut groups, &j.project);
        groups[i].jobs.push(j);
    }
    for p in pages {
        let i = slot(&mut groups, &p.project);
        groups[i].pages.push(p);
    }
    groups[known..].sort_by(|a, b| {
        (a.project.id == OTHER).cmp(&(b.project.id == OTHER)).then_with(|| a.project.id.cmp(&b.project.id))
    });
    for g in &mut groups {
        g.agents.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.session.cmp(&b.session)));
        g.jobs.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.id.cmp(&a.id)));
        g.pages.sort_by(|a, b| b.updated.cmp(&a.updated));
    }
    questions.sort_by(|a, b| b.asked.cmp(&a.asked).then_with(|| b.id.cmp(&a.id)));
    Snapshot { projects, groups, questions }
}

fn parse_projects(text: &str) -> Option<Vec<Project>> {
    let v: Value = serde_json::from_str(text).ok()?;
    let list = v.as_array()?;
    Some(
        list.iter()
            .filter_map(|p| {
                let id = s(p, "id")?;
                let roots = p
                    .get("roots")
                    .and_then(Value::as_array)
                    .map(|r| r.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                Some(Project { name: s(p, "name").unwrap_or_else(|| id.clone()), roots, id })
            })
            .collect(),
    )
}

fn parse_agent(text: &str, stem: &str) -> Option<Agent> {
    let v = object(text)?;
    Some(Agent {
        session: s(&v, "session").unwrap_or_else(|| stem.to_string()),
        kind: s(&v, "kind").unwrap_or_else(|| "claude".into()),
        project: s(&v, "project").unwrap_or_else(|| OTHER.into()),
        doing: s(&v, "doing"),
        pane: u(&v, "pane"),
        gridspace_pipe: s(&v, "gridspace_pipe"),
        updated: t(&v, "updated"),
    })
}

/// `project` stays empty when meta has none; `load` fills it from `cwd`
/// (projects.json may change while the meta does not).
fn parse_job(text: &str, dir: &Path) -> Option<Job> {
    let v = object(text)?;
    let id = s(&v, "id").unwrap_or_else(|| file_name(dir));
    let title = s(&v, "title")
        .or_else(|| std::fs::read(dir.join("brief.md")).ok().and_then(|b| title_from_brief(&String::from_utf8_lossy(&b))))
        .unwrap_or_else(|| id.clone());
    let artifacts = v
        .get("artifacts")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|a| match a {
                    Value::String(p) => Some(Artifact { path: p.clone(), turn: 0 }),
                    _ => Some(Artifact { path: s(a, "path")?, turn: u(a, "turn").map_or(0, to_u32) }),
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Job {
        to: s(&v, "to").unwrap_or_else(|| "codex".into()),
        kind: s(&v, "kind").unwrap_or_else(|| "job".into()),
        cwd: s(&v, "cwd").unwrap_or_default(),
        sandbox: s(&v, "sandbox").unwrap_or_default(),
        created: t(&v, "created"),
        project: s(&v, "project").unwrap_or_default(),
        lead: s(&v, "lead"),
        title,
        turn: u(&v, "turn").map_or(0, to_u32),
        state: s(&v, "state").unwrap_or_else(|| "new".into()),
        status: s(&v, "status"),
        session: s(&v, "session"),
        pid: u(&v, "pid"),
        started: t(&v, "started"),
        ended: t(&v, "ended"),
        exit: s(&v, "exit"),
        artifacts,
        dir: dir.to_path_buf(),
        id,
    })
}

/// Same url again = an update: the last line wins. Unreadable lines are skipped.
fn parse_pages(text: &str, project: &str) -> Vec<Page> {
    let mut pages: Vec<Page> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for line in text.lines() {
        let Some(v) = object(line) else { continue };
        let Some(url) = s(&v, "url") else { continue };
        let page = Page {
            title: s(&v, "title").unwrap_or_else(|| url.clone()),
            by: s(&v, "by"),
            session: s(&v, "session"),
            updated: t(&v, "updated"),
            project: project.to_string(),
            url,
        };
        match at.get(&page.url) {
            Some(&i) => pages[i] = page,
            None => {
                at.insert(page.url.clone(), pages.len());
                pages.push(page);
            }
        }
    }
    pages
}

/// Some(None) = answered; None = unreadable.
fn parse_question(text: &str, stem: &str) -> Option<Option<Question>> {
    let v = object(text)?;
    let answered = match v.get("answered") {
        None | Some(Value::Null) => false,
        Some(Value::String(x)) => !x.trim().is_empty(),
        Some(Value::Bool(b)) => *b,
        Some(_) => true,
    };
    if answered {
        return Some(None);
    }
    Some(Some(Question {
        id: s(&v, "id").unwrap_or_else(|| stem.to_string()),
        project: s(&v, "project").unwrap_or_else(|| OTHER.into()),
        from: s(&v, "from").unwrap_or_else(|| "claude".into()),
        session: s(&v, "session"),
        job: s(&v, "job"),
        question: s(&v, "question")?,
        asked: t(&v, "asked"),
    }))
}

fn object(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text).ok().filter(Value::is_object)
}

/// A field as trimmed text (numbers and booleans written out); None when
/// missing, null or blank.
fn s(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(x) if !x.trim().is_empty() => Some(x.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn u(v: &Value, key: &str) -> Option<u64> {
    match v.get(key)? {
        Value::Number(n) => n.as_u64(),
        Value::String(x) => x.trim().parse().ok(),
        _ => None,
    }
}

fn i(v: &Value, key: &str) -> Option<i64> {
    match v.get(key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(x) => x.trim().parse().ok(),
        _ => None,
    }
}

fn t(v: &Value, key: &str) -> Option<i64> {
    parse_time(v.get(key)?.as_str()?)
}

fn to_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn file_stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Files in `dir` with extension `ext`, by name.
fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Folders in `dir`, by name.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

// ---------------------------------------------------------------- thread

/// A job's conversation (jobs/<id>/thread.md), one message per sender
/// header (`## Claude → Codex · <time>`) outside fenced code. The `# Job …` preamble is left out. Missing file or a
/// job id that is not a plain folder name: no messages.
pub fn thread(dir: &Path, job_id: &str) -> Vec<Message> {
    if job_id.is_empty() || job_id == "." || job_id == ".." || job_id.contains(['/', '\\', ':']) {
        return Vec::new();
    }
    match std::fs::read(dir.join("jobs").join(job_id).join("thread.md")) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            parse_thread(text.strip_prefix('\u{feff}').unwrap_or(&text))
        }
        Err(_) => Vec::new(),
    }
}

fn parse_thread(text: &str) -> Vec<Message> {
    let mut out = Vec::new();
    let mut current: Option<(&str, Vec<&str>)> = None;
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        match fence {
            None => {
                if let Some(header) = line.strip_prefix("## ").filter(|h| is_sender_header(h)) {
                    if let Some((h, body)) = current.take() {
                        out.push(message(h, &body));
                    }
                    current = Some((header.trim(), Vec::new()));
                    continue;
                }
                if let Some((ch, n, _)) = fence_marker(line) {
                    fence = Some((ch, n));
                }
            }
            Some((ch, n)) => {
                if let Some((c, m, rest)) = fence_marker(line) {
                    if c == ch && m >= n && rest.trim().is_empty() {
                        fence = None;
                    }
                }
            }
        }
        if let Some((_, body)) = current.as_mut() {
            body.push(line);
        }
    }
    if let Some((h, body)) = current {
        out.push(message(h, &body));
    }
    out
}

/// A `## ` line team.js wrote: `Claude → Codex…`, `Codex → Claude…` or
/// `system`, then ` · <time>`. Any other `## ` line (a heading inside a brief
/// or a result, even `## Codex pane status · tests`) is body text.
fn is_sender_header(header: &str) -> bool {
    let Some((label, _)) = header.rsplit_once(" · ") else { return false };
    let low = label.trim().to_lowercase();
    low.starts_with("claude → codex") || low.starts_with("codex → claude") || low == "system"
}

/// Most characters of one message kept for the job page; the rest is cut
/// with a note (the view redraws every message each frame).
const MAX_MESSAGE_CHARS: usize = 20_000;

/// `body` cut to `MAX_MESSAGE_CHARS`, with a note saying how much was left out.
fn cut_body(body: String) -> String {
    match body.char_indices().nth(MAX_MESSAGE_CHARS) {
        None => body,
        Some((at, _)) => {
            let more = body[at..].chars().count();
            format!("{}\n\n… ({more} more characters in thread.md)", &body[..at])
        }
    }
}

/// A code fence line (``` or ~~~, at most 3 spaces in): its character, its
/// length and what follows.
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let ch = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = rest.chars().take_while(|c| *c == ch).count();
    (n >= 3).then(|| (ch, n, &rest[n..]))
}

fn message(header: &str, body: &[&str]) -> Message {
    let (label, time) = match header.rsplit_once(" · ") {
        Some((label, when)) => match parse_time(when) {
            Some(ts) => (label.trim(), Some(ts)),
            None => (header, None),
        },
        None => (header, None),
    };
    let low = label.to_lowercase();
    let who = if low.starts_with("claude") {
        Who::Claude
    } else if low.starts_with("codex") {
        Who::Codex
    } else {
        Who::System
    };
    let body: Vec<&str> = body.iter().copied().skip_while(|l| l.trim().is_empty()).collect();
    Message { who, header: label.to_string(), time, body: cut_body(body.join("\n").trim_end().to_string()) }
}

// ---------------------------------------------------------------- events

/// Most bytes one poll reads; the rest waits for the next poll.
const MAX_POLL_BYTES: u64 = 8 << 20;
/// Longest partial line kept waiting for its newline. A longer one is
/// dropped, up to and including its newline (no Codex event is that big).
const MAX_PARTIAL_BYTES: usize = 4 << 20;
/// Steps kept (the oldest go first); a job page shows recent work.
pub const MAX_STEPS: usize = 500;

/// Follows one Codex events.jsonl, reading only what was appended since the
/// last poll. A partial last line waits in a buffer until its newline comes.
pub struct EventTail {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    /// Skipping the rest of an over-long line, up to its newline.
    discarding: bool,
    steps: Vec<Step>,
    /// Item id -> its step in `steps`.
    index: HashMap<String, usize>,
}

impl EventTail {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        EventTail {
            path: path.into(),
            offset: 0,
            partial: Vec::new(),
            discarding: false,
            steps: Vec::new(),
            index: HashMap::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The last `MAX_STEPS` steps, one per Codex item (an item's later events
    /// replace its step in place) plus one per other event.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Reads new bytes and returns a step per new complete line, in order
    /// (unreadable lines are skipped). Empty when nothing changed or the file
    /// does not exist yet. A file that got shorter is read again from the start.
    pub fn poll(&mut self) -> Vec<Step> {
        let Ok(mut file) = std::fs::File::open(&self.path) else { return Vec::new() };
        let Ok(len) = file.metadata().map(|m| m.len()) else { return Vec::new() };
        if len < self.offset {
            *self = EventTail::new(std::mem::take(&mut self.path));
        }
        if len == self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::new();
        if (&mut file).take(MAX_POLL_BYTES).read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        self.offset += buf.len() as u64;
        let mut chunk: &[u8] = &buf;
        if self.discarding {
            let Some(nl) = chunk.iter().position(|b| *b == b'\n') else { return Vec::new() };
            self.discarding = false;
            chunk = &chunk[nl + 1..];
        }
        self.partial.extend_from_slice(chunk);
        let complete = match self.partial.iter().rposition(|b| *b == b'\n') {
            Some(end) => {
                let rest = self.partial.split_off(end + 1);
                std::mem::replace(&mut self.partial, rest)
            }
            None => Vec::new(),
        };
        if self.partial.len() > MAX_PARTIAL_BYTES {
            self.partial = Vec::new();
            self.discarding = true;
        }

        let mut out = Vec::new();
        for raw in complete.split(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(raw);
            // A BOM (PowerShell-written files) would hide the first event.
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() {
                continue;
            }
            let Some(step) = step_from_line(line) else { continue };
            let existing = step.item.as_ref().and_then(|id| self.index.get(id).copied());
            match existing {
                Some(i) => self.steps[i] = step.clone(),
                None => {
                    if let Some(id) = &step.item {
                        self.index.insert(id.clone(), self.steps.len());
                    }
                    self.steps.push(step.clone());
                }
            }
            out.push(step);
        }
        if self.steps.len() > MAX_STEPS {
            let cut = self.steps.len() - MAX_STEPS;
            self.steps.drain(..cut);
            self.index.retain(|_, i| *i >= cut);
            for i in self.index.values_mut() {
                *i -= cut;
            }
        }
        out
    }
}

fn step_from_line(line: &str) -> Option<Step> {
    let v = object(line)?;
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("(no type)");
    let plain = |kind, text: String| Some(Step { kind, text: clip(&text, 160), item: None, running: false });
    match ty {
        "thread.started" => plain(StepKind::Start, "started".into()),
        "turn.started" => plain(StepKind::Start, "turn started".into()),
        "turn.completed" => plain(StepKind::Done, usage_text(v.get("usage"))),
        "turn.failed" => {
            let msg = v.get("error").and_then(|e| s(e, "message")).unwrap_or_default();
            plain(StepKind::Error, format!("turn failed: {}", first_line(&msg)))
        }
        "error" => plain(StepKind::Error, format!("error: {}", first_line(&s(&v, "message").unwrap_or_default()))),
        "item.started" | "item.updated" | "item.completed" => match v.get("item").filter(|i| i.is_object()) {
            Some(item) => Some(item_step(item, ty != "item.completed")),
            None => plain(StepKind::Unknown, ty.to_string()),
        },
        other => plain(StepKind::Unknown, other.to_string()),
    }
}

fn item_step(item: &Value, running: bool) -> Step {
    let text_of = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("");
    let status = s(item, "status").unwrap_or_default();
    let failed = matches!(status.as_str(), "failed" | "declined");
    let ty = item.get("type").and_then(Value::as_str).unwrap_or("item");
    let (kind, text) = match ty {
        "agent_message" => (StepKind::Said, format!("said: {}", first_line(text_of("text")))),
        "reasoning" => (StepKind::Thinking, format!("thinking: {}", first_line(text_of("text")).trim_matches('*').trim())),
        "command_execution" => {
            let cmd = clip(first_line(&unwrap_shell(text_of("command"))), 100);
            let text = match i(item, "exit_code") {
                Some(code) => format!("ran `{cmd}` (exit {code})"),
                None if running => format!("running `{cmd}`"),
                None if status.is_empty() => format!("ran `{cmd}`"),
                None => format!("ran `{cmd}` ({status})"),
            };
            (StepKind::Command, text)
        }
        "file_change" => {
            let changes: Vec<(String, String)> = item
                .get("changes")
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(|c| Some((s(c, "path")?, s(c, "kind").unwrap_or_default()))).collect())
                .unwrap_or_default();
            let mut text = match changes.as_slice() {
                [] => "changed files".to_string(),
                [(path, kind)] => {
                    let verb = match kind.as_str() {
                        "add" => "added",
                        "delete" => "deleted",
                        _ => "changed",
                    };
                    format!("{verb} {path}")
                }
                many => {
                    let names: Vec<&str> = many.iter().map(|(p, _)| p.rsplit(['\\', '/']).next().unwrap_or(p)).collect();
                    format!("changed {} files: {}", many.len(), names.join(", "))
                }
            };
            if failed {
                text.push_str(&format!(" ({status})"));
            }
            (StepKind::Change, text)
        }
        "mcp_tool_call" => {
            let mut text = format!("used {}/{}", text_of("server"), text_of("tool"));
            if failed {
                text.push_str(&format!(" ({status})"));
            }
            (StepKind::Tool, text)
        }
        "web_search" => (StepKind::Search, format!("searched: {}", first_line(text_of("query")))),
        "todo_list" => {
            let items = item.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let done = items.iter().filter(|x| x.get("completed").and_then(Value::as_bool) == Some(true)).count();
            let next = items.iter().find(|x| x.get("completed").and_then(Value::as_bool) != Some(true)).and_then(|x| s(x, "text"));
            let text = match next {
                Some(next) => format!("todo {done} of {}: next {}", items.len(), first_line(&next)),
                None => format!("todo {done} of {}", items.len()),
            };
            (StepKind::Todo, text)
        }
        "error" => (StepKind::Error, format!("error: {}", first_line(text_of("message")))),
        other => (StepKind::Unknown, other.to_string()),
    };
    Step { kind, text: clip(&text, 160), item: s(item, "id"), running }
}

/// "turn done · 24.8k in (24.4k cached) · 1.2k out"
fn usage_text(usage: Option<&Value>) -> String {
    let Some(usage) = usage else { return "turn done".into() };
    let mut text = "turn done".to_string();
    if let Some(n) = u(usage, "input_tokens") {
        text.push_str(&format!(" · {} in", tokens(n)));
        if let Some(c) = u(usage, "cached_input_tokens").filter(|c| *c > 0) {
            text.push_str(&format!(" ({} cached)", tokens(c)));
        }
    }
    if let Some(n) = u(usage, "output_tokens") {
        text.push_str(&format!(" · {} out", tokens(n)));
    }
    text
}

fn tokens(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{:.1}k", n as f64 / 1000.0)
    }
}

/// `"…\powershell.exe" -Command 'git status'` -> `git status` (also pwsh,
/// cmd /c and bash/sh -c/-lc); anything else unchanged.
fn unwrap_shell(cmd: &str) -> String {
    let cmd = cmd.trim();
    let (exe, rest) = match cmd.strip_prefix('"') {
        Some(r) => match r.split_once('"') {
            Some(parts) => parts,
            None => return cmd.to_string(),
        },
        None => cmd.split_once(' ').unwrap_or((cmd, "")),
    };
    let exe = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_ascii_lowercase();
    let exe = exe.strip_suffix(".exe").unwrap_or(&exe);
    if !matches!(exe, "powershell" | "pwsh" | "cmd" | "bash" | "sh" | "zsh") {
        return cmd.to_string();
    }
    let rest = format!(" {}", rest.trim_start());
    let low = rest.to_ascii_lowercase();
    for flag in [" -command ", " -lc ", " -c ", " /c "] {
        if let Some(at) = low.find(flag) {
            let inner = rest[at + flag.len()..].trim();
            for q in ['\'', '"'] {
                if inner.len() >= 2 && inner.starts_with(q) && inner.ends_with(q) {
                    return inner[1..inner.len() - 1].to_string();
                }
            }
            return inner.to_string();
        }
    }
    cmd.to_string()
}

fn first_line(s: &str) -> &str {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("")
}

/// At most `max` characters, `…` when cut.
fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("team")
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &target);
            } else {
                std::fs::copy(e.path(), &target).unwrap();
            }
        }
    }

    /// A private copy of the fixtures (for tests that change files).
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gridspace-team-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&fixtures(), &dir);
        dir
    }

    fn ts(s: &str) -> i64 {
        parse_time(s).unwrap()
    }

    fn ids<'a>(jobs: &'a [Job]) -> Vec<&'a str> {
        jobs.iter().map(|j| j.id.as_str()).collect()
    }

    #[test]
    fn both_time_formats_parse() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("2000-01-01T00:00:00Z"), Some(946_684_800));
        assert_eq!(parse_time("2026-12-14T03:04:05Z"), Some(1_797_217_445));
        assert_eq!(parse_time("2026-12-14 03:04:05Z"), Some(1_797_217_445));
        assert_eq!(parse_time("2026-12-14T03:04:05.123Z"), Some(1_797_217_445));
        assert_eq!(parse_time("2026-12-14T03:04:05"), Some(1_797_217_445));
        assert_eq!(parse_time("2026-12-14T13:04:05+10:00"), Some(1_797_217_445));
        assert_eq!(parse_time("2026-12-14T03:04:05Q"), None);
        assert_eq!(parse_time("2026-13-14T03:04:05Z"), None);
        assert_eq!(parse_time("yesterday"), None);
        assert_eq!(parse_time("2026-12-14T0é:04:05Z"), None);
    }

    #[test]
    fn path_to_project_is_longest_case_insensitive_prefix() {
        let p = |id: &str, roots: &[&str]| Project { id: id.into(), name: id.into(), roots: roots.iter().map(|r| r.to_string()).collect() };
        let projects = vec![
            p("work", &[r"C:\work"]),
            p("skylark", &[r"C:\work\games\Skylark", r"C:\work\games\Shared-Assets"]),
            p("empty", &[""]),
        ];
        assert_eq!(project_for(&projects, r"C:\work\games\Skylark\Source\x.cpp"), "skylark");
        assert_eq!(project_for(&projects, r"c:/work/games/shared-assets/lantern"), "skylark");
        // Plain string prefix on purpose: a worktree next to the root counts.
        assert_eq!(project_for(&projects, r"C:\work\games\Skylark-wt\x"), "skylark");
        assert_eq!(project_for(&projects, r"C:\work\tools"), "work");
        assert_eq!(project_for(&projects, r"D:\elsewhere"), OTHER);
        assert_eq!(project_for(&[], r"C:\work"), OTHER);
    }

    #[test]
    fn liveness_is_open_pane_or_under_six_hours() {
        let agent = |updated: Option<&str>| Agent {
            session: "s1".into(),
            kind: "claude".into(),
            project: "skylark".into(),
            doing: None,
            pane: None,
            gridspace_pipe: None,
            updated: updated.map(ts),
        };
        let now = ts("2026-12-14T12:00:00Z");
        let none = HashSet::new();
        let open: HashSet<String> = ["s1".to_string()].into();
        assert!(is_live(&agent(Some("2026-12-14T06:00:01Z")), &none, now));
        assert!(!is_live(&agent(Some("2026-12-14T06:00:00Z")), &none, now));
        assert!(!is_live(&agent(None), &none, now));
        assert!(is_live(&agent(Some("2026-12-01T00:00:00Z")), &open, now));
        assert!(is_live(&agent(None), &open, now));
    }

    #[test]
    fn fixture_snapshot_groups_and_sorts() {
        let snap = Cache::default().load(&fixtures());
        assert_eq!(snap.projects.len(), 3);
        let order: Vec<&str> = snap.groups.iter().map(|g| g.project.id.as_str()).collect();
        assert_eq!(order, ["skylark", "gridspace", "website"], "known projects in file order, Other only when used");
        let skylark = &snap.groups[0];
        let gridspace = &snap.groups[1];
        assert!(snap.groups[2].is_empty());

        // Agents: the garbage file is skipped; unknown fields are fine.
        assert_eq!(skylark.agents.len(), 1);
        let live = &skylark.agents[0];
        assert_eq!((live.session.as_str(), live.pane, live.updated), ("s-live", Some(3), Some(ts("2026-12-14T03:00:00Z"))));
        assert_eq!(live.gridspace_pipe.as_deref(), Some(r"\\.\pipe\gridspace-12345"));
        assert_eq!(gridspace.agents[0].session, "s-stale");
        let now = ts("2026-12-14T05:00:00Z");
        assert!(is_live(live, &HashSet::new(), now));
        assert!(!is_live(&gridspace.agents[0], &HashSet::new(), now));

        // Jobs newest first; the half-written meta.json is skipped.
        assert_eq!(ids(&skylark.jobs), ["review-2", "crawl-1"]);
        assert_eq!(ids(&gridspace.jobs), ["old-1", "tab-1"]);
        assert!(snap.job("broken-1").is_none());
        let crawl = snap.job("crawl-1").unwrap();
        assert_eq!((crawl.title.as_str(), crawl.state.as_str(), crawl.turn, crawl.status.clone()), ("Side crawl, round 1", "running", 2, None));
        assert_eq!(crawl.lead.as_deref(), Some("s-live"));
        assert_eq!(crawl.artifacts.len(), 2);
        assert_eq!((crawl.artifacts[0].turn, crawl.artifacts[0].media()), (1, Media::Image));
        assert_eq!((crawl.artifacts[1].turn, crawl.artifacts[1].media()), (2, Media::Video));
        assert!(crawl.events_path().ends_with(Path::new("crawl-1").join("turn-2").join("events.jsonl")));
        assert!(crawl.is_running());
        // Old format: no project (from cwd, lower case with slashes), no title
        // (brief's first `# ` heading), times with a space.
        let old = snap.job("old-1").unwrap();
        assert_eq!((old.project.as_str(), old.title.as_str()), ("gridspace", "Draw the tab icons"));
        assert_eq!(old.created, Some(ts("2026-12-14T02:10:41Z")));
        assert_eq!((old.lead.clone(), old.artifacts.len(), old.exit.as_deref()), (None, 0, Some("0")));
        assert_eq!(snap.job("tab-1").unwrap().exit.as_deref(), Some("ECHO is off."));
        assert_eq!(snap.job("review-2").unwrap().exit.as_deref(), Some("0"));

        // Pages: last line per url wins; the half-written last line is skipped.
        let pages: Vec<(&str, &str)> = skylark.pages.iter().map(|p| (p.title.as_str(), p.url.as_str())).collect();
        assert_eq!(pages, [("Skylark status v2", "https://claude.ai/artifact/aaa"), ("Crawl recap", "https://claude.ai/artifact/bbb")]);

        // Only the unanswered question.
        assert_eq!(snap.questions.len(), 1);
        let q = &snap.questions[0];
        assert_eq!((q.id.as_str(), q.job.as_deref(), q.session.as_deref()), ("20261214-030405-skylark", Some("crawl-1"), Some("s-live")));
        assert!(q.question.starts_with("Side crawl"));
    }

    #[test]
    fn cache_rereads_only_changed_files() {
        let dir = scratch("cache");
        let mut cache = Cache::default();
        let first = cache.load(&dir);
        assert_eq!(cache.jobs.reads, 5, "4 jobs + the half-written one");
        assert_eq!(cache.load(&dir), first);
        assert_eq!(cache.jobs.reads, 5, "nothing changed: no meta.json read");

        // One meta.json changes: only it is read again.
        let meta = dir.join("jobs").join("tab-1").join("meta.json");
        let text = std::fs::read_to_string(&meta).unwrap().replace("\"failed\"", "\"running\"");
        std::fs::write(&meta, text).unwrap();
        let snap = cache.load(&dir);
        assert_eq!(cache.jobs.reads, 6);
        assert_eq!(snap.job("tab-1").unwrap().state, "running");

        // Half-written over a good file: the last good copy stays.
        std::fs::write(&meta, "{\"id\": \"tab-1\", \"sta").unwrap();
        let snap = cache.load(&dir);
        assert_eq!(cache.jobs.reads, 7);
        assert_eq!(snap.job("tab-1").unwrap().state, "running");

        // The broken one is finished, a new job with an unmatched cwd and
        // another with a project missing from projects.json appear.
        let broken = dir.join("jobs").join("broken-1").join("meta.json");
        std::fs::write(&broken, r#"{"id":"broken-1","kind":"job","project":"skylark","created":"2026-12-14T05:00:00Z","state":"new"}"#).unwrap();
        for (id, extra) in [("stray-1", r#""cwd":"D:\\stray""#), ("new-proj-1", r#""cwd":"C:\\work","project":"zeta""#)] {
            std::fs::create_dir_all(dir.join("jobs").join(id)).unwrap();
            std::fs::write(dir.join("jobs").join(id).join("meta.json"), format!(r#"{{"id":"{id}",{extra}}}"#)).unwrap();
        }
        // A question gets answered.
        let q = dir.join("inbox-owner").join("20261214-030405-skylark.json");
        let text = std::fs::read_to_string(&q).unwrap().replace("\"answered\": null", "\"answered\": \"2026-12-14T04:00:00Z\"");
        std::fs::write(&q, text).unwrap();

        let snap = cache.load(&dir);
        assert_eq!(cache.jobs.reads, 10);
        assert_eq!(ids(&snap.groups[0].jobs), ["broken-1", "review-2", "crawl-1"]);
        let order: Vec<&str> = snap.groups.iter().map(|g| g.project.id.as_str()).collect();
        assert_eq!(order, ["skylark", "gridspace", "website", "zeta", OTHER]);
        assert_eq!(snap.groups[4].project.name, "Other");
        assert_eq!(ids(&snap.groups[4].jobs), ["stray-1"]);
        assert_eq!(ids(&snap.groups[3].jobs), ["new-proj-1"]);
        assert!(snap.questions.is_empty());

        // A deleted job disappears.
        std::fs::remove_dir_all(dir.join("jobs").join("stray-1")).unwrap();
        let snap = cache.load(&dir);
        assert!(snap.job("stray-1").is_none() && snap.groups.iter().all(|g| g.project.id != OTHER));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_folder_is_an_empty_snapshot() {
        let snap = load(Path::new(r"C:\definitely\not\a\team\folder"));
        assert!(snap.groups.is_empty() && snap.questions.is_empty());
    }

    #[test]
    fn thread_splits_on_headers_outside_fences() {
        let msgs = thread(&fixtures(), "crawl-1");
        let heads: Vec<(Who, &str)> = msgs.iter().map(|m| (m.who, m.header.as_str())).collect();
        assert_eq!(
            heads,
            [
                (Who::Claude, "Claude → Codex (brief)"),
                (Who::Codex, "Codex → Claude (turn 1)"),
                (Who::System, "system"),
                (Who::Claude, "Claude → Codex (turn 2)"),
            ]
        );
        assert_eq!(msgs[0].time, Some(ts("2026-12-14T02:00:00Z")));
        assert_eq!(msgs[2].time, Some(ts("2026-12-14T02:21:00Z")), "old time format");
        assert!(msgs[0].body.starts_with("Key the side crawl."));
        assert!(msgs[0].body.contains("## not a header (inside a fence)"));
        assert!(msgs[0].body.ends_with("Keep it short."));
        assert!(msgs[3].body.contains("## also not a header (tilde fence)"));
        assert!(msgs[3].body.contains("## still not a header"), "``` inside ~~~~ does not close it");
        assert!(msgs[3].body.ends_with("Round 2: smoother elbow."));
        assert_eq!(msgs[2].body, "turn 2 started");

        let odd = parse_thread("# Job x\n\n## Codex → Claude · not a time\n\nhi\n## \n");
        assert_eq!((odd[0].who, odd[0].header.as_str(), odd[0].time), (Who::Codex, "Codex → Claude · not a time", None));
        assert_eq!(odd.len(), 1, "an empty `## ` is body, not a message");

        // Headings inside a brief stay in its body (the live review brief had six).
        let brief = parse_thread(
            "## Claude → Codex (brief) · 2026-12-14T04:21:00Z\n\n# Review\n\n## What it is\nx\n## Codex pane status\ny\n\
             ## system · 2026-12-14T04:22:00Z\n\nturn 1 started\n",
        );
        let heads: Vec<(Who, &str)> = brief.iter().map(|m| (m.who, m.header.as_str())).collect();
        assert_eq!(heads, [(Who::Claude, "Claude → Codex (brief)"), (Who::System, "system")]);
        assert!(brief[0].body.contains("## What it is\nx\n## Codex pane status\ny"));

        // Headings that start with a sender's name and have a " · " are still body.
        let tricky = parse_thread(
            "## Codex → Claude (turn 1, exit 0) · 2026-12-14T04:23:30Z\n\nreport\n## Codex pane status · tests\n\
             a\n## Claude hooks · results\nb\n## Systems · x\nc\n",
        );
        assert_eq!(tricky.len(), 1);
        assert_eq!(tricky[0].who, Who::Codex);
        assert!(tricky[0].body.ends_with("## Systems · x\nc"));

        // A huge message is cut (by characters, on a char boundary) with a note.
        let big = format!("## Codex → Claude · 2026-12-14T04:23:30Z\n\n{}\n", "é".repeat(MAX_MESSAGE_CHARS + 5));
        let m = &parse_thread(&big)[0];
        assert!(m.body.starts_with(&"é".repeat(MAX_MESSAGE_CHARS)));
        assert!(m.body.ends_with("… (5 more characters in thread.md)"), "{}", &m.body[m.body.len() - 60..]);
        assert_eq!(cut_body("short".into()), "short");
        assert!(thread(&fixtures(), "..").is_empty());
        assert!(thread(&fixtures(), "no-such-job").is_empty());
    }

    #[test]
    fn event_tail_reads_every_type_and_only_new_bytes() {
        let dir = scratch("events");
        let path = dir.join("jobs").join("crawl-1").join("turn-2").join("events.jsonl");
        let mut tail = EventTail::new(&path);
        let steps = tail.poll();
        let lines: Vec<(StepKind, &str)> = steps.iter().map(|s| (s.kind, s.text.as_str())).collect();
        use StepKind::*;
        assert_eq!(
            lines,
            [
                (Start, "started"),
                (Start, "turn started"),
                (Thinking, "thinking: Planning the crawl keys"),
                (Command, "running `git status --short`"),
                (Command, "ran `git status --short` (exit 0)"),
                (Change, "changed 2 files: crawl.py, rig.py"),
                (Tool, "used blender/render"),
                (Tool, "used blender/render"),
                (Search, "searched: quadruped crawl cycle reference"),
                (Todo, "todo 1 of 3: next Polish the elbow"),
                (Todo, "todo 2 of 3: next Render"),
                (Error, "error: render timed out once, retrying"),
                (Said, "said: STATUS: done"),
                (Unknown, "image_view"),
                (Unknown, "session.compacted"),
                (Done, "turn done · 24.8k in (24.4k cached) · 1.2k out"),
                (Error, "turn failed: Your access token could not be refreshed."),
                (Error, "error: stream closed"),
            ]
        );
        assert!(steps[3].running && !steps[4].running);
        // One step per item: started/updated/completed collapse.
        assert_eq!(tail.steps().len(), 15);
        assert_eq!(tail.steps()[3].text, "ran `git status --short` (exit 0)");
        assert_eq!(tail.steps()[7].text, "todo 2 of 3: next Render");
        assert!(tail.poll().is_empty(), "nothing new");

        // The partial last line is finished, another line follows.
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"sage\",\"text\":\"Second answer\"}}\n{\"type\":\"turn.st").unwrap();
        let more = tail.poll();
        assert_eq!(more.len(), 1);
        assert_eq!((more[0].kind, more[0].text.as_str(), more[0].item.as_deref()), (Said, "said: Second answer", Some("item_9")));
        f.write_all(b"arted\"}\n").unwrap();
        let more = tail.poll();
        assert_eq!(more.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["turn started"]);
        assert_eq!(tail.steps().len(), 17);

        // Rewritten shorter: read again from the start.
        drop(f);
        std::fs::write(&path, "{\"type\":\"turn.started\"}\n").unwrap();
        assert_eq!(tail.poll().len(), 1);
        assert_eq!(tail.steps().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();

        // A file that is not there yet is not an error.
        assert!(EventTail::new(dir.join("nope.jsonl")).poll().is_empty());
    }

    #[test]
    fn event_tail_bom_long_lines_and_step_cap() {
        let dir = std::env::temp_dir().join(format!("gridspace-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");

        // A BOM does not hide the first event.
        std::fs::write(&path, "\u{feff}{\"type\":\"turn.started\"}\n").unwrap();
        let mut tail = EventTail::new(&path);
        assert_eq!(tail.poll().iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["turn started"]);

        // A line with no newline past the cap is dropped up to its newline;
        // the buffer does not keep growing, and the next line still reads.
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        let junk = vec![b'x'; MAX_PARTIAL_BYTES + 1];
        f.write_all(&junk).unwrap();
        assert!(tail.poll().is_empty());
        assert!(tail.partial.is_empty() && tail.discarding);
        f.write_all(b"more junk\n{\"type\":\"turn.started\"}\n").unwrap();
        assert_eq!(tail.poll().len(), 1, "the line after the long one reads");
        assert!(!tail.discarding);

        // Steps stop at MAX_STEPS (oldest dropped); item ids still update in place.
        let mut lines = String::new();
        for i in 0..MAX_STEPS + 20 {
            lines.push_str(&format!(
                "{{\"type\":\"item.completed\",\"item\":{{\"id\":\"i{i}\",\"type\":\"agent_message\",\"text\":\"m{i}\"}}}}\n"
            ));
        }
        f.write_all(lines.as_bytes()).unwrap();
        tail.poll();
        assert_eq!(tail.steps().len(), MAX_STEPS);
        assert_eq!(tail.steps().last().unwrap().text, format!("said: m{}", MAX_STEPS + 19));
        let last = format!("i{}", MAX_STEPS + 19);
        f.write_all(format!("{{\"type\":\"item.completed\",\"item\":{{\"id\":\"{last}\",\"type\":\"agent_message\",\"text\":\"edited\"}}}}\n").as_bytes())
            .unwrap();
        tail.poll();
        assert_eq!(tail.steps().len(), MAX_STEPS);
        assert_eq!(tail.steps().last().unwrap().text, "said: edited");
        drop(f);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn step_texts() {
        assert_eq!(unwrap_shell(r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -Command "Get-ChildItem""#), "Get-ChildItem");
        assert_eq!(unwrap_shell("bash -lc 'ls -la'"), "ls -la");
        assert_eq!(unwrap_shell("cmd.exe /c dir"), "dir");
        assert_eq!(unwrap_shell("cargo test"), "cargo test");
        let step = step_from_line(r#"{"type":"item.completed","item":{"id":"a","type":"command_execution","command":"x","exit_code":2,"status":"failed"}}"#).unwrap();
        assert_eq!(step.text, "ran `x` (exit 2)");
        let step = step_from_line(r#"{"type":"item.completed","item":{"id":"b","type":"file_change","changes":[{"path":"C:\\a\\b.rs","kind":"delete"}],"status":"failed"}}"#).unwrap();
        assert_eq!(step.text, r"deleted C:\a\b.rs (failed)");
        let step = step_from_line(r#"{"type":"item.completed","item":{"id":"c","type":"todo_list","items":[{"text":"a","completed":true}]}}"#).unwrap();
        assert_eq!(step.text, "todo 1 of 1");
        assert_eq!(step_from_line(r#"{"type":"item.started"}"#).unwrap().text, "item.started");
        assert!(step_from_line("[1,2]").is_none() && step_from_line("nope").is_none());
        assert_eq!(clip("abcdef", 4), "abc…");
    }

    #[test]
    fn titles_from_briefs() {
        assert_eq!(title_from_brief("intro\n# Real title\n").as_deref(), Some("Real title"));
        assert_eq!(title_from_brief("\n\n## Goal\nmore").as_deref(), Some("Goal"));
        assert_eq!(title_from_brief("   \n"), None);
        let long = "x".repeat(100);
        assert_eq!(title_from_brief(&long).unwrap().chars().count(), 80);
    }
}

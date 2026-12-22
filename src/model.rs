//! What the board says, from what GitLab and local git said: one move per MR,
//! the MRs as a tree of stacks off the default branch, and the facts the
//! panel lists for one of them. No IO; the clock is handed in.
use crate::claude::{Session, State};
use crate::terminal;
use crate::keys::Act;
use crate::swarm::Swarm;
use crate::write::{At, Write};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const DAY: i64 = 86_400;

/// A merge request as one refresh saw it: open, or yours, merged into the
/// default branch and not live yet.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mr {
    pub iid: u64,
    pub title: String,
    pub draft: bool,
    pub author: String,
    pub source: String,
    pub target: String,
    pub url: String,
    /// GitLab's detailedMergeStatus names nothing for you to do first: it
    /// is mergeable, or waits only on GitLab's own check or the pipeline.
    pub mergeable: bool,
    /// Why GitLab's last try at merging it failed, in its words; empty when
    /// none has. GitLab keeps it until the next try.
    pub merge_error: String,
    /// Set to merge by itself once GitLab waits on nothing: its pipeline,
    /// approvals.
    pub auto_merge: bool,
    pub conflicts: bool,
    /// The conflict is GitLab's answer from before the head or the target
    /// last moved, and it hasn't looked again yet.
    pub rechecking: bool,
    /// Unix seconds.
    pub updated: i64,
    /// Unix seconds.
    pub created: i64,
    pub open_threads: u32,
    /// Of those, the ones whose last word is yours, so they wait on
    /// someone else. Read only for yours with open threads.
    pub threads_waiting: u32,
    /// Its approval rules are met.
    pub approved: bool,
    pub approved_by: Vec<String>,
    pub reviewers: Vec<String>,
    /// The head pipeline's status in GitLab's words, lowercased; empty for none.
    pub pipeline: String,
    /// The head pipeline's failed jobs, leaving out those allowed to fail.
    pub failed_jobs: Vec<String>,
    pub adds: u64,
    pub dels: u64,
    pub files: u64,
    pub head: String,
    pub base: String,
    pub start: String,
    /// The head pipeline's id; 0 for none.
    pub pipeline_id: u64,
    /// Seconds from where the branch split off its target to the target's
    /// tip, from local git. Only read for your own MRs; None for anyone
    /// else's, or when the head or the target isn't local.
    pub split_age: Option<i64>,
    /// How far it has got since it merged; None while open.
    pub reach: Option<Reach>,
    /// The commit its merge made; empty while open.
    pub merge_commit: String,
    /// Yours, open on the default branch: the merged MR whose own commits
    /// it still has, as it sat on that and hasn't been rebased past it since
    /// (git::carries). That one may be live and gone from the board. None
    /// when local git can't say.
    pub carries: Option<u64>,
    /// Claude's tour of it, while told or once whole, and whether you have
    /// read it (tour::stand). Read from disk after each refresh, never cached.
    #[serde(skip)]
    pub tour: Option<Toured>,
}

/// Claude's tour of an MR: being told, or told whole and whether its page
/// has shown it to you.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toured {
    Telling,
    Unread,
    Read,
}

/// How far a merged commit has got toward production (git::reach).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reach {
    Merged,
    Deploying,
    Live,
}

/// What production runs and what is on its way there (GitLab::production).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Production {
    /// The branch production deploys from: the newest deploy's, so a code
    /// freeze's release branch, else the default branch.
    pub branch: String,
    /// The newest successful deploy's; None when GitLab lists none.
    pub live: Option<String>,
    /// Those a deploy is running for or waiting on the lock with, newest first.
    pub deploying: Vec<String>,
}

/// One of your Linear tickets in a project, open or lately closed (linear.rs).
/// Its branch, its MR and the agent the ticket swarm puts on it are each
/// named after its id, which is how the board finds them (key).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ticket {
    /// "AP-899".
    pub id: String,
    pub title: String,
    pub url: String,
    /// Its workflow state, as Linear names it: "Todo", "In Progress".
    pub state: String,
    /// That state is one Linear counts as started.
    pub started: bool,
    /// That state is one Linear counts as closed. A closed ticket only names
    /// the project of its MRs still on the board; it never waits on its own.
    pub closed: bool,
    pub project: String,
    /// Its project's page, which names it in a swarm plan.
    pub project_url: String,
    /// The open tickets that block it, by id.
    pub blocked_by: Vec<String>,
    /// The newest comment on it, and when, unix seconds; empty and 0 for none.
    pub comment: String,
    pub commented: i64,
    /// Linear has an MR for it that isn't closed. The ticket shows by that
    /// MR, so once it is live and off the board, the ticket is too.
    pub has_mr: bool,
    /// Those MRs' web urls, which find its MR when the branch is named
    /// without its id.
    pub mrs: Vec<String>,
}

/// The ticket a branch or an agent is for, by the id its last part starts
/// with: the branch "sam/ap-899-fix-tables" and the agent "ap-899" are
/// both AP-899's, as "ap-899". None when it starts with no id.
pub fn key(name: &str) -> Option<String> {
    let last = name.rsplit('/').next().unwrap_or(name);
    let (team, rest) = last.split_once('-')?;
    let n = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let is_id = team.starts_with(|c: char| c.is_ascii_alphabetic())
        && team.chars().all(|c| c.is_ascii_alphanumeric())
        && n > 0
        && (n == rest.len() || rest[n..].starts_with('-'));
    is_id.then(|| format!("{team}-{}", &rest[..n]).to_lowercase())
}

/// Claude at work on a row: a session in a worktree made for its branch,
/// an agent named after its ticket, as the ticket swarm names them
/// ("ap-899"), or an agent in Rex on its branch.
#[derive(Clone, Debug, PartialEq)]
pub struct Worker {
    /// The session, or the one that started the agent; none for one in Rex,
    /// whose transcript ot doesn't read.
    pub session: Option<String>,
    /// The agent's name; None for a session itself.
    pub agent: Option<String>,
    /// What the panel calls it: the agent's name, or the session's title.
    pub name: String,
    /// Busy on something, or idle, waiting to be told more.
    pub state: State,
    pub doing: String,
    /// Unix seconds of when it last moved, which also tells its turns
    /// apart: a brief (brief.rs) is of the one it stopped on.
    pub at: i64,
    /// Rex's address for the terminal it runs in, if it runs in Rex; an
    /// agent's is that of the session it runs under.
    pub terminal: Option<String>,
}

/// Claude at work, as running sessions and Rex show it: the agents named
/// after a ticket, by its key, and by branch the sessions in a worktree of
/// their own and the agents in Rex on a turn.
#[derive(Default)]
struct Workers {
    named: HashMap<String, Vec<Worker>>,
    on: HashMap<String, Vec<Worker>>,
}

impl Workers {
    /// Each Claude once per name or branch, as it last moved; a session and its
    /// agent in Rex are one. Rex says only that one works, so it moves `now`.
    fn of(sessions: &[Session], agents: &[terminal::Agent], now: i64) -> Workers {
        fn keep(map: &mut HashMap<String, Vec<Worker>>, k: String, w: Worker) {
            let ws = map.entry(k).or_default();
            match ws.iter_mut().find(|was| was.seen_key() == w.seen_key()) {
                Some(was) if was.at < w.at => *was = w,
                Some(_) => {}
                None => ws.push(w),
            }
        }
        let mut out = Workers::default();
        for s in sessions {
            let terminal = terminal_of(s, agents).map(|a| a.address.clone());
            // One in Rex here is placed as its agent below, by one branch, as a cloud one is.
            if let Some(b) = s.works_on.as_ref().filter(|_| terminal.is_none()) {
                keep(&mut out.on, b.clone(), session_worker(s, agents));
            }
            for a in s.turns.iter().filter_map(|t| t.agent.as_ref()).filter(|a| a.running()) {
                let Some(k) = key(&a.name).filter(|k| *k == a.name.to_lowercase()) else {
                    continue;
                };
                let w = Worker {
                    session: Some(s.id.clone()),
                    agent: Some(a.name.clone()),
                    name: a.name.clone(),
                    state: match (a.waiting, crate::claude::asks(&a.turns)) {
                        (false, _) => State::Busy,
                        (true, true) => State::Asks,
                        (true, false) => State::Idle,
                    },
                    doing: a.doing(),
                    at: a.turns.last().map_or(s.started, |t| t.at),
                    terminal: terminal.clone(),
                };
                keep(&mut out.named, k, w);
            }
        }
        // By branch alone, at work or waiting: the swarm names an agent after
        // the ticket it was started for, and sends it on to fix others' MRs.
        // One here is the session of the same process. Like a session here, it
        // keeps its row while it runs, however long it has waited, so the row
        // shows the Claude ␣cc takes you to.
        for a in agents.iter() {
            let Some(on) = a.works_on() else { continue };
            let s = sessions.iter().find(|s| terminal_of(s, agents).is_some_and(|h| h.address == a.address));
            keep(&mut out.on, on.to_string(), terminal_worker(a, s, now));
        }
        out
    }

    /// Who is at work on `mr`: those on its branch and agents named after
    /// the ticket of `k`, newest first.
    fn on_mr(&self, mr: &Mr, k: Option<&String>) -> Vec<Worker> {
        let named = k.and_then(|k| self.named.get(k));
        newest_first([self.on.get(&mr.source), named].into_iter().flatten().flatten())
    }

    /// Who is at work on the ticket of `k`, which has no MR: agents named
    /// after it and those on a branch for it, newest first.
    fn on_ticket(&self, k: &str) -> Vec<Worker> {
        let on = self.on.iter().filter(|(b, _)| key(b).as_deref() == Some(k)).flat_map(|(_, ws)| ws);
        newest_first(on.chain(self.named.get(k).into_iter().flatten()))
    }
}

fn newest_first<'a>(ws: impl Iterator<Item = &'a Worker>) -> Vec<Worker> {
    let mut ws: Vec<Worker> = ws.cloned().collect();
    ws.sort_by_key(|w| std::cmp::Reverse(w.at));
    // A Claude can be found under more than one key: by its worktree and by what ot started it for.
    let mut seen = HashSet::new();
    ws.retain(|w| seen.insert(w.seen_key()));
    ws
}

/// A session of Claude's at work, by the name Rex shows for it if it does.
fn session_worker(s: &Session, agents: &[terminal::Agent]) -> Worker {
    let (state, doing) = session_look(s, agents);
    Worker {
        session: Some(s.id.clone()),
        agent: None,
        name: name_of(s, agents).to_string(),
        state,
        doing,
        at: s.at,
        terminal: terminal_of(s, agents).map(|a| a.address.clone()),
    }
}

/// One of Rex's agents at work, read as `s` when that session here is it.
/// Rex says only that an agent is working, so one that is counts as moving
/// `now`.
fn terminal_worker(a: &terminal::Agent, s: Option<&Session>, now: i64) -> Worker {
    let busy = a.status == terminal::Status::Working;
    Worker {
        session: s.map(|s| s.id.clone()),
        agent: None,
        name: a.name.clone(),
        state: state_of(a),
        doing: if a.trouble.is_empty() { s.map_or_else(|| a.said.clone(), |s| s.doing()) } else { a.trouble.clone() },
        at: if busy { now } else { a.at },
        terminal: Some(a.address.clone()),
    }
}

/// An agent in Rex as a Claude's state: one that stopped mid-turn on you
/// needs you, and one its screen shows held up by the API, an API error.
fn state_of(a: &terminal::Agent) -> State {
    match a.status {
        _ if !a.trouble.is_empty() => State::Error,
        terminal::Status::Working => State::Busy,
        terminal::Status::Blocked => State::Asks,
        terminal::Status::Stopped => State::Idle,
    }
}

/// A session's state and what it is on, held up by the API when the
/// Rex terminal it runs in shows it so (its transcript never does while it
/// retries).
fn session_look(s: &Session, agents: &[terminal::Agent]) -> (State, String) {
    match terminal_of(s, agents).filter(|a| !a.trouble.is_empty()) {
        Some(a) => (State::Error, a.trouble.clone()),
        None => (s.state, s.doing()),
    }
}

/// What a session goes by: the name Rex shows for it, as the swarm names its
/// agents, else Claude's title for it.
fn name_of<'a>(s: &'a Session, agents: &'a [terminal::Agent]) -> &'a str {
    terminal_of(s, agents).filter(|a| a.name != a.address).map_or(&s.title, |a| &a.name)
}

/// An agent in Rex that is working, or stopped within SHOWN_FOR.
fn shown(a: &terminal::Agent, now: i64) -> bool {
    a.status != terminal::Status::Stopped || now - a.at <= crate::claude::SHOWN_FOR
}

/// The agent in Rex here that is session `s`, the same process. One on
/// another machine can have its number too, so it never is.
fn terminal_of<'a>(s: &Session, agents: &'a [terminal::Agent]) -> Option<&'a terminal::Agent> {
    agents.iter().find(|a| !a.address.contains('/') && s.pid.is_some() && a.pid == s.pid)
}

/// What a session or agent works for: the project, by the tree's name for
/// it; the ticket, "AP-1041 Add the tool"; and whether it is the project's
/// lead rather than at work on a ticket of it.
struct Work {
    project: Option<String>,
    why: String,
    lead: bool,
}

/// The work of one named `name` on `branch`, that ot started for `on` if it
/// did. A project's page there makes it that project's lead (C on its
/// name). Else its ticket: what ot started it for, its branch's, as the swarm
/// sends agents on to others' MRs, then its name's. Else the swarm that
/// started it, a chain's agent or its lead.
fn work(name: &str, branch: &str, on: &str, tickets: &HashMap<String, &Ticket>, swarms: &[Swarm]) -> Work {
    if let Some(t) = tickets.values().find(|t| !on.is_empty() && t.project_url == on) {
        return Work { project: Some(t.project.clone()), why: String::new(), lead: true };
    }
    if let Some(t) = [on, branch, name].into_iter().filter_map(key).find_map(|k| tickets.get(&k)) {
        return Work { project: Some(t.project.clone()), why: format!("{} {}", t.id, t.title), lead: false };
    }
    let swarm = swarms.iter().find(|s| s.started(name));
    // Linear's name, as the tree has it, while any ticket of yours is in it.
    let project = swarm.map(|s| {
        let linear = tickets.values().find(|t| t.project_url == s.url);
        linear.map_or_else(|| s.title.clone(), |t| t.project.clone())
    });
    Work { project, why: String::new(), lead: swarm.is_some_and(|s| s.led_by(name)) }
}

impl Mr {
    pub fn pipeline_failed(&self) -> bool {
        self.pipeline == "failed"
    }

    /// Open threads where someone else had the last word.
    pub fn threads_to_answer(&self) -> u32 {
        self.open_threads.saturating_sub(self.threads_waiting)
    }
}

/// The names in `names` other than yours.
pub fn others<'a>(names: &'a [String], me: &str) -> Vec<&'a str> {
    names
        .iter()
        .map(String::as_str)
        .filter(|n| *n != me)
        .collect()
}

/// Everything one refresh learned; also what the cache keeps.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub me: String,
    pub default_branch: String,
    /// When GitLab answered, unix seconds; 0 for never.
    pub as_of: i64,
    pub mrs: Vec<Mr>,
    /// The branch checked out here; empty when HEAD is detached. Read again
    /// with every refresh, since you switch branches while the board is open.
    pub here: String,
    /// The group each MR is filed in, by iid (`gitlab::groups`). A stack with
    /// no Linear ticket is drawn under its group's name as if it were a project.
    pub groups: BTreeMap<u64, String>,
    /// The open MRs of each ot.alsoProject, by its full path: shown to read
    /// and open only, since this checkout can't rebase, land or review them.
    pub elsewhere: BTreeMap<String, Vec<Mr>>,
}

impl Snapshot {
    pub fn mr(&self, iid: u64) -> Option<&Mr> {
        self.mrs.iter().find(|m| m.iid == iid)
    }

    /// The MR this one is stacked on: the one whose source branch it
    /// targets, the lowest if two share that branch.
    pub fn parent(&self, mr: &Mr) -> Option<&Mr> {
        self.mrs
            .iter()
            .filter(|p| p.source == mr.target && p.iid != mr.iid)
            .min_by_key(|p| p.iid)
    }
}

/// What one repo's CI and branch names mean to the board (git config ot.*).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules {
    /// Taken off the front of your own branch names.
    pub prefixes: Vec<String>,
    /// The CI job that fails a branch whose base is too old.
    pub stale_job: Option<String>,
    /// How many days that job allows between the base and the target's tip.
    pub stale_days: Option<i64>,
    /// The CI job that fails every MR until its approvals count.
    pub approval_job: Option<String>,
    /// The CI job that deploys the default branch to production; without
    /// it, your MRs leave the board when they merge.
    pub deploy_job: Option<String>,
    /// GitLab users that are agents working tickets for you (ot.agent).
    pub agents: Vec<String>,
}

/// The one thing a row wants next. The first rule that applies wins (move_of).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Draft,
    Rebase,
    Broke,
    Conflicts,
    Answer(u32),
    AskReview,
    /// Approved, but the approval job failed before it was and stays red
    /// until rerun.
    Rerun,
    /// Approved, with no pipeline to merge on: its target moved under it.
    StartPipeline,
    Merge,
    /// Set to merge itself once GitLab waits on nothing.
    AutoMerge,
    Running,
    InReview,
    /// Yours, approved, and GitLab waits on nothing you can do.
    Accepted,
    Approved,
    Review,
    Merged,
    Deploying,
}

/// A color by what it means; the UI holds the palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Dim,
    Faint,
    Amber,
    Orange,
    Red,
    Green,
    Pink,
    Teal,
}

impl Move {
    pub fn word(self) -> String {
        match self {
            Move::Draft => "draft".into(),
            Move::Rebase => "rebase it".into(),
            Move::Broke => "pipeline broke".into(),
            Move::Conflicts => "fix conflicts".into(),
            Move::Answer(n) => format!("answer {n} {}", plural(n as u64, "thread", "threads")),
            Move::AskReview => "ask for review".into(),
            Move::Rerun => "rerun approval check".into(),
            Move::StartPipeline => "start a pipeline".into(),
            Move::Merge => "merge it".into(),
            Move::AutoMerge => "merges itself".into(),
            Move::Running => "running".into(),
            Move::InReview => "in review".into(),
            Move::Accepted => "approved".into(),
            Move::Approved => "you approved".into(),
            Move::Review => "review it".into(),
            Move::Merged => "merged".into(),
            Move::Deploying => "deploying".into(),
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Move::Draft => "·",
            Move::Running | Move::AutoMerge | Move::Deploying => "◐",
            Move::InReview | Move::Merged => "○",
            Move::Approved | Move::Accepted => "✓",
            _ => "●",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Move::Draft => Tone::Faint,
            Move::Rebase | Move::Conflicts | Move::Running => Tone::Amber,
            Move::Broke => Tone::Red,
            Move::Answer(_) | Move::AskReview | Move::Rerun | Move::StartPipeline | Move::Review => Tone::Orange,
            Move::Merge | Move::AutoMerge | Move::Approved | Move::Accepted => Tone::Green,
            Move::InReview => Tone::Pink,
            Move::Merged | Move::Deploying => Tone::Teal,
        }
    }

    /// It waits on you, not on GitLab or someone else.
    pub fn on_you(self) -> bool {
        matches!(
            self,
            Move::Rebase
                | Move::Broke
                | Move::Conflicts
                | Move::Answer(_)
                | Move::AskReview
                | Move::Rerun
                | Move::StartPipeline
                | Move::Merge
                | Move::Review
        )
    }

    /// The board action that does what this move wants, which the footer
    /// offers first.
    pub fn act(self) -> Option<Act> {
        match self {
            Move::Rebase => Some(Act::Rebase),
            Move::Broke | Move::Rerun => Some(Act::Retry),
            Move::AskReview => Some(Act::Reviewers),
            Move::Merge => Some(Act::Merge),
            Move::StartPipeline => Some(Act::Pipeline),
            Move::Draft => Some(Act::Ready),
            Move::Review => Some(Act::Review),
            _ => None,
        }
    }
}

fn running(pipeline: &str) -> bool {
    matches!(
        pipeline,
        "running" | "pending" | "created" | "preparing" | "waiting_for_resource" | "scheduled"
    )
}

/// Whether anyone but you was asked to review it.
fn sent(mr: &Mr, me: &str) -> bool {
    !others(&mr.reviewers, me).is_empty()
}

/// CI fails a branch whose base is too old, and that is not a break: the
/// fix is a rebase, so red stays for a real one. Either CI already said so
/// (only the stale job failed), or the base is older than it allows, in
/// whole days as CI counts them.
fn wants_rebase(mr: &Mr, rules: &Rules) -> bool {
    let too_old =
        matches!((rules.stale_days, mr.split_age), (Some(days), Some(age)) if age / DAY > days);
    fails_only_stale(mr, rules) || too_old
}

fn fails_only_stale(mr: &Mr, rules: &Rules) -> bool {
    mr.pipeline_failed()
        && matches!(mr.failed_jobs.as_slice(), [only] if rules.stale_job.as_ref() == Some(only))
}

/// The pipeline failed only because nobody has approved it yet. That is
/// review's wait, not a break; the job passes once a rerun sees approvals.
fn waits_on_approval(mr: &Mr, rules: &Rules) -> bool {
    mr.pipeline_failed()
        && !mr.failed_jobs.is_empty()
        && mr.failed_jobs.iter().all(|j| rules.approval_job.as_ref() == Some(j))
}

/// Whether you drive `mr` as your own: you wrote it, or an agent that works
/// tickets for you (ot.agent) did.
pub fn drives(mr: &Mr, me: &str, rules: &Rules) -> bool {
    mr.author == me || rules.agents.contains(&mr.author)
}

/// The first rule that applies, in this order.
pub fn move_of(mr: &Mr, me: &str, rules: &Rules) -> Move {
    match mr.reach {
        Some(Reach::Deploying) => return Move::Deploying,
        Some(_) => return Move::Merged,
        None => {}
    }
    // An agent's draft waits on you to mark it ready, as your own does.
    if mr.author != me && !(mr.draft && drives(mr, me, rules)) {
        return if mr.approved_by.iter().any(|u| u == me) {
            Move::Approved
        } else {
            Move::Review
        };
    }
    if mr.draft {
        Move::Draft
    } else if mr.approved && wants_rebase(mr, rules) {
        // Before approval a rebase only burns a pipeline and goes stale
        // again while review waits, so it waits for the approval too.
        Move::Rebase
    } else if mr.pipeline_failed() && !waits_on_approval(mr, rules) && !fails_only_stale(mr, rules) {
        Move::Broke
    } else if mr.conflicts {
        Move::Conflicts
    } else if mr.threads_to_answer() > 0 {
        Move::Answer(mr.threads_to_answer())
    } else if !sent(mr, me) {
        Move::AskReview
    } else if mr.approved && waits_on_approval(mr, rules) {
        Move::Rerun
    } else if mr.auto_merge {
        Move::AutoMerge
    } else if mr.approved && mr.mergeable {
        Move::Merge
    } else if running(&mr.pipeline) {
        Move::Running
    } else if !mr.approved {
        Move::InReview
    } else if mr.pipeline.is_empty() {
        Move::StartPipeline
    } else {
        Move::Accepted
    }
}

/// What else holds one of your MRs besides `mv`, shortest first in reading
/// order, for the row to show after its move as room allows. A draft's
/// pipeline is left out: its gate fails on purpose.
pub fn also(mr: &Mr, mv: Move, me: &str) -> Vec<String> {
    if mr.author != me || mr.reach.is_some() {
        return vec![];
    }
    let mut out = vec![];
    if mr.conflicts && mv != Move::Conflicts {
        out.push("conflicts".into());
    }
    let answer = mr.threads_to_answer();
    if answer > 0 && !matches!(mv, Move::Answer(_)) {
        out.push(format!("{answer} {} to answer", plural(answer as u64, "thread", "threads")));
    }
    if mr.threads_waiting > 0 {
        let n = mr.threads_waiting;
        out.push(format!("{n} {} waiting", plural(n as u64, "thread", "threads")));
    }
    if !mr.draft && running(&mr.pipeline) && !matches!(mv, Move::Running | Move::AutoMerge) {
        out.push("running".into());
    }
    out
}

/// The board: the tree of what wants you, your tickets among it, Claude's
/// sessions on this repo, and the fold of your MRs nobody was asked to
/// review that have gone quiet. Each is drawn top to bottom.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Board {
    pub tree: Vec<Row>,
    pub claude: Vec<Row>,
    pub not_sent: Vec<Row>,
}

impl Board {
    /// Each row of the tree with the project it is under, if any: a
    /// project's name and every row after it down to the gap that ends its
    /// group (top_level).
    pub fn by_project(&self) -> impl Iterator<Item = (Option<&str>, &Row)> + '_ {
        let mut project = None;
        self.tree.iter().map(move |r| {
            match &r.item {
                Item::Label { name, .. } => project = Some(name.as_str()),
                Item::Gap => project = None,
                _ => {}
            }
            (project, r)
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The tree lines before the row's glyph: "│  ├─ ".
    pub rails: String,
    /// The tree lines on a line the row wraps onto, as wide as rails plus
    /// the glyph and its space, so wrapped text sits under the first line's.
    pub wrap_rails: String,
    pub item: Item,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Mr {
        iid: u64,
        /// What it does, as its title says (row_title).
        title: String,
        branch: String,
        mv: Move,
        /// The id of the ticket it is for, if it is one of yours.
        ticket: Option<String>,
        agent: Option<Worker>,
    },
    /// One of your tickets that has no MR yet, by its title, since it has
    /// no branch either.
    Ticket {
        id: String,
        title: String,
        /// Its state, as Linear names it.
        state: String,
        /// That state is one Linear counts as started.
        started: bool,
        /// The first of the open tickets that block it.
        waits_on: Option<String>,
        agent: Option<Worker>,
    },
    /// A project of yours over its tickets' stacks, with its lead while one
    /// runs; `unread` counts its unread Claudes, its lead's included.
    Label { name: String, lead: Option<Worker>, unread: usize },
    /// A rail alone, between your MRs, others' and the branch you are on.
    Gap,
    /// The branch you are on, when no listed MR is from it.
    Here(String),
    /// A session of Claude Code: its name, then what it is on under it.
    Claude {
        id: String,
        title: String,
        state: State,
        doing: String,
        /// How long since it last moved: "4m".
        ago: String,
        /// What the panel says of it, one fact each.
        facts: Vec<String>,
        /// Rex's address for the terminal it runs in, if it runs in Rex.
        terminal: Option<String>,
        /// The ticket it works for (`Work`); empty for none.
        why: String,
    },
    /// An agent in Rex, and the open MR from the branch it is on.
    Terminal {
        /// Rex's address for it, which the cursor rests on it by.
        address: String,
        name: String,
        state: State,
        /// What it says it is on, in its own words.
        said: String,
        mr: Option<u64>,
        why: String,
    },
    /// An open MR of another project (Snapshot::elsewhere), drawn under
    /// that project's name; the cursor rests on it by its URL.
    Elsewhere { iid: u64, title: String, mv: Move, url: String },
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Busy => "working",
            // Its turn ended, and it asked you nothing.
            State::Idle => "idle",
            State::Asks => "needs you",
            State::Unread | State::Marked => "unread",
            State::Error => "API error",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            State::Busy => "◐",
            State::Idle | State::Unread | State::Marked => "○",
            State::Asks | State::Error => "●",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            State::Busy => Tone::Amber,
            State::Idle => Tone::Dim,
            State::Asks => Tone::Orange,
            State::Unread => Tone::Teal,
            State::Marked => Tone::Pink,
            State::Error => Tone::Red,
        }
    }
}

/// When you last looked at each Claude, by `Item::claude`'s key: an idle
/// one that moved since is unread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// When ot began keeping these; a Claude quiet since before then is read.
    pub since: i64,
    pub at: HashMap<String, i64>,
}

impl Default for Seen {
    /// Nothing kept, so nothing is unread.
    fn default() -> Seen {
        Seen { since: i64::MAX, at: HashMap::new() }
    }
}

impl Seen {
    fn unread(&self, key: &str, at: i64) -> bool {
        at > self.at.get(key).copied().unwrap_or(self.since)
    }

    /// You marked it unread yourself (unsee), and haven't looked since.
    fn marked(&self, key: &str) -> bool {
        self.at.get(key) == Some(&0)
    }

    /// You looked at the Claude kept under `key` at `now`.
    pub fn saw(&mut self, key: String, now: i64) {
        self.at.insert(key, now);
    }

    /// Unread again, as if you had never looked.
    pub fn unsee(&mut self, key: String) {
        self.at.insert(key, 0);
    }
}

/// What `Seen` keeps one of Rex's agents under: its name, and the session
/// running in it here, which its rows go by.
pub fn seen_keys(a: &terminal::Agent, sessions: &[Session], agents: &[terminal::Agent]) -> Vec<String> {
    let session = sessions.iter().filter(|s| terminal_of(s, agents).is_some_and(|h| h.address == a.address)).map(|s| s.id.clone());
    std::iter::once(a.name.clone()).chain(session).collect()
}

impl Worker {
    /// What `Seen` keeps it under: its session, a named agent within it, or
    /// for one in Rex with no session here, its name.
    fn seen_key(&self) -> String {
        match (&self.session, &self.agent) {
            (Some(s), Some(a)) => format!("{s}/{a}"),
            (Some(s), None) => s.clone(),
            (None, _) => self.name.clone(),
        }
    }
}

impl Item {
    /// The Claude on this row, by what `Seen` keeps it under, and its state.
    pub fn claude(&self) -> Option<(String, State)> {
        match self {
            Item::Mr { agent: Some(w), .. } | Item::Ticket { agent: Some(w), .. } | Item::Label { lead: Some(w), .. } => Some((w.seen_key(), w.state)),
            Item::Claude { id, state, .. } => Some((id.clone(), *state)),
            Item::Terminal { name, state, .. } => Some((name.clone(), *state)),
            _ => None,
        }
    }
}

/// Each idle Claude on the board that moved since you last looked at it
/// turns unread, and each project's name counts its own.
fn mark_unread(b: &mut Board, sessions: &[Session], agents: &[terminal::Agent], seen: &Seen) {
    for row in b.tree.iter_mut().chain(&mut b.claude).chain(&mut b.not_sent) {
        let at = match &row.item {
            Item::Mr { agent: Some(w), .. } | Item::Ticket { agent: Some(w), .. } | Item::Label { lead: Some(w), .. } => Some(w.at),
            Item::Claude { id, .. } => sessions.iter().find(|s| s.id == *id).map(|s| s.at),
            Item::Terminal { address, .. } => agents.iter().find(|a| a.address == *address).map(|a| a.at),
            _ => None,
        };
        let Some((key, State::Idle)) = row.item.claude() else { continue };
        let to = if seen.marked(&key) {
            State::Marked
        } else if at.is_some_and(|at| seen.unread(&key, at)) {
            State::Unread
        } else {
            continue;
        };
        match &mut row.item {
            Item::Mr { agent: Some(w), .. } | Item::Ticket { agent: Some(w), .. } | Item::Label { lead: Some(w), .. } => w.state = to,
            Item::Claude { state, .. } | Item::Terminal { state, .. } => *state = to,
            _ => {}
        }
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (project, r) in b.by_project() {
        if let (Some(p), Some((_, State::Unread | State::Marked))) = (project, r.item.claude()) {
            *counts.entry(p.to_string()).or_default() += 1;
        }
    }
    for r in &mut b.tree {
        if let Item::Label { name, unread, .. } = &mut r.item {
            *unread = counts.get(name.as_str()).copied().unwrap_or(0);
        }
    }
}

/// How far one of your tickets has got on its way from a ticket to
/// production, the track the panel draws under its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Ticket,
    /// Started in Linear, or an agent is on it, and no MR yet.
    Agent,
    Draft,
    Review,
    /// Merged, or deploying.
    Merged,
    Live,
}

impl Stage {
    pub const ALL: [Stage; 6] = [Stage::Ticket, Stage::Agent, Stage::Draft, Stage::Review, Stage::Merged, Stage::Live];

    /// Where a row for one of your tickets is: its MR by its move, else
    /// the ticket by whether it has started. None for any other row.
    pub fn of(item: &Item) -> Option<Stage> {
        match item {
            Item::Mr { ticket: Some(_), mv, .. } => Some(match mv {
                Move::Draft => Stage::Draft,
                Move::Merged | Move::Deploying => Stage::Merged,
                _ => Stage::Review,
            }),
            Item::Ticket { started, agent, .. } if *started || agent.is_some() => Some(Stage::Agent),
            Item::Ticket { .. } => Some(Stage::Ticket),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Stage::Ticket => "ticket",
            Stage::Agent => "agent",
            Stage::Draft => "draft",
            Stage::Review => "review",
            Stage::Merged => "merged",
            Stage::Live => "live",
        }
    }
}

/// Seconds as "now", "4m", "2h" or "3d".
pub fn ago(secs: i64) -> String {
    match secs {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < DAY => format!("{}h", s / 3600),
        s => format!("{}d", s / DAY),
    }
}

fn session_facts(s: &Session, now: i64) -> Vec<String> {
    let mut facts = vec![s.state.word().to_string()];
    if !s.branch.is_empty() {
        facts.push(format!("on {}", s.branch));
    }
    if let Some(dir) = s.cwd.file_name() {
        facts.push(format!("in {}", dir.to_string_lossy()));
    }
    if s.started > 0 {
        facts.push(format!("started {} ago", ago(now - s.started)));
    }
    if s.cost > 0.0 {
        facts.push(format!("${:.2}", s.cost));
    }
    facts
}

/// How long one of yours nobody was asked to review stays on the board
/// before it folds into "not sent".
pub const QUIET: i64 = 14 * DAY;

/// `was_on` is who each MR was stacked on (`remember`), where it is drawn
/// once GitLab has moved it off. Your stacks for a project's tickets are
/// drawn together under its name, with its tickets that have no MR yet
/// (Waiting), and an agent named after a ticket on its row. the agents in Rex
/// are listed with Claude's sessions, those waiting on you first, then
/// those at work: one here that is a session is that session's row, and
/// one that stopped leaves once it has been quiet for SHOWN_FOR.
pub fn board(
    snap: &Snapshot,
    rules: &Rules,
    was_on: &HashMap<u64, u64>,
    sessions: &[Session],
    agents: &[terminal::Agent],
    tickets: &[Ticket],
    swarms: &[Swarm],
    now: i64,
    seen: &Seen,
) -> Board {
    let me = snap.me.as_str();
    let (roots, children) = stacks(snap, was_on);
    let by_iid: HashMap<u64, &Mr> = snap.mrs.iter().map(|m| (m.iid, m)).collect();
    let tickets: HashMap<String, &Ticket> = tickets.iter().filter_map(|t| Some((key(&t.id)?, t))).collect();
    // The ticket each MR is for, by key: the id its branch starts with,
    // else the ticket of yours Linear links it to.
    let linked: HashMap<&str, &String> = tickets.iter().flat_map(|(k, t)| t.mrs.iter().map(move |u| (u.as_str(), k))).collect();
    let keys: HashMap<u64, String> = snap
        .mrs
        .iter()
        .filter_map(|m| Some((m.iid, key(&m.source).or_else(|| linked.get(m.url.as_str()).map(|k| (*k).clone()))?)))
        .collect();
    // A stack folds only whole, so a stack is never split across the two.
    let quiet = |iid: u64| {
        let m = by_iid[&iid];
        m.author == me && !sent(m, me) && now - m.updated > QUIET
    };
    // Approved by you, it is off your plate: gone, unless the stack still
    // has one waiting on you.
    let done = |iid: u64| by_iid[&iid].approved_by.iter().any(|u| u == me);
    let (mut mine, mut others, mut folded) = (vec![], vec![], vec![]);
    for root in roots {
        let all = stack(root, &children);
        if all.iter().all(|&i| quiet(i)) {
            folded.push(root);
        } else if all.iter().all(|&i| done(i)) {
            continue;
        } else if by_iid[&root].author == me {
            mine.push(root);
        } else {
            others.push(root);
        }
    }
    // A ticket waits under an MR drawn in the tree, never one folded away
    // or gone from the board; one with an MR anywhere is that MR.
    let mut drawn: HashMap<String, u64> = HashMap::new();
    for i in mine.iter().chain(&others).flat_map(|&r| stack(r, &children)) {
        if let Some(k) = keys.get(&i) {
            let iid = drawn.entry(k.clone()).or_insert(i);
            *iid = (*iid).min(i);
        }
    }
    let mut has_mr: HashSet<String> = keys.values().cloned().collect();
    has_mr.extend(tickets.iter().filter(|(_, t)| t.has_mr).map(|(k, _)| k.clone()));
    let waiting = Waiting::of(&tickets, &has_mr, &drawn);
    // Yours by the project of the first ticket in the stack, those for
    // none first.
    let mut projects: BTreeMap<&str, Vec<Top>> = BTreeMap::new();
    let mut loose = vec![];
    for root in mine {
        let all = stack(root, &children);
        let project = all
            .iter()
            .find_map(|i| tickets.get(keys.get(i)?))
            .map(|t| t.project.as_str())
            .or_else(|| all.iter().find_map(|i| snap.groups.get(i)).map(String::as_str));
        match project {
            Some(p) => projects.entry(p).or_default().push(Top::Stack(root)),
            None => loose.push(Top::Stack(root)),
        }
    }
    for t in &waiting.top {
        projects.entry(t.project.as_str()).or_default().push(Top::Ticket(t));
    }
    // A section of one MR is clutter, not a group: it draws loose.
    let size = |t: &Top| match t {
        Top::Stack(r) => stack(*r, &children).len(),
        _ => 1,
    };
    let (projects, lone): (BTreeMap<_, _>, BTreeMap<_, _>) =
        projects.into_iter().partition(|(_, tops)| tops.iter().map(size).sum::<usize>() > 1);
    loose.extend(lone.into_values().flatten());
    let mut groups = vec![loose];
    groups.extend(projects.into_iter().map(|(p, tops)| {
        let mut group = vec![Top::Label(p.to_string())];
        group.extend(tops);
        group
    }));
    // Each agent's (ot.agent) under its name, then other projects', then,
    // always last, the rest that wait on your review.
    let (by_agents, others): (Vec<u64>, Vec<u64>) = others.into_iter().partition(|r| rules.agents.contains(&by_iid[r].author));
    for agent in &rules.agents {
        let tops = by_agents.iter().filter(|r| by_iid[*r].author == *agent).map(|&r| Top::Stack(r));
        groups.push(labeled(agent.strip_prefix("agent-").unwrap_or(agent), tops));
    }
    groups.extend(elsewhere(snap));
    groups.push(labeled(REVIEW, others.into_iter().map(Top::Stack)));
    let rows = RowMaker {
        by_iid: &by_iid,
        keys: &keys,
        children: &children,
        me,
        rules,
        tickets: &tickets,
        waiting: &waiting,
        workers: &Workers::of(sessions, agents, now),
    };
    // An agent in Rex here is the session of the same process.
    let mut terminals: HashSet<&str> = HashSet::new();
    let mut claude: Vec<((u8, i64), Work, Item)> = sessions
        .iter()
        .map(|s| {
            let terminal = terminal_of(s, agents);
            terminals.extend(terminal.map(|a| a.address.as_str()));
            let (state, doing) = session_look(s, agents);
            let rank = match state {
                State::Asks | State::Error => 0,
                State::Busy => 1,
                State::Idle | State::Unread | State::Marked => 2,
            };
            let title = name_of(s, agents);
            let work = work(title, &s.branch, terminal.map_or("", |a| a.on.as_str()), &tickets, swarms);
            let item = Item::Claude {
                id: s.id.clone(),
                title: title.to_string(),
                state,
                doing,
                ago: ago(now - s.at),
                facts: session_facts(s, now),
                terminal: terminal.map(|a| a.address.clone()),
                why: work.why.clone(),
            };
            ((rank, -s.at), work, item)
        })
        .collect();
    let shown = agents
        .iter()
        .filter(|a| !terminals.contains(a.address.as_str()))
        .filter(|a| shown(a, now));
    claude.extend(shown.map(|a| {
        let rank = match a.status {
            terminal::Status::Blocked => 0,
            terminal::Status::Working => 1,
            terminal::Status::Stopped => 3,
        };
        let work = work(&a.name, &a.branch, &a.on, &tickets, swarms);
        let item = Item::Terminal {
            address: a.address.clone(),
            name: a.name.clone(),
            state: state_of(a),
            said: if a.trouble.is_empty() { a.said.clone() } else { a.trouble.clone() },
            mr: snap.mrs.iter().find(|m| a.works_on() == Some(m.source.as_str()) && m.reach.is_none()).map(|m| m.iid),
            why: work.why.clone(),
        };
        ((rank, -a.at), work, item)
    }));
    claude.sort_by_key(|(order, _, _)| *order);
    let mut tree = rows.forest(&top_level(snap, groups));
    let mut not_sent = rows.forest(&folded.into_iter().map(Top::Stack).collect::<Vec<_>>());
    // Each Claude shows once: the newest at work on a row on it, any other there
    // on a line under it, else under its project, else in the list below.
    let (others, others_not_sent) = (seat(&rows, &mut tree), seat(&rows, &mut not_sent));
    let at_work: HashSet<String> = tree
        .iter()
        .chain(&not_sent)
        .filter_map(|r| match &r.item {
            Item::Mr { agent: Some(w), .. } | Item::Ticket { agent: Some(w), .. } => Some(w),
            _ => None,
        })
        .flat_map(|w| shown_by(w).cloned())
        .collect();
    let mut claude: Vec<_> = claude.into_iter().filter(|(_, _, item)| !shown_as(item, &at_work)).collect();
    let mut tree = with_others(tree, &others, &mut claude);
    let not_sent = with_others(not_sent, &others_not_sent, &mut claude);
    // A project's lead on its name, its other leads on lines under it; any
    // other is no row of the tree's, so it goes in the list below.
    let mut loose = vec![];
    let mut under: Vec<Vec<Item>> = tree.iter().map(|_| vec![]).collect();
    for (_, Work { project, lead, .. }, item) in claude {
        let label = project
            .as_ref()
            .and_then(|p| tree.iter().position(|r| matches!(&r.item, Item::Label { name, .. } if name == p)));
        let Some(label) = label else {
            loose.push(Row { rails: String::new(), wrap_rails: "  ".into(), item });
            continue;
        };
        let lead = match &item {
            Item::Terminal { address, .. } if lead => agents.iter().find(|a| a.address == *address).map(|a| terminal_worker(a, None, now)),
            Item::Claude { id, .. } if lead => sessions.iter().find(|s| s.id == *id).map(|s| session_worker(s, agents)),
            _ => None,
        };
        match (lead, &mut tree[label].item) {
            (Some(w), Item::Label { lead: on @ None, .. }) => *on = Some(w),
            (Some(_), _) => under[label].push(item),
            _ => loose.push(Row { rails: String::new(), wrap_rails: "  ".into(), item }),
        }
    }
    let tree = tree
        .into_iter()
        .zip(under)
        .flat_map(|(r, items)| {
            let rails = r.wrap_rails.clone();
            let lines = items.into_iter().map(move |item| Row { wrap_rails: format!("{rails}  "), rails: rails.clone(), item });
            std::iter::once(r).chain(lines)
        })
        .collect();
    let mut b = Board { tree, claude: loose, not_sent };
    mark_unread(&mut b, sessions, agents, seen);
    b
}

/// Puts on each row of `tree` the Claude at work on it that moved last, and
/// hands back the others at work there, by their row's place in `tree`.
fn seat(rows: &RowMaker, tree: &mut [Row]) -> Vec<(usize, Worker)> {
    let mut others = vec![];
    for (i, r) in tree.iter_mut().enumerate() {
        let mut all = rows.claudes(&r.item).into_iter();
        if let Item::Mr { agent, .. } | Item::Ticket { agent, .. } = &mut r.item {
            *agent = all.next();
        }
        others.extend(all.map(|w| (i, w)));
    }
    others
}

/// `tree` with the row of `claude` that each of `others` is, taken from it
/// and put on a line under the row that one is at work on.
fn with_others(tree: Vec<Row>, others: &[(usize, Worker)], claude: &mut Vec<((u8, i64), Work, Item)>) -> Vec<Row> {
    let mut out = Vec::with_capacity(tree.len() + others.len());
    for (i, r) in tree.into_iter().enumerate() {
        let rails = r.wrap_rails.clone();
        out.push(r);
        for (_, w) in others.iter().filter(|(at, _)| *at == i) {
            let ids: HashSet<String> = shown_by(w).cloned().collect();
            if let Some(n) = claude.iter().position(|(_, _, item)| shown_as(item, &ids)) {
                let (_, _, item) = claude.remove(n);
                out.push(Row { wrap_rails: format!("{rails}  "), rails: rails.clone(), item });
            }
        }
    }
    out
}

/// What the board's row for `w` goes by: its session, unless `w` is an
/// agent within one, whose row is that session's, and its Rex terminal.
fn shown_by(w: &Worker) -> impl Iterator<Item = &String> {
    w.session.iter().filter(|_| w.agent.is_none()).chain(&w.terminal)
}

/// Whether `item` is the row of a Claude that goes by one of `ids`.
fn shown_as(item: &Item, ids: &HashSet<String>) -> bool {
    match item {
        Item::Claude { id, terminal, .. } => ids.contains(id) || terminal.as_ref().is_some_and(|t| ids.contains(t)),
        Item::Terminal { address, .. } => ids.contains(address),
        _ => false,
    }
}

/// What an MR in `known` still says until fill() asks again: its size, when
/// its base and head are the same, and its threads waiting on others, when
/// its open threads are. Your new threads wait on others, so none notify early.
pub fn lend(mrs: &mut [Mr], known: &[Mr], me: &str) {
    for mr in mrs.iter_mut() {
        if let Some(k) = known.iter().find(|k| k.files > 0 && k.head == mr.head && k.base == mr.base) {
            (mr.adds, mr.dels, mr.files) = (k.adds, k.dels, k.files);
        }
        if mr.author != me {
            continue;
        }
        mr.threads_waiting = match known.iter().find(|k| k.iid == mr.iid) {
            Some(k) if k.open_threads == mr.open_threads => k.threads_waiting,
            _ => mr.open_threads,
        };
    }
}

/// Who each MR was stacked on, child to parent: what `snap` stacks now,
/// and what was stacked before on one that has merged since and is still
/// on the board. GitLab moves an MR onto the default branch once the one
/// under it merges and its branch goes, and keeps no word of where it was,
/// so the board remembers it until that one is live.
pub fn remember(was_on: &HashMap<u64, u64>, snap: &Snapshot) -> HashMap<u64, u64> {
    let merged = |i: u64| snap.mr(i).is_some_and(|m| m.reach.is_some());
    let mut now: HashMap<u64, u64> = was_on
        .iter()
        .filter(|&(&c, &p)| snap.mr(c).is_some() && merged(p))
        .map(|(&c, &p)| (c, p))
        .collect();
    now.extend(snap.mrs.iter().filter_map(|m| Some((m.iid, snap.parent(m)?.iid))));
    now
}

/// The MR `mr` is stacked on: the one whose branch it targets, or once that
/// merged and GitLab moved `mr` off it, the one `was_on` remembers it on,
/// or the one whose commits git says it still has.
pub fn under<'a>(snap: &'a Snapshot, was_on: &HashMap<u64, u64>, mr: &Mr) -> Option<&'a Mr> {
    let merged = was_on.get(&mr.iid).copied().or(mr.carries);
    snap.parent(mr).or_else(|| snap.mr(merged?))
}

/// The open MRs stacked on `mr`, at any height, each after the one it is on.
pub fn over<'a>(snap: &'a Snapshot, was_on: &HashMap<u64, u64>, mr: &Mr) -> Vec<&'a Mr> {
    let (_, children) = stacks(snap, was_on);
    stack(mr.iid, &children).into_iter().skip(1).filter_map(|i| snap.mr(i)).filter(|m| m.reach.is_none()).collect()
}

/// The MRs as stacks: the roots, lowest first, and each MR's children, the
/// MRs `under` puts on it.
fn stacks(snap: &Snapshot, was_on: &HashMap<u64, u64>) -> (Vec<u64>, HashMap<u64, Vec<u64>>) {
    let mut mrs: Vec<&Mr> = snap.mrs.iter().collect();
    mrs.sort_by_key(|m| m.iid);
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut roots = vec![];
    for m in &mrs {
        match under(snap, was_on, m).map(|p| p.iid) {
            Some(p) => children.entry(p).or_default().push(m.iid),
            None => roots.push(m.iid),
        }
    }
    // GitLab allows two MRs to target each other's branches. Such a ring has
    // no root, so its lowest MR becomes one, and the ring's way back to it is
    // cut so walking the stack ends.
    let mut reached: HashSet<u64> = roots.iter().flat_map(|&r| stack(r, &children)).collect();
    for m in &mrs {
        if !reached.contains(&m.iid) {
            roots.push(m.iid);
            for v in children.values_mut() {
                v.retain(|&c| c != m.iid);
            }
            reached.extend(stack(m.iid, &children));
        }
    }
    (roots, children)
}

/// What a rebase of the open MR `iid` moves, bottom first: the lowest open
/// MR under it, then every open MR stacked on that, each after the one it
/// is on; and the merged MR that lowest one sits on, if it sits on one,
/// whose commits the rebase leaves out, on the board or, once live, known
/// only by `carries`. A merged MR ends a stack here, so
/// each MR on it is rebased on its own and one that can't be holds up none
/// of the others. Nothing for a merged `iid`.
pub fn layers<'a>(snap: &'a Snapshot, was_on: &HashMap<u64, u64>, iid: u64) -> (Vec<&'a Mr>, Option<u64>) {
    let Some(mut root) = snap.mr(iid).filter(|m| m.reach.is_none()) else {
        return (vec![], None);
    };
    let mut merged = None;
    let mut seen = vec![root.iid];
    while let Some(p) = under(snap, was_on, root).filter(|p| !seen.contains(&p.iid)) {
        if p.reach.is_some() {
            merged = Some(p.iid);
            break;
        }
        seen.push(p.iid);
        root = p;
    }
    let (_, children) = stacks(snap, was_on);
    let open = stack(root.iid, &children)
        .into_iter()
        .filter_map(|i| snap.mr(i))
        .filter(|m| m.reach.is_none())
        .collect();
    (open, merged.or(root.carries))
}

/// A root and every MR stacked on it, top down.
fn stack(root: u64, children: &HashMap<u64, Vec<u64>>) -> Vec<u64> {
    let mut all = vec![root];
    let mut i = 0;
    while i < all.len() {
        all.extend(children.get(&all[i]).into_iter().flatten());
        i += 1;
    }
    all
}

/// What hangs off the default branch, top to bottom: `groups` (yours, each
/// project's, others'), then the branch you are on, a gap between each
/// group there is.
/// The heading of the MRs that wait on your review.
pub const REVIEW: &str = "review";

/// `tops` under `name`; no group when there are none.
fn labeled<'a>(name: &str, tops: impl Iterator<Item = Top<'a>>) -> Vec<Top<'a>> {
    let tops: Vec<Top> = tops.collect();
    if tops.is_empty() {
        return tops;
    }
    std::iter::once(Top::Label(name.to_string())).chain(tops).collect()
}

/// A group for each other project with an MR still on your plate, under
/// the last part of its path.
fn elsewhere(snap: &Snapshot) -> Vec<Vec<Top<'_>>> {
    let me = snap.me.as_str();
    snap.elsewhere
        .iter()
        .map(|(path, mrs)| {
            let name = path.rsplit('/').next().unwrap_or(path);
            let mut mrs: Vec<&Mr> = mrs.iter().filter(|m| !m.approved_by.iter().any(|u| u == me)).collect();
            mrs.sort_by_key(|m| (m.author != me, m.iid));
            labeled(name, mrs.into_iter().map(Top::Elsewhere))
        })
        .collect()
}

fn top_level<'a>(snap: &Snapshot, groups: Vec<Vec<Top<'a>>>) -> Vec<Top<'a>> {
    let mut tops: Vec<Top> = vec![];
    for group in groups {
        if group.is_empty() {
            continue;
        }
        if !tops.is_empty() {
            tops.push(Top::Gap);
        }
        tops.extend(group);
    }
    let here = snap.here.as_str();
    let has_mr = snap.mrs.iter().any(|m| m.source == here);
    if !here.is_empty() && here != snap.default_branch && !has_mr {
        if !tops.is_empty() {
            tops.push(Top::Gap);
        }
        tops.push(Top::Here(here.to_string()));
    }
    tops
}

enum Top<'a> {
    Stack(u64),
    /// One of your tickets with no MR yet that waits on nothing on the board.
    Ticket(&'a Ticket),
    Label(String),
    /// An MR of another project (Snapshot::elsewhere).
    Elsewhere(&'a Mr),
    Gap,
    Here(String),
}

/// What a row of the tree is of: an MR, or a ticket that has no MR yet.
#[derive(Clone, Copy)]
enum Node<'a> {
    Mr(u64),
    Ticket(&'a Ticket),
}

/// Where your tickets with no MR yet go: under the first of its blockers
/// drawn in the tree, an MR or another of these, else at the top of its
/// project. One that hasn't started shows only under something shown,
/// so a project's backlog stays off the board.
struct Waiting<'a> {
    under_mr: HashMap<u64, Vec<&'a Ticket>>,
    under_ticket: HashMap<String, Vec<&'a Ticket>>,
    top: Vec<&'a Ticket>,
}

impl<'a> Waiting<'a> {
    /// `tickets`, `has_mr` and `drawn` (the MR in the tree) by key.
    fn of(tickets: &HashMap<String, &'a Ticket>, has_mr: &HashSet<String>, drawn: &HashMap<String, u64>) -> Waiting<'a> {
        let mut bare: Vec<&'a Ticket> = tickets.iter().filter(|(k, t)| !t.closed && !has_mr.contains(*k)).map(|(_, t)| *t).collect();
        bare.sort_by_key(|t| made(&t.id));
        let bare_keys: HashSet<String> = bare.iter().filter_map(|t| key(&t.id)).collect();
        // What waits on each MR and each ticket, and what waits on nothing.
        let (mut on_mr, mut on_ticket, mut roots) = (BTreeMap::<u64, Vec<_>>::new(), HashMap::<String, Vec<_>>::new(), vec![]);
        for &t in &bare {
            let first = t.blocked_by.iter().filter_map(|b| key(b)).find(|b| drawn.contains_key(b) || bare_keys.contains(b));
            match first.map(|b| (drawn.get(&b).copied(), b)) {
                Some((Some(iid), _)) => on_mr.entry(iid).or_default().push(t),
                Some((None, b)) => on_ticket.entry(b).or_default().push(t),
                None => roots.push(t),
            }
        }
        let mut w = Waiting { under_mr: HashMap::new(), under_ticket: HashMap::new(), top: vec![] };
        let mut reached = HashSet::new();
        for (iid, ts) in on_mr {
            for t in ts {
                w.place(t, Some(Node::Mr(iid)), &on_ticket, &mut reached);
            }
        }
        // Linear lets tickets block each other in a ring, which nothing
        // above reaches; the first of it made is its root, as in stacks().
        for t in roots.into_iter().chain(bare) {
            w.place(t, None, &on_ticket, &mut reached);
        }
        w.top.sort_by_key(|t| made(&t.id));
        w
    }

    /// `t` under `up` when that is shown (None when it isn't, or `t` waits
    /// on nothing), else at the top if `t` has started; then what waits on it.
    fn place(
        &mut self,
        t: &'a Ticket,
        up: Option<Node<'a>>,
        on_ticket: &HashMap<String, Vec<&'a Ticket>>,
        reached: &mut HashSet<String>,
    ) {
        let Some(k) = key(&t.id).filter(|k| reached.insert(k.clone())) else {
            return;
        };
        let spot = match up {
            Some(Node::Mr(iid)) => Some(self.under_mr.entry(iid).or_default()),
            Some(Node::Ticket(u)) => Some(self.under_ticket.entry(u.id.clone()).or_default()),
            None if t.started => Some(&mut self.top),
            None => None,
        };
        let shown = spot.map(|list| list.push(t)).is_some();
        for &kid in on_ticket.get(&k).into_iter().flatten() {
            self.place(kid, shown.then_some(Node::Ticket(t)), on_ticket, reached);
        }
    }
}

/// A ticket's place in the order its team made them: "AP-99" before "AP-100".
fn made(id: &str) -> (&str, u64) {
    let (team, n) = id.rsplit_once('-').unwrap_or((id, ""));
    (team, n.parse().unwrap_or(0))
}

/// Turns stacks into rows, each with the rails that show where it hangs.
struct RowMaker<'a> {
    by_iid: &'a HashMap<u64, &'a Mr>,
    /// The key of the ticket each MR is for.
    keys: &'a HashMap<u64, String>,
    children: &'a HashMap<u64, Vec<u64>>,
    me: &'a str,
    rules: &'a Rules,
    /// Your tickets, by key.
    tickets: &'a HashMap<String, &'a Ticket>,
    waiting: &'a Waiting<'a>,
    workers: &'a Workers,
}

impl<'a> RowMaker<'a> {
    fn forest(&self, tops: &[Top<'a>]) -> Vec<Row> {
        let last = tops.iter().rposition(|t| !matches!(t, Top::Gap | Top::Label(_)));
        let mut rows = vec![];
        for (i, top) in tops.iter().enumerate() {
            let is_last = Some(i) == last;
            match top {
                Top::Stack(iid) => self.node(Node::Mr(*iid), "", is_last, &mut rows),
                Top::Ticket(t) => self.node(Node::Ticket(t), "", is_last, &mut rows),
                Top::Gap => rows.push(Row {
                    rails: "│".into(),
                    wrap_rails: "│".into(),
                    item: Item::Gap,
                }),
                Top::Label(name) => rows.push(Row {
                    rails: "│  ".into(),
                    wrap_rails: "│  ".into(),
                    item: Item::Label {
                        name: name.clone(),
                        lead: None,
                        unread: 0,
                    },
                }),
                Top::Elsewhere(m) => rows.push(Row {
                    rails: branch_rail(is_last),
                    wrap_rails: format!("{}  ", under_rail(is_last)),
                    item: Item::Elsewhere {
                        iid: m.iid,
                        title: row_title(&m.title),
                        mv: move_of(m, self.me, self.rules),
                        url: m.url.clone(),
                    },
                }),
                Top::Here(b) => rows.push(Row {
                    rails: branch_rail(is_last),
                    wrap_rails: format!("{}  ", under_rail(is_last)),
                    item: Item::Here(b.clone()),
                }),
            }
        }
        rows
    }

    /// The node's row, then what hangs off it: the MRs stacked on an MR,
    /// then the tickets waiting on it.
    fn node(&self, n: Node<'a>, prefix: &str, last: bool, rows: &mut Vec<Row>) {
        let (item, mut kids, waiting) = match n {
            Node::Mr(iid) => {
                let m = self.by_iid[&iid];
                let k = self.keys.get(&iid);
                let ticket = k.and_then(|k| self.tickets.get(k));
                let item = Item::Mr {
                    iid,
                    title: row_title(&m.title),
                    branch: if m.author == self.me { self.short(&m.source) } else { m.source.clone() },
                    mv: move_of(m, self.me, self.rules),
                    ticket: ticket.map(|t| t.id.clone()),
                    agent: None,
                };
                let kids: Vec<Node> = self.children.get(&iid).into_iter().flatten().map(|&c| Node::Mr(c)).collect();
                (item, kids, self.waiting.under_mr.get(&iid))
            }
            Node::Ticket(t) => {
                let item = Item::Ticket {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    state: t.state.clone(),
                    started: t.started,
                    waits_on: t.blocked_by.first().cloned(),
                    agent: None,
                };
                (item, vec![], self.waiting.under_ticket.get(&t.id))
            }
        };
        kids.extend(waiting.into_iter().flatten().map(|t| Node::Ticket(t)));
        let under = format!("{prefix}{}", under_rail(last));
        rows.push(Row {
            rails: format!("{prefix}{}", branch_rail(last)),
            wrap_rails: format!("{under}{}", if kids.is_empty() { "  " } else { "│ " }),
            item,
        });
        let n = kids.len();
        for (i, k) in kids.into_iter().enumerate() {
            self.node(k, &under, i + 1 == n, rows);
        }
    }

    /// The Claudes at work on a row, the one that moved last first.
    fn claudes(&self, item: &Item) -> Vec<Worker> {
        match item {
            Item::Mr { iid, .. } => self.workers.on_mr(self.by_iid[iid], self.keys.get(iid)),
            Item::Ticket { id, .. } => key(id).map(|k| self.workers.on_ticket(&k)).unwrap_or_default(),
            _ => vec![],
        }
    }

    /// A branch of yours without your prefix.
    fn short(&self, branch: &str) -> String {
        self.rules
            .prefixes
            .iter()
            .find_map(|p| branch.strip_prefix(p.as_str()))
            .unwrap_or(branch)
            .to_string()
    }
}

fn branch_rail(last: bool) -> String {
    if last { "└─ " } else { "├─ " }.into()
}

/// What runs under a branch: the rail on to its next sibling, if it has one.
fn under_rail(last: bool) -> &'static str {
    if last {
        "   "
    } else {
        "│  "
    }
}

/// What the panel under the board says of one MR.
#[derive(Clone, Debug, PartialEq)]
pub struct Panel {
    pub title: String,
    pub mv: Move,
    /// One fact each, in reading order.
    pub facts: Vec<String>,
}

/// The job that holds a draft's pipeline back until it has the
/// ready-for-ci label, in repos that gate drafts so.
const GATE: &str = "require-ready-for-ci";

/// The panel of `mr`, which `agent` may be at work on. While one is, or it
/// is a draft, the panel doesn't say nobody was asked to review: it isn't
/// ready to ask.
pub fn panel(mr: &Mr, snap: &Snapshot, rules: &Rules, agent: Option<&Worker>) -> Panel {
    let me = snap.me.as_str();
    let mine = mr.author == me;
    let mut facts = vec![];
    if mr.reach.is_none() && !mr.merge_error.is_empty() {
        facts.push(format!("GitLab's last merge failed: {}", mr.merge_error));
    }
    if mine {
        if let Some(age) = mr.split_age.filter(|a| *a >= DAY) {
            let d = (age / DAY) as u64;
            facts.push(format!(
                "split from {} {d} {} ago",
                mr.target,
                plural(d, "day", "days")
            ));
        }
    }
    match mr.pipeline.as_str() {
        "" => {}
        "success" => facts.push("pipeline passed".into()),
        // A draft's gate fails on purpose until it is labeled; its heavy jobs wait on it.
        "failed" if mr.draft && !mr.failed_jobs.is_empty() && mr.failed_jobs.iter().all(|j| j == GATE) => facts.push("CI waits for ready-for-ci".into()),
        "failed" if waits_on_approval(mr, rules) && mr.approved => facts.push("approval check ran before the approval".into()),
        "failed" if waits_on_approval(mr, rules) => facts.push("CI waits for approval".into()),
        "failed" if mr.failed_jobs.is_empty() => facts.push("pipeline failed".into()),
        "failed" => facts.push(format!("{} failed", mr.failed_jobs.join(", "))),
        p if running(p) => facts.push("pipeline running".into()),
        p => facts.push(format!("pipeline {}", p.replace('_', " "))),
    }
    if mr.auto_merge {
        facts.push("merges itself".into());
    }
    match mr.tour {
        Some(Toured::Telling) => facts.push("Claude is touring it".into()),
        Some(Toured::Unread) => facts.push("a tour to read".into()),
        Some(Toured::Read) => facts.push("tour read".into()),
        None => {}
    }
    if mr.open_threads > 0 {
        let waiting = match mr.threads_waiting {
            0 => String::new(),
            n => format!(", {n} waiting on a reply"),
        };
        facts.push(format!(
            "{} open {}{waiting}",
            mr.open_threads,
            plural(mr.open_threads as u64, "thread", "threads")
        ));
    }
    if mine {
        let asked = others(&mr.reviewers, me);
        let approved = others(&mr.approved_by, me);
        let waiting: Vec<&str> = asked
            .iter()
            .copied()
            .filter(|r| !approved.contains(r))
            .collect();
        let working = agent.is_some_and(|w| w.state == State::Busy);
        if asked.is_empty() && approved.is_empty() && !working && !mr.draft {
            facts.push("nobody asked to review".into());
        }
        if !approved.is_empty() {
            facts.push(format!("approved by {}", approved.join(", ")));
        }
        if !waiting.is_empty() {
            facts.push(format!("waiting on {}", waiting.join(", ")));
        }
    } else {
        facts.push(format!("by {}", mr.author));
    }
    match snap.parent(mr) {
        Some(p) => facts.push(format!("on {}", bang(p.iid))),
        None if mr.target != snap.default_branch => facts.push(format!("onto {}", mr.target)),
        None => {}
    }
    facts.push(format!(
        "{} in {} {}",
        size(mr.adds, mr.dels),
        with_commas(mr.files),
        plural(mr.files, "file", "files")
    ));
    Panel {
        title: plain_title(&mr.title),
        mv: move_of(mr, me, rules),
        facts,
    }
}

/// What an MR's row calls it: its title without the draft marker or the
/// ticket id in front, which the move and the row's right side already say.
fn row_title(t: &str) -> String {
    let t = plain_title(t);
    let (first, rest) = t.split_once(' ').unwrap_or((&t, ""));
    let id = first.trim_end_matches(':');
    match key(id) {
        Some(k) if k == id.to_lowercase() && !rest.is_empty() => rest.trim_start().to_string(),
        _ => t,
    }
}

/// The title without GitLab's draft marker, which the move already says.
fn plain_title(t: &str) -> String {
    for p in ["Draft:", "[Draft]", "(Draft)", "WIP:"] {
        if t.len() >= p.len() && t[..p.len()].eq_ignore_ascii_case(p) {
            return t[p.len()..].trim_start().to_string();
        }
    }
    t.to_string()
}

fn plural<'a>(n: u64, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 {
        one
    } else {
        many
    }
}

/// What a board key does to an MR: its writes, in order; the word its row
/// says while they run; and the question asked first, if it asks one.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub writes: Vec<Write>,
    pub doing: &'static str,
    pub question: Option<String>,
}

/// None for a key that does nothing to this MR. Those that can't be taken
/// back with a key (merge, rebase, close, ready) ask first.
pub fn plan(act: Act, mr: &Mr) -> Option<Plan> {
    let iid = mr.iid;
    let (writes, doing, question) = match act {
        // Already set to, it merges itself: nothing to ask.
        Act::Merge if mr.auto_merge => return None,
        // While GitLab still waits on something, m sets it to merge once
        // that's done; the question says what.
        Act::Merge => {
            let head = mr.head.clone();
            let waits: Vec<&str> = [(mr.draft, "it's marked ready"), (running(&mr.pipeline), "its pipeline passes"), (!mr.approved, "it's approved")]
                .into_iter()
                .filter_map(|(waits, what)| waits.then_some(what))
                .collect();
            if waits.is_empty() {
                (
                    vec![Write::Merge { iid, head }],
                    "merging",
                    Some(format!("merge {} into {}?", bang(iid), mr.target)),
                )
            } else {
                (
                    vec![Write::Merge { iid, head }],
                    "setting auto-merge",
                    Some(format!("merge {} into {} once {}?", bang(iid), mr.target, waits.join(" and "))),
                )
            }
        }
        Act::Close => (
            vec![Write::Close { iid }],
            "closing",
            Some(format!("close {}?", bang(iid))),
        ),
        // Never back to draft: out of it, and a pipeline, always together.
        Act::Ready if mr.draft => (
            vec![Write::Ready { iid }, Write::Pipeline { iid }],
            "marking ready",
            Some(format!("mark {} ready and start a pipeline?", bang(iid))),
        ),
        Act::Pipeline => (vec![Write::Pipeline { iid }], "starting a pipeline", None),
        Act::Retry if mr.pipeline_id > 0 => (
            vec![Write::Retry {
                pipeline: mr.pipeline_id,
            }],
            "retrying",
            None,
        ),
        _ => return None,
    };
    Some(Plan {
        writes,
        doing,
        question,
    })
}

/// The reviewers you typed, as a plan.
pub fn reviewers(mr: &Mr, typed: &str) -> Plan {
    Plan {
        writes: vec![Write::Reviewers { iid: mr.iid, names: names(typed) }],
        doing: "asking reviewers",
        question: None,
    }
}

/// The names in a list typed or written with commas, spaces or both.
fn names(list: &str) -> Vec<String> {
    list.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect()
}

/// Who a description's cc line names ("cc: kim@team.example alex@team.example").
pub fn ccs(description: &str) -> Vec<String> {
    description.lines().filter_map(cc_of).last().map(names).unwrap_or_default()
}

/// What a line of a description names, if it is the cc line.
fn cc_of(line: &str) -> Option<&str> {
    let l = line.trim_start();
    l.get(..3).filter(|s| s.eq_ignore_ascii_case("cc:")).map(|_| &l[3..])
}

/// The description, as read, with its cc line naming who you typed: in
/// place of the one there, else at the end; none when you typed no one.
pub fn cc(mr: &Mr, description: &str, typed: &str) -> Plan {
    let typed = names(typed);
    let line = (!typed.is_empty()).then(|| format!("cc: {}", typed.join(" ")));
    let mut lines: Vec<&str> = description.trim_end().split('\n').collect();
    match (lines.iter().rposition(|l| cc_of(l).is_some()), &line) {
        (Some(i), Some(l)) => lines[i] = l,
        (Some(i), None) => drop(lines.remove(i)),
        (None, Some(l)) => lines.extend(["", l]),
        (None, None) => {}
    }
    Plan {
        writes: vec![Write::Description { iid: mr.iid, text: lines.join("\n").trim().to_string() }],
        doing: "setting cc",
        question: None,
    }
}

/// Approving, with `note` said on the MR first when there is one.
pub fn approve(mr: &Mr, note: &str) -> Plan {
    let mut writes = vec![];
    if !note.trim().is_empty() {
        writes.push(Write::Comment {
            iid: mr.iid,
            at: At::Mr,
            body: note.trim().to_string(),
        });
    }
    writes.push(Write::Approve {
        iid: mr.iid,
        head: mr.head.clone(),
    });
    Plan {
        writes,
        doing: "approving",
        question: None,
    }
}

/// Who could review, but you: the project's `members`, and everyone the
/// board has seen, which brings in the bots that review, like a review bot.
pub fn people(snap: &Snapshot, members: &[String]) -> Vec<String> {
    let mut all: Vec<String> = snap
        .mrs
        .iter()
        .flat_map(|m| {
            std::iter::once(&m.author)
                .chain(&m.reviewers)
                .chain(&m.approved_by)
        })
        .chain(members)
        .filter(|n| **n != snap.me)
        .cloned()
        .collect();
    all.sort();
    all.dedup();
    all
}

/// `typed` split before the name being typed, and that name.
pub fn split_at_typing(typed: &str) -> (&str, &str) {
    typed.split_at(typed.rfind([',', ' ']).map_or(0, |i| i + 1))
}

/// The people whose names start with the one being typed.
pub fn matches<'a>(typed: &str, people: &'a [String]) -> Vec<&'a str> {
    let part = split_at_typing(typed).1.trim().to_lowercase();
    people
        .iter()
        .filter(|p| p.to_lowercase().starts_with(&part))
        .map(String::as_str)
        .collect()
}

/// The name being typed, completed to the `nth` (cycling) of those that fit.
pub fn complete(typed: &str, people: &[String], nth: usize) -> String {
    let done = split_at_typing(typed).0;
    let fits = matches(typed, people);
    match fits.get(nth % fits.len().max(1)) {
        Some(p) => format!("{done}{}{p}", if done.ends_with(',') { " " } else { "" }),
        None => typed.to_string(),
    }
}

/// 1354 as "1,354".
pub fn with_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// An MR's number as ot shows it, "!12_345", grouped so long ones read at a
/// glance. GitLab only links the plain "!12345", so text it reads keeps that.
pub fn bang(iid: u64) -> String {
    format!("!{}", with_commas(iid).replace(',', "_"))
}

/// "+1,354 −514", with a real minus.
pub fn size(adds: u64, dels: u64) -> String {
    format!("+{} \u{2212}{}", with_commas(adds), with_commas(dels))
}

#[cfg(test)]
pub mod fixture {
    //! A made-up team: sam is you, alex and kim ask for reviews.
    use super::*;
    use crate::claude::{Agent, Turn, Who};

    pub const NOW: i64 = 1_800_000_000;

    pub fn rules() -> Rules {
        Rules {
            prefixes: vec!["sam/".into(), "old/".into()],
            stale_job: Some("stale-check".into()),
            stale_days: Some(4),
            approval_job: Some("approval-check".into()),
            deploy_job: None,
            agents: vec![],
        }
    }

    pub fn mr(iid: u64, author: &str, source: &str, target: &str) -> Mr {
        let words = source.rsplit('/').next().unwrap_or(source).replace('-', " ");
        let mut title: Vec<char> = words.chars().collect();
        title[0] = title[0].to_ascii_uppercase();
        Mr {
            iid,
            title: title.into_iter().collect(),
            author: author.into(),
            source: source.into(),
            target: target.into(),
            url: format!("https://git.example/team/app/-/merge_requests/{iid}"),
            updated: NOW - DAY,
            reviewers: vec!["kim".into()],
            pipeline: "success".into(),
            adds: 12,
            dels: 3,
            files: 2,
            ..Default::default()
        }
    }

    fn turn(who: Who, text: &str, at: i64) -> Turn {
        Turn {
            who,
            text: text.into(),
            at,
            times: 1,
            agent: None,
        }
    }

    pub fn sessions() -> Vec<Session> {
        vec![
            Session {
                id: "s1".into(),
                title: "A fresh board".into(),
                branch: "sam/cache-keys".into(),
                cwd: "/home/sam/app".into(),
                pid: None,
                works_on: None,
                state: State::Busy,
                at: NOW - 90,
                started: NOW - 2 * 3600,
                turns: vec![
                    turn(Who::You, "make the board fresh", NOW - 2 * 3600),
                    turn(Who::Tool, "reading src/main.rs", NOW - 2 * 3600 + 20),
                    turn(
                        Who::Claude,
                        "The fetcher waits on the UI thread. Moving it.",
                        NOW - 2 * 3600 + 60,
                    ),
                    turn(Who::Tool, "editing src/main.rs", NOW - 200),
                    Turn {
                        agent: Some(Agent {
                            tool_id: "toolu_1".into(),
                            turns: vec![
                                turn(Who::You, "Review the diff for design complexity.", NOW - 180),
                                turn(Who::Tool, "reading src/main.rs", NOW - 170),
                                turn(Who::Claude, "The fetcher is fine. One note on the writer.", NOW - 90),
                            ],
                            ..Default::default()
                        }),
                        ..turn(Who::Tool, "an agent: Review the fetcher", NOW - 180)
                    },
                ],
                cost: 1.25,
                api_error: false,
            },
            Session {
                id: "s2".into(),
                title: "Why the parser's error paths read better apart".into(),
                branch: "sam/parser-errors".into(),
                cwd: "/home/sam/app".into(),
                pid: None,
                works_on: None,
                state: State::Idle,
                at: NOW - 25 * 60,
                started: NOW - 3 * 3600,
                turns: vec![
                    turn(Who::You, "Split the parser's error paths from its happy path. Each should read alone, and the tests should not care which is which.", NOW - 3 * 3600),
                    turn(Who::Tool, "reading src/parser.rs", NOW - 3 * 3600 + 5),
                    turn(Who::Tool, "searching for ParseError", NOW - 3 * 3600 + 9),
                    turn(Who::Claude, "Three error paths share one match arm with the happy path. I'll move them to errors.rs first.\n\nThe tests stay where they are.", NOW - 3 * 3600 + 40),
                    turn(Who::Tool, "editing src/errors.rs", NOW - 3 * 3600 + 90),
                    Turn {
                        times: 3,
                        ..turn(Who::Tool, "editing src/parser.rs", NOW - 3 * 3600 + 120)
                    },
                    turn(Who::Tool, "Run the tests", NOW - 3 * 3600 + 130),
                    turn(Who::Claude, "The errors module is done; the tests pass. Want the happy path next?", NOW - 25 * 60),
                ],
                cost: 0.4,
                api_error: false,
            },
        ]
    }

    pub fn snapshot() -> Snapshot {
        let mut mrs = vec![];
        let mut m = mr(101, "sam", "sam/parser-cleanup", "main");
        m.title =
            "Draft: Split the parser's error paths from its happy path so each reads alone".into();
        m.draft = false;
        m.pipeline = "failed".into();
        m.failed_jobs = vec!["stale-check".into()];
        m.split_age = Some(6 * DAY);
        m.reviewers = vec![];
        m.approved = true;
        m.adds = 1083;
        m.dels = 72;
        m.files = 12;
        mrs.push(m);
        let mut m = mr(102, "sam", "sam/parser-errors", "sam/parser-cleanup");
        m.reviewers = vec![];
        mrs.push(m);
        let mut m = mr(103, "sam", "sam/parser-ab", "sam/parser-errors");
        m.draft = true;
        mrs.push(m);
        let mut m = mr(104, "sam", "sam/cache-keys", "main");
        m.pipeline = "failed".into();
        m.failed_jobs = vec!["unit-tests".into(), "lint".into()];
        mrs.push(m);
        let mut m = mr(105, "sam", "sam/retry-budget", "main");
        m.approved = true;
        m.mergeable = true;
        m.approved_by = vec!["kim".into()];
        mrs.push(m);
        let mut m = mr(
            106,
            "sam",
            "sam/a-branch-name-long-enough-that-it-has-to-wrap-under-its-own-column",
            "main",
        );
        m.open_threads = 3;
        mrs.push(m);
        let mut m = mr(107, "sam", "sam/warm-cache", "main");
        m.pipeline = "running".into();
        mrs.push(m);
        mrs.push(mr(108, "sam", "old/quiet-but-sent", "main"));
        // Approved, so mergeable once green, and already set to be.
        let mut m = mr(109, "sam", "sam/lands-itself", "main");
        m.pipeline = "running".into();
        m.auto_merge = true;
        m.approved = true;
        m.mergeable = true;
        mrs.push(m);
        mrs.push(mr(201, "alex", "alex/route-table", "main"));
        let mut m = mr(202, "kim", "kim/flag-cleanup", "main");
        m.approved_by = vec!["sam".into()];
        m.reviewers = vec!["sam".into()];
        mrs.push(m);
        mrs.push(mr(203, "kim", "kim/flag-cleanup-two", "kim/flag-cleanup"));
        // Approved by you and nothing under it waiting: off the board.
        let mut m = mr(204, "kim", "kim/done-and-dusted", "main");
        m.approved_by = vec!["sam".into()];
        mrs.push(m);
        for (iid, source, target) in [
            (110, "sam/old-idea", "main"),
            (111, "sam/old-idea-two", "sam/old-idea"),
            (112, "sam/forgotten", "main"),
        ] {
            let mut m = mr(iid, "sam", source, target);
            m.reviewers = vec!["sam".into()];
            m.updated = NOW - 59 * DAY;
            mrs.push(m);
        }
        Snapshot {
            me: "sam".into(),
            default_branch: "main".into(),
            as_of: NOW - 60,
            mrs,
            here: "sam/scratch".into(),
            ..Default::default()
        }
    }

    /// A ticket swarm on top of snapshot(): AP-1's MR !301 with AP-2's
    /// stacked on it, AP-3 waiting on AP-2 and AP-6 on AP-3 with no MR
    /// yet, AP-4 started without one, and AP-5 in the backlog.
    pub fn swarm() -> (Snapshot, Vec<Ticket>, Vec<Session>) {
        let mut snap = snapshot();
        snap.mrs.push(Mr { title: "AP-1 Load the grammar from one file".into(), ..mr(301, "sam", "sam/ap-1-grammar-file", "main") });
        snap.mrs.push(Mr { title: "Draft: AP-2 Recover from errors in the parser".into(), ..mr(302, "sam", "sam/ap-2-recovery", "sam/ap-1-grammar-file") });
        let ticket = |n: u32, title: &str, started: bool, blocked_by: &[&str]| Ticket {
            id: format!("AP-{n}"),
            title: title.into(),
            url: format!("https://linear.example/AP-{n}"),
            state: if started { "In Progress" } else { "Todo" }.into(),
            started,
            project: "Parser migration".into(),
            project_url: "https://linear.example/project/parser-migration".into(),
            blocked_by: blocked_by.iter().map(|b| b.to_string()).collect(),
            ..Default::default()
        };
        let mut tickets = vec![
            ticket(1, "Read the grammar from one file", true, &[]),
            ticket(2, "Error recovery in the parser", true, &["AP-1"]),
            ticket(3, "Parser lookup tables", false, &["AP-2"]),
            ticket(4, "Line numbers in parse errors", true, &[]),
            ticket(5, "Backfill line numbers", false, &[]),
            ticket(6, "Alert on parser slowdowns", false, &["AP-3"]),
            Ticket { has_mr: true, ..ticket(7, "Already live", true, &[]) },
        ];
        tickets[1].comment = "Pushed b927a3d: the parser reads by window.\n\nCheck: types pass.".into();
        tickets[1].commented = NOW - 41 * 60;
        let agent = |name: &str, waiting: bool, doing: &str| Turn {
            agent: Some(Agent {
                name: name.into(),
                waiting,
                turns: vec![turn(Who::You, "Build it.", NOW - 3600), turn(Who::Tool, doing, NOW - 6 * 60)],
                ..Default::default()
            }),
            ..turn(Who::Tool, &format!("an agent: Build {name}"), NOW - 3600)
        };
        let lead = Session {
            id: "s3".into(),
            title: "Parser migration agents".into(),
            cwd: "/home/sam/app".into(),
            state: State::Idle,
            at: NOW - 120,
            started: NOW - 4 * 3600,
            turns: vec![agent("ap-2", false, "editing src/recover.rs"), agent("ap-4", true, "Run the tests")],
            ..Default::default()
        };
        (snap, tickets, vec![lead])
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;

    #[test]
    fn a_stack_stays_whole_until_its_merged_ones_are_live() {
        let mut snap = Snapshot {
            me: "sam".into(),
            default_branch: "main".into(),
            mrs: vec![mr(1, "sam", "sam/a", "main"), mr(2, "sam", "sam/b", "sam/a"), mr(3, "sam", "sam/c", "sam/b")],
            ..Default::default()
        };
        let rows = |snap: &Snapshot, was: &HashMap<u64, u64>| -> Vec<String> {
            board(snap, &rules(), was, &[], &[], &[], &[], NOW, &Seen::default())
                .tree
                .iter()
                .filter_map(|r| match &r.item {
                    Item::Mr { iid, .. } => Some(format!("{}{iid}", r.rails)),
                    _ => None,
                })
                .collect()
        };
        let was = remember(&HashMap::new(), &snap);
        assert_eq!(was, HashMap::from([(2, 1), (3, 2)]));
        // !1 merges, and GitLab moves !2 onto main.
        snap.mrs[0].reach = Some(Reach::Merged);
        snap.mrs[1].target = "main".into();
        let was = remember(&was, &snap);
        assert_eq!(rows(&snap, &was), ["└─ 1", "   └─ 2", "      └─ 3"]);
        // !1 is live, so off the board, and !2 is a stack of its own.
        snap.mrs.remove(0);
        let was = remember(&was, &snap);
        assert_eq!(was, HashMap::from([(3, 2)]));
        assert_eq!(rows(&snap, &was), ["└─ 2", "   └─ 3"]);
        // !3 moved onto main by hand while !2 is open: drawn where GitLab has it.
        snap.mrs[1].target = "main".into();
        assert_eq!(remember(&was, &snap), HashMap::new());
    }

    fn moves(snap: &Snapshot) -> Vec<(u64, String)> {
        let mut v: Vec<(u64, String)> = snap
            .mrs
            .iter()
            .map(|m| (m.iid, move_of(m, &snap.me, &rules()).word()))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn each_row_gets_the_first_move_that_applies() {
        let got = moves(&snapshot());
        let want = [
            (101, "rebase it"),
            (102, "ask for review"),
            (103, "draft"),
            (104, "pipeline broke"),
            (105, "merge it"),
            (106, "answer 3 threads"),
            (107, "running"),
            (108, "in review"),
            (109, "merges itself"),
            (110, "ask for review"),
            (111, "ask for review"),
            (112, "ask for review"),
            (201, "review it"),
            (202, "you approved"),
            (203, "review it"),
            (204, "you approved"),
        ];
        assert_eq!(got, want.map(|(i, w)| (i, w.to_string())));
    }

    #[test]
    fn an_agents_draft_is_yours_to_mark_ready_then_yours_to_review() {
        let agent = Rules { agents: vec!["bot".into()], ..rules() };
        let mut m = mr(1, "bot", "ap-1-x", "main");
        m.draft = true;
        assert_eq!(move_of(&m, "sam", &agent), Move::Draft);
        assert_eq!(move_of(&m, "sam", &rules()), Move::Review, "not an agent of yours");
        m.draft = false;
        assert_eq!(move_of(&m, "sam", &agent), Move::Review);
    }

    #[test]
    fn threads_where_you_spoke_last_wait_on_someone_else() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.reviewers = vec!["kim".into()];
        m.open_threads = 2;
        m.threads_waiting = 2;
        let mv = move_of(&m, "sam", &rules());
        assert_eq!(mv.word(), "in review");
        assert_eq!(also(&m, mv, "sam"), ["2 threads waiting"]);
        m.threads_waiting = 1;
        let mv = move_of(&m, "sam", &rules());
        assert_eq!(mv.word(), "answer 1 thread");
        assert_eq!(also(&m, mv, "sam"), ["1 thread waiting"]);
    }

    #[test]
    fn a_merged_mr_says_how_far_it_has_got() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.reach = Some(Reach::Merged);
        assert_eq!(move_of(&m, "sam", &rules()).word(), "merged");
        m.reach = Some(Reach::Deploying);
        assert_eq!(move_of(&m, "sam", &rules()).word(), "deploying");
    }

    #[test]
    fn each_mr_on_one_that_merged_is_rebased_on_its_own_past_it() {
        // !1 with two on it, !2 and !3, and !4 on !3.
        let mut snap = Snapshot {
            me: "sam".into(),
            default_branch: "main".into(),
            mrs: vec![
                mr(1, "sam", "sam/base", "main"),
                mr(2, "sam", "sam/left", "sam/base"),
                mr(3, "sam", "sam/right", "sam/base"),
                mr(4, "sam", "sam/top", "sam/right"),
            ],
            ..Default::default()
        };
        let of = |snap: &Snapshot, was: &HashMap<u64, u64>, iid| {
            let (layers, merged) = layers(snap, was, iid);
            (layers.iter().map(|m| m.iid).collect::<Vec<_>>(), merged)
        };
        let was = remember(&HashMap::new(), &snap);
        assert_eq!(of(&snap, &was, 4), (vec![1, 2, 3, 4], None), "all of it, while it is all open");
        // !1 merges, and GitLab moves !2 and !3 onto main.
        snap.mrs[0].reach = Some(Reach::Merged);
        snap.mrs[1].target = "main".into();
        snap.mrs[2].target = "main".into();
        let was = remember(&was, &snap);
        assert_eq!(of(&snap, &was, 4), (vec![3, 4], Some(1)));
        assert_eq!(of(&snap, &was, 2), (vec![2], Some(1)));
        assert_eq!(of(&snap, &was, 1), (vec![], None), "a merged one has nothing to rebase");
        // ot never saw !3 on !1, but git says it still has !1's commits.
        snap.mrs[2].carries = Some(1);
        assert_eq!(of(&snap, &HashMap::new(), 4), (vec![3, 4], Some(1)));
        // !1 is live and off the board, and !3 still has its commits.
        snap.mrs.remove(0);
        assert_eq!(of(&snap, &HashMap::new(), 4), (vec![3, 4], Some(1)));
    }

    #[test]
    fn a_stale_job_failing_alongside_another_is_a_break() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.pipeline = "failed".into();
        m.failed_jobs = vec!["stale-check".into(), "unit-tests".into()];
        assert_eq!(move_of(&m, "sam", &rules()), Move::Broke);
    }

    #[test]
    fn an_old_base_is_a_rebase_even_before_ci_says_so() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.split_age = Some(5 * DAY);
        m.approved = true;
        assert_eq!(move_of(&m, "sam", &rules()), Move::Rebase);
        // CI counts whole days, so four and a half is still fine.
        m.split_age = Some(4 * DAY + DAY / 2);
        assert_ne!(move_of(&m, "sam", &rules()), Move::Rebase);
    }

    #[test]
    fn a_stale_base_waits_on_review_until_approved() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.split_age = Some(20 * DAY);
        m.pipeline = "failed".into();
        m.failed_jobs = vec!["stale-check".into()];
        m.reviewers = vec!["kim".into()];
        assert_eq!(move_of(&m, "sam", &rules()), Move::InReview);
    }

    #[test]
    fn without_a_configured_stale_job_its_failure_is_a_break() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.pipeline = "failed".into();
        m.failed_jobs = vec!["stale-check".into()];
        assert_eq!(move_of(&m, "sam", &Rules::default()), Move::Broke);
    }

    #[test]
    fn failing_only_the_approval_job_waits_on_review() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.pipeline = "failed".into();
        m.failed_jobs = vec!["approval-check".into()];
        m.reviewers = vec![];
        assert_eq!(move_of(&m, "sam", &rules()), Move::AskReview);
        m.reviewers = vec!["alex".into()];
        assert_eq!(move_of(&m, "sam", &rules()), Move::InReview);
        m.approved = true;
        assert_eq!(move_of(&m, "sam", &rules()), Move::Rerun);
        m.pipeline = "".into();
        m.failed_jobs = vec![];
        assert_eq!(move_of(&m, "sam", &rules()), Move::StartPipeline, "moved onto main, no pipeline yet");
        m.failed_jobs = vec!["approval-check".into()];
        m.pipeline = "failed".into();
        m.failed_jobs.push("unit-tests".into());
        assert_eq!(move_of(&m, "sam", &rules()), Move::Broke);
    }

    #[test]
    fn asking_only_yourself_is_not_asking_for_review() {
        let mut m = mr(1, "sam", "sam/x", "main");
        m.reviewers = vec!["sam".into()];
        assert_eq!(move_of(&m, "sam", &rules()), Move::AskReview);
    }

    #[test]
    fn another_projects_mrs_draw_under_its_name_apart_from_this_ones() {
        let mut snap = snapshot();
        let mut done = mr(7, "ana", "ana/old", "main");
        done.approved_by = vec!["sam".into()];
        // The same iid as one of this project's, which it must not stand for.
        snap.elsewhere.insert("team/data".into(), vec![mr(101, "sam", "sam/dbt-model", "main"), done]);
        let b = board(&snap, &rules(), &HashMap::new(), &[], &[], &[], &[], NOW, &Seen::default());
        let rows = lines(&b.tree);
        let at = rows.iter().position(|l| l.ends_with("data")).expect("its name heads its MRs");
        assert!(rows[at + 1].contains("Dbt model") && rows[at + 1].ends_with("!101"), "{rows:#?}");
        assert_eq!(rows[at + 2], "│", "one you approved is off your plate: {rows:#?}");
        assert!(rows[..at].iter().any(|l| l.contains("!101")), "this project's !101 still draws");
        let review = rows.iter().position(|l| l.ends_with(REVIEW)).unwrap();
        assert!(at < review, "your review is always the last section: {rows:#?}");
    }

    fn lines(rows: &[Row]) -> Vec<String> {
        let agent = |a: &Option<Worker>| a.as_ref().map_or(String::new(), |w| format!(" [{} {}]", w.name, w.state.word()));
        rows.iter()
            .map(|r| match &r.item {
                Item::Mr { iid, branch, mv, ticket, agent: a, .. } => {
                    let ticket = ticket.as_ref().map_or(String::new(), |t| format!(" {t}"));
                    format!("{}{} {branch} {} !{iid}{ticket}{}", r.rails, mv.glyph(), mv.word(), agent(a))
                }
                Item::Ticket { id, title, state, waits_on, agent: a, .. } => {
                    let waits = waits_on.as_ref().map_or(String::new(), |w| format!(" waits on {w}"));
                    format!("{}{title} {id} {state}{waits}{}", r.rails, agent(a))
                }
                Item::Label { name, lead, .. } => format!("{}{name}{}", r.rails, agent(lead)),
                Item::Gap => r.rails.clone(),
                Item::Here(b) => format!("{}◆ {b}", r.rails),
                Item::Claude {
                    title,
                    state,
                    doing,
                    ago,
                    ..
                } => format!("{} {title} {} {ago} / {doing}", state.glyph(), state.word()),
                Item::Terminal { name, state, mr, .. } => {
                    let mr = mr.map_or(String::new(), |i| format!(" !{i}"));
                    format!("{}{name} {state:?}{mr}", r.rails)
                }
                Item::Elsewhere { iid, title, mv, .. } => format!("{}{} {title} {} !{iid}", r.rails, mv.glyph(), mv.word()),
            })
            .collect()
    }

    #[test]
    fn claudes_sessions_are_rows_of_their_own() {
        let b = board(&snapshot(), &rules(), &HashMap::new(), &sessions(), &[], &[], &[], NOW, &Seen::default());
        assert_eq!(
            lines(&b.claude),
            [
                "◐ A fresh board working 1m / The fetcher is fine. One note on the writer.",
                "○ Why the parser's error paths read better apart idle 25m / The errors module is done; the tests pass. Want the happy path next?",
            ]
        );
    }

    #[test]
    fn the_board_is_yours_then_others_then_where_you_are() {
        let b = board(&snapshot(), &rules(), &HashMap::new(), &[], &[], &[], &[], NOW, &Seen::default());
        assert_eq!(
            lines(&b.tree),
            [
                "├─ ● parser-cleanup rebase it !101",
                "│  └─ ● parser-errors ask for review !102",
                "│     └─ · parser-ab draft !103",
                "├─ ● cache-keys pipeline broke !104",
                "├─ ● retry-budget merge it !105",
                "├─ ● a-branch-name-long-enough-that-it-has-to-wrap-under-its-own-column answer 3 threads !106",
                "├─ ◐ warm-cache running !107",
                "├─ ○ quiet-but-sent in review !108",
                "├─ ◐ lands-itself merges itself !109",
                "│",
                "│  review",
                "├─ ● alex/route-table review it !201",
                "├─ ✓ kim/flag-cleanup you approved !202",
                "│  └─ ● kim/flag-cleanup-two review it !203",
                "│",
                "└─ ◆ sam/scratch",
            ]
        );
        assert_eq!(
            lines(&b.not_sent),
            [
                "├─ ● old-idea ask for review !110",
                "│  └─ ● old-idea-two ask for review !111",
                "└─ ● forgotten ask for review !112"
            ]
        );
    }

    #[test]
    fn a_wrapped_line_continues_the_rails_under_it() {
        let b = board(&snapshot(), &rules(), &HashMap::new(), &[], &[], &[], &[], NOW, &Seen::default());
        let parent = &b.tree[0];
        assert_eq!(
            (parent.rails.as_str(), parent.wrap_rails.as_str()),
            ("├─ ", "│  │ ")
        );
        let leaf = &b.tree[2];
        assert_eq!(
            (leaf.rails.as_str(), leaf.wrap_rails.as_str()),
            ("│     └─ ", "│          ")
        );
    }

    #[test]
    fn a_quiet_stack_stays_up_while_any_of_it_is_sent() {
        let mut snap = snapshot();
        snap.mrs
            .iter_mut()
            .find(|m| m.iid == 111)
            .unwrap()
            .reviewers = vec!["kim".into()];
        let b = board(&snap, &rules(), &HashMap::new(), &[], &[], &[], &[], NOW, &Seen::default());
        assert_eq!(lines(&b.not_sent), ["└─ ● forgotten ask for review !112"]);
        assert!(lines(&b.tree).iter().any(|l| l.contains("!110")));
    }

    #[test]
    fn no_here_row_on_the_default_branch_or_a_listed_one() {
        let mut snap = snapshot();
        for here in ["main", "sam/cache-keys", ""] {
            snap.here = here.into();
            let b = board(&snap, &rules(), &HashMap::new(), &[], &[], &[], &[], NOW, &Seen::default());
            assert!(
                !b.tree.iter().any(|r| matches!(r.item, Item::Here(_))),
                "{here}"
            );
        }
    }

    #[test]
    fn two_mrs_targeting_each_other_still_show() {
        let snap = Snapshot {
            me: "sam".into(),
            mrs: vec![mr(1, "sam", "a", "b"), mr(2, "sam", "b", "a")],
            ..Default::default()
        };
        let b = board(&snap, &Rules::default(), &HashMap::new(), &[], &[], &[], &[], NOW, &Seen::default());
        assert_eq!(
            lines(&b.tree),
            ["└─ ○ a in review !1", "   └─ ○ b in review !2"]
        );
    }

    #[test]
    fn the_tree_and_the_panel_agree_on_what_an_mr_sits_on() {
        let mut snap = snapshot();
        // GitLab allows two open MRs from one branch when their targets differ.
        snap.mrs
            .push(mr(230, "alex", "alex/route-table", "release"));
        snap.mrs
            .push(mr(240, "kim", "kim/routes-on-top", "alex/route-table"));
        let b = board(&snap, &rules(), &HashMap::new(), &[], &[], &[], &[], NOW, &Seen::default());
        let under = lines(&b.tree);
        let at = under.iter().position(|l| l.contains("!240")).unwrap();
        assert!(under[at - 1].contains("!201"), "{under:#?}");
        assert!(panel(snap.mr(240).unwrap(), &snap, &rules(), None)
            .facts
            .contains(&"on !201".to_string()));
    }

    #[test]
    fn the_panel_leads_with_why_gitlab_could_not_merge_it() {
        let mut snap = snapshot();
        snap.mrs.iter_mut().find(|m| m.iid == 105).unwrap().merge_error = "Merge failed: another merge is in progress".into();
        let p = panel(snap.mr(105).unwrap(), &snap, &rules(), None);
        assert_eq!(p.facts[0], "GitLab's last merge failed: Merge failed: another merge is in progress");
    }

    #[test]
    fn the_panel_lists_one_fact_each() {
        let snap = snapshot();
        let p = panel(snap.mr(101).unwrap(), &snap, &rules(), None);
        assert_eq!(
            p.title,
            "Split the parser's error paths from its happy path so each reads alone"
        );
        assert_eq!(p.mv, Move::Rebase);
        assert_eq!(
            p.facts,
            [
                "split from main 6 days ago",
                "stale-check failed",
                "nobody asked to review",
                "+1,083 \u{2212}72 in 12 files"
            ]
        );
        let p = panel(snap.mr(203).unwrap(), &snap, &rules(), None);
        assert_eq!(
            p.facts,
            [
                "pipeline passed",
                "by kim",
                "on !202",
                "+12 \u{2212}3 in 2 files"
            ]
        );
        let p = panel(snap.mr(105).unwrap(), &snap, &rules(), None);
        assert_eq!(
            p.facts,
            [
                "pipeline passed",
                "approved by kim",
                "+12 \u{2212}3 in 2 files"
            ]
        );
    }

    #[test]
    fn keys_plan_their_writes_and_the_lasting_ones_ask() {
        let snap = snapshot();
        let p = plan(Act::Merge, snap.mr(105).unwrap()).unwrap();
        assert_eq!(
            p.writes,
            [Write::Merge {
                iid: 105,
                head: String::new()
            }]
        );
        assert_eq!(p.question.as_deref(), Some("merge !105 into main?"));
        let p = plan(Act::Merge, snap.mr(107).unwrap()).unwrap();
        assert_eq!(
            p.writes,
            [Write::Merge {
                iid: 107,
                head: String::new()
            }],
            "m on a running pipeline sets auto-merge"
        );
        assert_eq!(
            p.question.as_deref(),
            Some("merge !107 into main once its pipeline passes and it's approved?")
        );
        let p = plan(Act::Merge, snap.mr(108).unwrap()).unwrap();
        assert!(matches!(p.writes[..], [Write::Merge { iid: 108, .. }]), "and on one still in review");
        assert_eq!(p.question.as_deref(), Some("merge !108 into main once it's approved?"));
        let p = plan(Act::Ready, snap.mr(103).unwrap()).unwrap();
        assert_eq!(
            p.writes,
            [Write::Ready { iid: 103 }, Write::Pipeline { iid: 103 }],
            "ready and a pipeline, always both"
        );
        assert!(
            plan(Act::Ready, snap.mr(105).unwrap()).is_none(),
            "R never puts one back into draft"
        );
        assert!(
            plan(Act::Merge, snap.mr(109).unwrap()).is_none(),
            "m leaves one that merges itself alone"
        );
        assert!(
            plan(Act::Retry, snap.mr(104).unwrap()).is_none(),
            "nothing to retry without a pipeline's id"
        );
        assert!(
            plan(Act::Approve, snap.mr(201).unwrap()).is_none(),
            "A asks how to approve instead of planning on its own"
        );
        let p = approve(snap.mr(201).unwrap(), " nice ");
        assert_eq!(
            p.writes,
            [
                Write::Comment {
                    iid: 201,
                    at: At::Mr,
                    body: "nice".into()
                },
                Write::Approve {
                    iid: 201,
                    head: String::new()
                }
            ]
        );
        assert_eq!(approve(snap.mr(201).unwrap(), "  ").writes.len(), 1);
    }

    #[test]
    fn reviewer_names_complete_from_the_project_and_the_board() {
        let all = people(&snapshot(), &["zoe".into(), "kim".into(), "sam".into()]);
        assert_eq!(all, ["alex", "kim", "zoe"]);
        assert_eq!(complete("k", &all, 0), "kim");
        assert_eq!(complete("kim, a", &all, 0), "kim, alex");
        assert_eq!(complete("", &all, 1), "kim");
        assert_eq!(complete("zed", &all, 0), "zed");
        assert_eq!(
            reviewers(snapshot().mr(105).unwrap(), "kim, alex ").writes,
            [Write::Reviewers {
                iid: 105,
                names: vec!["kim".into(), "alex".into()]
            }]
        );
    }

    #[test]
    fn the_cc_line_is_read_and_replaced_added_or_dropped() {
        assert_eq!(ccs("Fixes it.\r\n\r\nCC: kim@team.example, alex@team.example\r\n"), ["kim@team.example", "alex@team.example"]);
        assert!(ccs("Fixes it.\n\nThe ccs of a description.").is_empty());
        let mr = snapshot().mr(105).cloned().unwrap();
        let text = |description: &str, typed: &str| match &cc(&mr, description, typed).writes[..] {
            [Write::Description { iid: 105, text }] => text.clone(),
            w => panic!("{w:?}"),
        };
        assert_eq!(text("Fixes it.\n", "kim@team.example "), "Fixes it.\n\ncc: kim@team.example");
        assert_eq!(text("", "kim@team.example"), "cc: kim@team.example");
        assert_eq!(
            text("Fixes it.\n\ncc: kim@team.example\n\n<!-- bot -->", "kim@team.example alex@team.example"),
            "Fixes it.\n\ncc: kim@team.example alex@team.example\n\n<!-- bot -->"
        );
        assert_eq!(text("Fixes it.\n\ncc: kim@team.example", " "), "Fixes it.");
    }

    #[test]
    fn numbers_get_commas_and_a_real_minus() {
        assert_eq!(size(1354, 514), "+1,354 \u{2212}514");
        assert_eq!(with_commas(0), "0");
        assert_eq!(with_commas(999), "999");
        assert_eq!(with_commas(1_000_000), "1,000,000");
    }

    #[test]
    fn mr_numbers_group_in_threes() {
        assert_eq!(bang(7), "!7");
        assert_eq!(bang(102), "!102");
        assert_eq!(bang(1234), "!1_234");
        assert_eq!(bang(12345), "!12_345");
        assert_eq!(bang(1234567), "!1_234_567");
    }

    #[test]
    fn a_branch_or_an_agent_is_for_the_ticket_its_name_starts_with() {
        assert_eq!(key("sam/ap-899-parser-lookup-tables").as_deref(), Some("ap-899"));
        assert_eq!(key("ap-899").as_deref(), Some("ap-899"));
        assert_eq!(key("AP-899").as_deref(), Some("ap-899"));
        assert_eq!(key("sam/ap-8990-other"), Some("ap-8990".into()), "ap-899 and ap-8990 are two");
        for none in ["sam/parser-cleanup", "sql-audit", "sam/ap-", "sam/-12-x"] {
            assert_eq!(key(none), None, "{none}");
        }
    }

    #[test]
    fn a_project_draws_its_stacks_and_waiting_tickets_together_with_their_agents() {
        let (snap, tickets, sessions) = swarm();
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let from = tree.iter().position(|l| l.ends_with("Parser migration")).unwrap();
        let to = from + tree[from..].iter().position(|l| l == "│").unwrap();
        assert_eq!(
            tree[from..to],
            [
                "│  Parser migration",
                "├─ ○ ap-1-grammar-file in review !301 AP-1",
                "│  └─ ○ ap-2-recovery in review !302 AP-2 [ap-2 working]",
                "│     └─ Parser lookup tables AP-3 Todo waits on AP-2",
                "│        └─ Alert on parser slowdowns AP-6 Todo waits on AP-3",
                "├─ Line numbers in parse errors AP-4 In Progress [ap-4 idle]",
            ],
            "AP-5 is in the backlog and waits on nothing on the board, so it stays off, and AP-7's MR is live"
        );
    }

    #[test]
    fn a_stack_with_no_ticket_is_drawn_under_its_group_and_a_ticket_beats_a_group() {
        let (mut snap, tickets, sessions) = swarm();
        snap.groups = BTreeMap::from([
            (104, "Warm cache".to_string()),
            (107, "Warm cache".to_string()),
            (105, "Lonely".to_string()),
            (301, "Elsewhere".to_string()),
        ]);
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let group = tree.iter().position(|l| l == "│  Warm cache").unwrap_or_else(|| panic!("{tree:#?}"));
        assert!(tree[group + 1..group + 3].iter().all(|l| l.contains("!104") || l.contains("!107")), "{tree:#?}");
        assert!(!tree.iter().any(|l| l.contains("Elsewhere")), "AP-1's project wins: {tree:#?}");
        assert!(!tree.iter().any(|l| l.contains("Lonely")), "a group of one MR draws loose: {tree:#?}");
        assert!(tree.iter().any(|l| l.contains("!105")), "{tree:#?}");
    }

    #[test]
    fn an_agent_in_rex_on_an_mrs_branch_is_at_work_on_it() {
        let (mut snap, tickets, sessions) = swarm();
        snap.mrs.push(Mr { reviewers: vec![], ..mr(303, "sam", "sam/lookup-keys", "main") });
        // Named after another ticket, as the swarm sends its agents on.
        let agents = [
            terminal_agent("crew/t1q", "ap-4", terminal::Status::Working, "sam/lookup-keys"),
            terminal_agent("crew/t9", "ap-1", terminal::Status::Stopped, "sam/ap-1-grammar-file"),
        ];
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &agents, &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        assert!(tree.iter().any(|l| l.ends_with("lookup-keys ask for review !303 [ap-4 working]")), "{tree:#?}");
        assert!(tree.iter().any(|l| l.ends_with("ap-1-grammar-file in review !301 AP-1 [ap-1 idle]")), "a done agent waits on its row: {tree:#?}");
        let claude = lines(&b.claude);
        assert!(!claude.iter().any(|l| l.starts_with("ap-")), "each shows on its row, not in the list too: {claude:#?}");
        let on = b.tree.iter().find_map(|r| match &r.item {
            Item::Mr { iid: 303, agent, .. } => agent.clone(),
            _ => None,
        });
        assert_eq!(on.as_ref().and_then(|w| w.terminal.as_deref()), Some("crew/t1q"));
        let nobody = |agent: Option<&Worker>| panel(snap.mr(303).unwrap(), &snap, &rules(), agent).facts.contains(&"nobody asked to review".into());
        assert!(nobody(None));
        assert!(!nobody(on.as_ref()), "it isn't ready to ask for review while the agent works");
    }

    #[test]
    fn a_claude_ot_started_on_a_row_is_on_that_row_whatever_its_checkout_is_on() {
        let (snap, tickets, sessions) = swarm();
        let mut started = terminal_agent("t5", "t5", terminal::Status::Stopped, "main");
        started.on = "sam/ap-1-grammar-file".into();
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[started], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        assert!(tree.iter().any(|l| l.ends_with("ap-1-grammar-file in review !301 AP-1 [t5 idle]")), "{tree:#?}");
        assert!(!lines(&b.claude).iter().any(|l| l.starts_with("t5")), "and only there");
    }

    #[test]
    fn a_claude_in_ots_own_checkout_is_not_on_the_branch_that_checkout_is_on() {
        let (snap, tickets, sessions) = swarm();
        // ot's checkout is on !301's branch, and a Claude there works on something else.
        let mut here = terminal_agent("t4q", "t4q", terminal::Status::Working, "sam/ap-1-grammar-file");
        here.shared = true;
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[here], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        assert!(tree.iter().any(|l| l.ends_with("ap-1-grammar-file in review !301 AP-1")), "i on !301 must not reach it: {tree:#?}");
    }

    #[test]
    fn a_second_claude_at_work_on_a_row_is_on_a_line_under_it_not_below_the_tree() {
        let (snap, tickets, sessions) = swarm();
        // A chain's clone is on !302's branch; the lead's reviewer of !301 there says which it reviews.
        let chain = terminal_agent("crew/t1", "ap-1", terminal::Status::Stopped, "sam/ap-2-recovery");
        let mut of_301 = terminal_agent("crew/t2", "rv-301", terminal::Status::Working, "sam/ap-2-recovery");
        of_301.on = "sam/ap-1-grammar-file".into();
        let of_302 = terminal_agent("crew/t3", "rv-302", terminal::Status::Working, "sam/ap-2-recovery");
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[chain, of_301, of_302], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let at = |s: &str| tree.iter().position(|l| l.contains(s)).unwrap_or_else(|| panic!("{s}: {tree:#?}"));
        assert!(tree[at("!301")].ends_with("[rv-301 working]"), "{tree:#?}");
        assert!(tree[at("!302")].ends_with("[rv-302 working]"), "the one that moved last is the row's own: {tree:#?}");
        assert_eq!(at("ap-1 Idle"), at("!302") + 1, "the other is on a line under it: {tree:#?}");
        assert!(!lines(&b.claude).iter().any(|l| l.starts_with("ap-1") || l.starts_with("rv-")), "none below the tree");
    }

    /// An agent in Rex that came to `status` a minute ago, in no checkout.
    fn terminal_agent(address: &str, name: &str, status: terminal::Status, branch: &str) -> terminal::Agent {
        terminal::Agent {
            address: address.into(),
            name: name.into(),
            status,
            said: String::new(),
            at: NOW - 60,
            pid: None,
            branch: branch.into(),
            on: String::new(),
            shared: false,
            trouble: String::new(),
            titled: false,
        }
    }

    #[test]
    fn an_idle_claude_that_moved_since_you_looked_is_unread_until_you_look() {
        let state = |seen: &Seen| {
            let b = board(&snapshot(), &rules(), &HashMap::new(), &sessions(), &[], &[], &[], NOW, seen);
            b.claude.iter().find_map(|r| match &r.item {
                Item::Claude { id, state, .. } if id == "s2" => Some(*state),
                _ => None,
            })
        };
        let mut seen = Seen { since: 0, at: HashMap::new() };
        assert_eq!(state(&seen), Some(State::Unread), "it moved since ot began keeping marks");
        seen.saw("s2".into(), NOW);
        assert_eq!(state(&seen), Some(State::Idle), "looked at, it is read");
        seen.unsee("s2".into());
        assert_eq!(state(&seen), Some(State::Marked), "r marks it unread, in a color of its own");
        seen.saw("s2".into(), NOW);
        assert_eq!(state(&seen), Some(State::Idle), "looked at again, it is read");
    }

    #[test]
    fn a_crew_claude_quiet_for_hours_keeps_its_mrs_row_while_it_runs() {
        let mut quiet = terminal_agent("crew/t3", "ap-3", terminal::Status::Stopped, "sam/ap-3-x");
        quiet.at = NOW - crate::claude::SHOWN_FOR - 1;
        let workers = Workers::of(&[], &[quiet], NOW);
        let mr = Mr { source: "sam/ap-3-x".into(), ..Default::default() };
        assert_eq!(workers.on_mr(&mr, None).iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["ap-3"]);
    }

    #[test]
    fn hcs_agents_sort_with_the_sessions_and_a_quiet_one_leaves() {
        let mut quiet = terminal_agent("crew/t3", "ap-3", terminal::Status::Stopped, "");
        quiet.at = NOW - crate::claude::SHOWN_FOR - 1;
        // One in Rex here, the process of the session at work, and one on
        // another machine whose process there has the same number.
        let mut sessions = sessions();
        sessions[0].pid = Some(4242);
        let mut here = terminal_agent("t9", "ap-9", terminal::Status::Working, "");
        here.pid = Some(4242);
        let mut there = terminal_agent("crew/t4", "ap-4", terminal::Status::Working, "");
        there.pid = Some(4242);
        let agents = [
            terminal_agent("crew/t1", "ap-1", terminal::Status::Stopped, ""),
            quiet,
            terminal_agent("crew/t2", "ap-2", terminal::Status::Blocked, ""),
            here,
            there,
        ];
        let b = board(&snapshot(), &rules(), &HashMap::new(), &sessions, &agents, &[], &[], NOW, &Seen::default());
        let claude = lines(&b.claude);
        assert_eq!(claude[0], "ap-2 Asks", "what waits on you is first");
        assert_eq!(claude[1], "ap-4 Busy", "then what is at work, the newest first");
        assert!(claude[2].starts_with("◐ ap-9 working"), "the session in Rex here goes by its Rex name: {claude:#?}");
        assert!(claude.iter().position(|l| l == "ap-1 Idle") > claude.iter().position(|l| l.contains(" idle ")), "{claude:#?}");
        assert!(!claude.iter().any(|l| l.starts_with("ap-3") || l.starts_with("ap-9")), "the quiet one left, and the one here is its session's row: {claude:#?}");
        let terminal = b.claude.iter().find_map(|r| match &r.item {
            Item::Claude { id, terminal, .. } if id == "s1" => terminal.clone(),
            _ => None,
        });
        assert_eq!(terminal.as_deref(), Some("t9"));
    }

    #[test]
    fn each_claude_shows_once_on_its_row_else_under_its_project() {
        use crate::swarm::Chain;
        let (snap, tickets, sessions) = swarm();
        let plan = Swarm {
            project: "P-AP-1".into(),
            title: "Parser migration agents".into(),
            url: "https://linear.example/project/parser-migration".into(),
            chains: vec![Chain { agent: "ap-1".into(), ..Default::default() }],
        };
        // The lead has no ticket, and ap-1 was sent on to AP-2's MR.
        let agents = [
            terminal_agent("crew/t1", "lead-p-ap-1", terminal::Status::Working, "main"),
            terminal_agent("crew/t2", "ap-1", terminal::Status::Working, "sam/ap-2-recovery"),
            // A second one ␣cr started on the project.
            terminal::Agent { on: tickets[0].project_url.clone(), ..terminal_agent("crew/t3", "claude-1", terminal::Status::Working, "main") },
        ];
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &agents, &tickets, &[plan], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let name = tree.iter().position(|l| l.contains("Parser migration [lead-p-ap-1"));
        assert!(tree.get(name.unwrap_or(0) + 1).is_some_and(|l| l.contains("claude-1")), "a project's other lead is on the line under its name: {tree:#?}");
        assert!(tree.contains(&"│  └─ ○ ap-2-recovery in review !302 AP-2 [ap-1 working]".to_string()), "{tree:#?}");
        assert!(tree.contains(&"│  Parser migration [lead-p-ap-1 working]".to_string()), "the lead is on its project's name, Linear's: {tree:#?}");
        assert_eq!(lines(&b.claude), ["○ Parser migration agents idle 2m / Run the tests"], "only what is on no project stays below");
    }

    #[test]
    fn an_mr_on_a_branch_named_without_its_ticket_is_found_by_linears_link() {
        let (mut snap, mut tickets, sessions) = swarm();
        let price = mr(303, "sam", "sam/batch-size", "main");
        tickets.push(Ticket {
            id: "AP-8".into(),
            title: "Land batch-size on main".into(),
            started: true,
            project: "Parser migration".into(),
            has_mr: true,
            mrs: vec![price.url.clone()],
            ..Default::default()
        });
        snap.mrs.push(price);
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let from = tree.iter().position(|l| l.ends_with("Parser migration")).unwrap();
        let to = from + tree[from..].iter().position(|l| l == "│").unwrap();
        assert_eq!(
            tree[from + 1..to].iter().filter(|l| l.contains("AP-8")).collect::<Vec<_>>(),
            ["├─ ○ batch-size in review !303 AP-8"],
            "in its ticket's project, by its MR and not as a ticket row of its own"
        );
    }

    #[test]
    fn a_closed_tickets_mr_stays_under_its_project_and_the_ticket_never_waits() {
        let (snap, mut tickets, sessions) = swarm();
        tickets[0].closed = true;
        tickets[4].started = true;
        tickets[4].closed = true;
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let from = tree.iter().position(|l| l.ends_with("Parser migration")).unwrap();
        let to = from + tree[from..].iter().position(|l| l == "│").unwrap();
        assert!(tree[from..to].iter().any(|l| l.contains("!301 AP-1")), "AP-1 is done but its MR isn't: {tree:#?}");
        assert!(!tree.iter().any(|l| l.contains("Backfill line numbers")), "a closed ticket with no MR is off the board");
    }

    #[test]
    fn an_agents_mrs_get_a_section_of_their_own_above_your_review() {
        let (mut snap, mut tickets, sessions) = swarm();
        let mut t = tickets[0].clone();
        (t.id, t.title, t.has_mr) = ("AP-950".into(), "Route parsed files".into(), true);
        tickets.push(t);
        snap.mrs.push(mr(950, "agent-implementer", "implementer/ap-950-route-parsed", "main"));
        let rules = Rules { agents: vec!["agent-implementer".into()], ..rules() };
        let b = board(&snap, &rules, &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let agent = tree.iter().position(|l| l.ends_with(" implementer")).expect("the agent's name heads its MRs");
        let review = tree.iter().position(|l| l.ends_with(REVIEW)).expect("your review has a heading too");
        assert!(tree[agent + 1].contains("!950 AP-950"), "{tree:#?}");
        assert!(agent < review, "{tree:#?}");
        assert_eq!(tree.iter().filter(|l| l.contains("!950")).count(), 1, "nowhere else: {tree:#?}");
    }

    #[test]
    fn a_ticket_is_on_its_track_by_its_mr_else_by_whether_it_has_started() {
        let (mut snap, tickets, sessions) = swarm();
        snap.mrs.iter_mut().find(|m| m.iid == 302).unwrap().draft = true;
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let stages: Vec<Option<Stage>> = b.tree.iter().filter(|r| matches!(r.item, Item::Mr { .. } | Item::Ticket { .. })).map(|r| Stage::of(&r.item)).collect();
        let from = stages.iter().position(Option::is_some).unwrap();
        assert_eq!(stages[from - 1], None, "an MR for no ticket of yours has no track");
        assert_eq!(
            stages[from..from + 5],
            [Some(Stage::Review), Some(Stage::Draft), Some(Stage::Ticket), Some(Stage::Ticket), Some(Stage::Agent)],
            "!301, !302, then AP-3 and AP-6 waiting, then AP-4 started"
        );
    }

    #[test]
    fn a_ticket_waiting_on_an_mr_not_drawn_stands_at_the_top_of_its_project() {
        let (mut snap, mut tickets, sessions) = swarm();
        // AP-1 and AP-2's stack has gone quiet into the fold.
        for m in snap.mrs.iter_mut().filter(|m| m.iid >= 301) {
            m.reviewers = vec![];
            m.updated = NOW - 30 * DAY;
        }
        (tickets[2].started, tickets[2].state) = (true, "In Progress".into());
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let tree = lines(&b.tree);
        let from = tree.iter().position(|l| l.ends_with("Parser migration")).unwrap();
        assert_eq!(
            tree[from + 1..from + 4],
            [
                "├─ Parser lookup tables AP-3 In Progress waits on AP-2",
                "│  └─ Alert on parser slowdowns AP-6 Todo waits on AP-3",
                "├─ Line numbers in parse errors AP-4 In Progress [ap-4 idle]",
            ]
        );
    }

    #[test]
    fn a_session_is_on_a_branch_only_from_a_worktree_of_its_own() {
        let (snap, tickets, mut sessions) = swarm();
        // "A fresh board" sits in the main checkout, which is on cache-keys.
        let mut s = fixture::sessions()[0].clone();
        sessions.push(s.clone());
        (s.id, s.title, s.works_on) = ("s4".into(), "Fix the grammar read".into(), Some("sam/ap-1-grammar-file".into()));
        sessions.push(s);
        let b = board(&snap, &rules(), &HashMap::new(), &sessions, &[], &tickets, &[], NOW, &Seen::default());
        let on = |iid: u64| {
            b.tree.iter().find_map(|r| match &r.item {
                Item::Mr { iid: i, agent, .. } if *i == iid => Some(agent.as_ref().map(|w| w.name.clone())),
                _ => None,
            })
        };
        assert_eq!(on(104), Some(None), "a session's branch alone puts it on no row; its worktree has to be made for it");
        assert_eq!(on(301), Some(Some("Fix the grammar read".into())));
    }
}

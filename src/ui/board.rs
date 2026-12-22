//! The board: your MRs and the ones you review as a tree, the row under the
//! cursor in full below it, and the keys that work there.
use super::music::{Hills, DEEPEST};
use super::{ask, fg, keys as key_line, pack, put, tone, typed, width, wrap, Out, AMBER, BAND, DIM, FAINT, GREEN, ORANGE, PINK, RED, TEAL, TEXT};
use crate::keys::{self, Act, Place};
use crate::land::{Landing, Said};
use crate::claude::{Session, State, Turn};
use crate::brief::Briefs;
use crate::terminal::Agent;
use crate::model::{self, bang, panel, Board, Item, Move, Plan, Row, Rules, Snapshot, Stage, Ticket, Tone, Toured, Worker};
use crate::music::Playing;
use crate::rebase::Rebased;
use crate::swarm::Lost;
use crate::worktree::Change;
use crate::write::Write;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::Frame;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

/// What the cursor can rest on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Mr(u64),
    /// An MR of another project, by its URL.
    Elsewhere(String),
    /// One of your tickets with no MR yet, by its id.
    Ticket(String),
    Session(String),
    /// One of Rex's agents, by its address.
    Terminal(String),
    Fold,
    /// A project's name, which the cursor rests on only while it is folded.
    Project(String),
}

/// What the cursor rests on when it is on the row of `item`, if anything.
fn pick_of(item: &Item) -> Option<Pick> {
    match item {
        Item::Mr { iid, .. } => Some(Pick::Mr(*iid)),
        Item::Elsewhere { url, .. } => Some(Pick::Elsewhere(url.clone())),
        Item::Ticket { id, .. } => Some(Pick::Ticket(id.clone())),
        Item::Claude { id, .. } => Some(Pick::Session(id.clone())),
        Item::Terminal { address, .. } => Some(Pick::Terminal(address.clone())),
        Item::Label { name, .. } => Some(Pick::Project(name.clone())),
        Item::Gap | Item::Here(_) => None,
    }
}

/// The row `pick` rests on.
pub fn item_at<'b>(b: &'b Board, pick: &Pick) -> Option<&'b Item> {
    let rows = b.tree.iter().chain(&b.claude).chain(&b.not_sent);
    rows.map(|r| &r.item).find(|i| pick_of(i).as_ref() == Some(pick))
}

/// A Claude to end, by what its row calls it: one in Rex, by its
/// terminal, or one in a terminal of your own, by its process.
#[derive(Clone, Debug)]
pub struct Ending {
    pub name: String,
    pub how: End,
}

#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Terminal(String),
    Process(u32),
}

/// What the board does with your keys: moves around it, shows its keys,
/// waits on y for a question, asks how to approve, takes the note an
/// approval goes with, takes the reviewers you type, or what you tell
/// one of Rex's agents.
#[derive(Debug, Default)]
pub enum Mode {
    #[default]
    Board,
    Help,
    Confirm {
        iid: u64,
        plan: Plan,
    },
    /// A rebase prepared, shown in the panel, waiting on y to push it.
    Rebase {
        iid: u64,
        ready: Rebased,
    },
    /// A stack to land, waiting on y.
    Land(Landing),
    Approve {
        iid: u64,
    },
    Note {
        iid: u64,
        text: String,
    },
    Typing(Typing),
    /// What you are typing to one of Rex's agents.
    Tell {
        to: Agent,
        text: String,
    },
    /// The group the selected MRs go in, being typed.
    Group {
        iids: Vec<u64>,
        text: String,
    },
    /// The name you are giving one of Rex's agents.
    Rename {
        to: Agent,
        text: String,
    },
    /// Its stop key, waiting on y.
    Stop(Agent),
    /// Ending a Claude that isn't on a turn, waiting on y.
    End(Ending),
    /// A jump as flash.nvim does it: what you have typed, while the rows on
    /// the board whose names have it carry the letter that jumps there.
    Flash { text: String },
    /// The finder: what it looks for, what you typed, which match the cursor
    /// is on, every row it can land on, and the Claude enter ties to the
    /// row (␣cm); with none, enter goes to it.
    Find { search: Search, text: String, at: usize, found: Vec<Found>, tie: Option<Agent> },
    /// Your change left in the review checkout, waiting on how it goes.
    Unpushed(Left),
    /// Its message as a new commit, being typed.
    Message(Left, String),
    /// Crew is down: which of its Claudes come back with it (checked), and
    /// the one the cursor is on.
    Revive { lost: Vec<(Lost, bool)>, at: usize },
}

/// Your change in the review checkout, the MR of yours it goes to, and why
/// the last try didn't go, if one didn't.
#[derive(Debug)]
pub struct Left {
    pub iid: u64,
    pub branch: String,
    pub change: Change,
    pub why: Option<String>,
}

/// The board's own state: where the cursor is and what is open.
#[derive(Debug, Default)]
pub struct View {
    pub at: Option<Pick>,
    /// Where the cursor was in the list, to land near it when its row goes.
    index: usize,
    pub fold_open: bool,
    /// The projects folded down to their name, kept between runs.
    pub shut: HashSet<String>,
    scroll: usize,
    pub mode: Mode,
    /// What has been typed after space, while the menu shows what follows.
    pub leader: Option<String>,
    /// While selecting (V), the row it started from; the cursor's is the other end.
    pub visual: Option<Pick>,
    /// The rows selected one at a time (v).
    pub marked: Vec<Pick>,
}

/// The input of names, asked in the box over the board.
#[derive(Debug)]
pub struct Typing {
    pub iid: u64,
    pub text: String,
    /// While tab cycles: what was typed before it, and which name it is on.
    pub cycling: Option<(String, usize)>,
    pub sets: Sets,
}

/// What the names typed are for, which decides who tab completes from.
#[derive(Debug)]
pub enum Sets {
    /// The MR's reviewers, from the project and who the board has seen.
    Reviewers,
    /// The cc line of its description, as it was read when the input
    /// opened, from everyone in your Slack.
    Cc { description: String },
}

impl View {
    fn picks(&self, b: &Board) -> Vec<Pick> {
        let of = |rows: &[Row]| rows.iter().filter_map(|r| pick_of(&r.item)).collect::<Vec<_>>();
        // A project's name takes the cursor too: ␣cc there starts its lead.
        let mut picks: Vec<Pick> = self.shown(b).filter_map(|r| pick_of(&r.item)).collect();
        picks.extend(of(&b.claude));
        if !b.not_sent.is_empty() {
            picks.push(Pick::Fold);
            if self.fold_open {
                picks.extend(of(&b.not_sent));
            }
        }
        picks
    }

    /// The rows marked with v and those from where V started to the
    /// cursor's, top to bottom.
    pub fn selected(&self, b: &Board) -> Vec<Pick> {
        let picks = self.picks(b);
        let at = |p: &Pick| picks.iter().position(|q| q == p);
        let range = match (self.visual.as_ref(), self.at.as_ref().and_then(at)) {
            (Some(from), Some(j)) => at(from).map_or(j..=j, |i| i.min(j)..=i.max(j)),
            _ => 1..=0,
        };
        picks.iter().enumerate().filter(|(i, p)| range.contains(i) || self.marked.contains(p)).map(|(_, p)| p.clone()).collect()
    }

    pub fn selecting(&self) -> bool {
        self.visual.is_some() || !self.marked.is_empty()
    }

    /// The row the cursor is on.
    pub fn item<'b>(&self, b: &'b Board) -> Option<&'b Item> {
        item_at(b, self.at.as_ref()?)
    }

    /// The rows of the tree that are drawn: all but those under a folded
    /// project's name.
    fn shown<'b>(&'b self, b: &'b Board) -> impl Iterator<Item = &'b Row> {
        let hidden = |p: Option<&str>, r: &Row| !matches!(r.item, Item::Label { .. }) && p.is_some_and(|p| self.shut.contains(p));
        b.by_project().filter(move |(p, r)| !hidden(*p, r)).map(|(_, r)| r)
    }

    /// The project the cursor's row is under, or whose name it is on.
    fn project<'b>(&self, b: &'b Board) -> Option<&'b str> {
        let at = self.at.as_ref()?;
        b.by_project().find(|(_, r)| pick_of(&r.item).as_ref() == Some(at))?.0
    }

    /// Folds the project the cursor's row is under down to its name, the
    /// cursor on it.
    pub fn fold(&mut self, b: &Board) {
        let Some(p) = self.project(b) else { return };
        self.shut.insert(p.to_string());
        self.at = Some(Pick::Project(p.to_string()));
        self.settle(b);
    }

    /// Opens the folded project the cursor is on, the cursor on its first
    /// row.
    pub fn unfold(&mut self, b: &Board) {
        let Some(Pick::Project(p)) = self.at.clone() else { return };
        self.shut.remove(&p);
        let rows = b.by_project().filter(|(q, _)| *q == Some(p.as_str()));
        self.at = rows.filter_map(|(_, r)| pick_of(&r.item)).find(|pick| !matches!(pick, Pick::Project(_)));
        self.settle(b);
    }

    fn go(&mut self, picks: &[Pick], i: usize) {
        self.index = i.min(picks.len().saturating_sub(1));
        self.at = picks.get(self.index).cloned();
    }

    pub fn step(&mut self, b: &Board, by: isize) {
        let picks = self.picks(b);
        let now = self
            .at
            .as_ref()
            .and_then(|a| picks.iter().position(|p| p == a))
            .unwrap_or(0);
        self.go(&picks, now.saturating_add_signed(by));
    }

    pub fn top(&mut self, b: &Board) {
        self.go(&self.picks(b), 0);
    }

    pub fn bottom(&mut self, b: &Board) {
        self.go(&self.picks(b), usize::MAX);
    }

    /// After the board is rebuilt: the same row if it is still there, else
    /// whatever now sits where it was.
    /// To the start of the next section, or of the one before: the default
    /// branch's, each project's, Claude's list, and the fold of MRs not sent.
    pub fn section(&mut self, b: &Board, forward: bool) {
        let picks = self.picks(b);
        let now = self.at.as_ref().and_then(|a| picks.iter().position(|p| p == a)).unwrap_or(0);
        let starts: Vec<usize> = self.section_starts(b, &picks).iter().filter_map(|s| picks.iter().position(|p| p == s)).collect();
        let to = if forward { starts.iter().find(|&&i| i > now) } else { starts.iter().rev().find(|&&i| i < now) };
        if let Some(&i) = to {
            self.go(&picks, i);
        }
    }

    /// The first row the cursor can rest on in each section.
    fn section_starts(&self, b: &Board, picks: &[Pick]) -> Vec<Pick> {
        let mut out = vec![];
        let mut fresh = true;
        for r in self.shown(b) {
            if matches!(r.item, Item::Gap | Item::Label { .. }) {
                fresh = true;
            }
            match pick_of(&r.item).filter(|p| picks.contains(p)) {
                Some(p) if fresh => {
                    out.push(p);
                    fresh = false;
                }
                _ => {}
            }
        }
        out.extend(b.claude.iter().find_map(|r| pick_of(&r.item)));
        out.extend((!b.not_sent.is_empty()).then_some(Pick::Fold));
        out
    }

    /// The cursor on `pick`, opening the project or the fold it is in.
    pub fn reveal(&mut self, b: &Board, pick: Pick) {
        if let Some((Some(p), _)) = b.by_project().find(|(_, r)| pick_of(&r.item).as_ref() == Some(&pick)) {
            self.shut.remove(p);
        }
        if b.not_sent.iter().any(|r| pick_of(&r.item).as_ref() == Some(&pick)) {
            self.fold_open = true;
        }
        self.at = Some(pick);
        self.settle(b);
    }

    pub fn settle(&mut self, b: &Board) {
        let picks = self.picks(b);
        match self
            .at
            .as_ref()
            .and_then(|a| picks.iter().position(|p| p == a))
        {
            Some(i) => self.index = i,
            None => self.go(&picks, self.index),
        }
    }

    /// Every place the cursor is in, for which keys work (keys.rs).
    pub fn places(&self, snap: &Snapshot, b: &Board) -> Vec<Place> {
        let mut places = self.places_of_pick(snap);
        places.extend(self.selecting().then_some(Place::Visual));
        match self.item(b) {
            Some(Item::Mr { ticket, agent, mv, .. }) => {
                places.extend((*mv == Move::Draft).then_some(Place::MyDraft));
                places.extend(ticket.as_ref().map(|_| Place::TicketMr));
                places.extend(at_work(agent));
                places.extend(self.project(b).map(|_| Place::InProject));
            }
            Some(Item::Ticket { agent, .. }) => {
                places.extend(at_work(agent));
                places.extend(self.project(b).map(|_| Place::InProject));
            }
            Some(Item::Terminal { state, .. }) => {
                places.extend((*state == State::Busy).then_some(Place::TerminalWorking));
            }
            Some(Item::Claude { terminal: Some(_), state, .. }) => {
                places.push(Place::Terminal);
                places.extend((*state == State::Busy).then_some(Place::TerminalWorking));
            }
            _ => {}
        }
        // A Claude between turns can be ended (␣cx); one on a turn, stopped.
        if self.item(b).and_then(Item::claude).is_some_and(|(_, state)| state != State::Busy) {
            places.push(Place::Resting);
        }
        match self.item(b) {
            Some(Item::Label { name, lead, .. }) => {
                places.extend(at_work(lead));
                places.extend((!self.shut.contains(name)).then_some(Place::InProject));
            }
            _ => {}
        }
        places
    }

    fn places_of_pick(&self, snap: &Snapshot) -> Vec<Place> {
        match &self.at {
            Some(Pick::Mr(iid)) => {
                let iid = *iid;
                let mut places = vec![Place::Board, Place::Mr];
                match snap.mr(iid) {
                    // One that merged takes only the keys that read it, and
                    // if it is yours, cc, until it is live.
                    Some(m) if m.reach.is_some() => {
                        if m.author == snap.me {
                            places.push(Place::MyMerged);
                        }
                    }
                    Some(m) => {
                        let mine = m.author == snap.me;
                        places.push(if mine { Place::Mine } else { Place::Theirs });
                        if mine && m.pipeline_failed() {
                            places.push(Place::MyFailed);
                        }
                    }
                    None => {}
                }
                places
            }
            Some(Pick::Elsewhere(_)) => vec![Place::Board, Place::Elsewhere],
            Some(Pick::Ticket(_)) => vec![Place::Board, Place::Ticket],
            Some(Pick::Session(_)) => vec![Place::Board, Place::Session],
            Some(Pick::Terminal(_)) => vec![Place::Board, Place::Terminal],
            Some(Pick::Fold) if self.fold_open => vec![Place::Board, Place::FoldOpen],
            Some(Pick::Fold) => vec![Place::Board, Place::FoldShut],
            Some(Pick::Project(p)) if self.shut.contains(p) => vec![Place::Board, Place::ProjectShut],
            Some(Pick::Project(_)) => vec![Place::Board],
            None => vec![Place::Board],
        }
    }
}

#[derive(Clone, Copy)]
pub struct Screen<'a> {
    pub snap: &'a Snapshot,
    pub board: &'a Board,
    pub rules: &'a Rules,
    pub project: &'a str,
    /// "as of 13:44", or that a fetch is out.
    pub stamp: &'a str,
    /// The hosts Rex can't reach, as when the crew VM stopped: their
    /// Claudes are off the board until it is back.
    pub offline: &'a [String],
    /// Crew is starting in the background (Mode::Revive's enter).
    pub waking: bool,
    pub error: Option<&'a str>,
    /// What the last key did, in place of the footer's keys.
    pub note: Option<&'a str>,
    /// What is being done to an MR, in place of its move.
    pub doing: &'a HashMap<u64, Doing>,
    /// What its landing says of the MR it has come to, under that.
    pub landing: &'a HashMap<u64, Said>,
    /// Who the input of names completes from.
    pub people: &'a [String],
    /// Your tickets, as Linear last said.
    pub tickets: &'a [Ticket],
    /// Haiku's line on each agent that stopped.
    pub briefs: &'a Briefs,
    pub now: i64,
    /// What cliamp plays, and its bars.
    pub playing: Option<&'a Playing>,
    pub hills: &'a Hills,
    /// The folder ␣cc starts a new Claude in for the row, in words.
    pub new_claude: Option<&'a str>,
}

/// What is being done to an MR: a word for its row ("merging"), and for a
/// long piece of work the whole of what it is at, for the panel. Or what
/// waits on you there (`on_you`): the word says which key.
#[derive(Debug)]
pub struct Doing {
    pub word: String,
    pub detail: String,
    pub on_you: bool,
}

impl Doing {
    pub fn word(word: &str) -> Doing {
        Doing { word: word.into(), detail: String::new(), on_you: false }
    }
}

/// The columns before a row's rails: two of margin, then the cursor's mark
/// and a space.
const LEAD_W: usize = 4;
/// A row's glyph and the space after it.
const GLYPH_W: usize = 2;
/// The narrowest a branch name wraps to, however small the terminal.
const MIN_BRANCH_W: usize = 8;
/// How many names the input of names suggests.
const SUGGESTED: usize = 3;
/// Where the help screen's descriptions start.
const HELP_COL: usize = 12;
/// The least room worth giving what an agent says on its row.
const MIN_SAID_W: usize = 24;
const HERE: &str = "you are here";
/// What a row Claude is busy on says, in place of its move.
const WORKING: &str = "Claude working…";
/// What a rebase ot prepared says while it waits for your y (App::park).
pub const REBASE_READY: &str = "rebase ready";

pub fn draw(f: &mut Frame, s: &Screen, v: &mut View) {
    let area = f.area();
    // Text stops a column short of the right edge; the left margin is in
    // each line's own lead.
    let right = (area.width as usize).saturating_sub(1);
    // Everything ends where the board's notes do, so the screen has one
    // right edge, the same with the board full or empty.
    let edge = Cols::new(right).right;
    let mut top = vec![header(s, edge)];
    for l in s
        .error
        .map(|e| wrap(e, edge.saturating_sub(2)))
        .unwrap_or_default()
    {
        top.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(l, fg(AMBER)),
        ]));
    }
    top.push(Line::default());
    let (body, cur, under) = if matches!(v.mode, Mode::Help) {
        (help(&v.places(s.snap, s.board)), 0..0, vec![])
    } else {
        let (body, cur) = tree(s, v, right);
        let mut under = match &v.leader {
            Some(typed) => menu(s, v, typed, edge),
            None => panel_lines(s, v, edge),
        };
        // One height whatever row the cursor is on, so the board above never moves as it goes.
        let tall = tallest_panel(s, v, edge);
        if !under.is_empty() && under.len() < tall {
            // Inside the panel's closing rule; the menu has none.
            let at = if v.leader.is_none() { under.len() - 1 } else { under.len() };
            under.splice(at..at, std::iter::repeat_n(Line::default(), tall - under.len()));
        }
        (body, cur, under)
    };
    let foot = footer(s, v, edge);
    let tune = s.playing.filter(|p| p.playing());
    let fixed = top.len() + under.len() + tune.iter().len() + 1;
    let room = (area.height as usize).saturating_sub(fixed);
    // Scroll only as far as keeps the cursor's lines in view; the first row
    // brings the branch name above it along.
    if v.index == 0 {
        v.scroll = 0;
    }
    if cur.end > v.scroll + room {
        v.scroll = cur.end - room;
    }
    if cur.start < v.scroll {
        v.scroll = cur.start;
    }
    v.scroll = v.scroll.min(body.len().saturating_sub(room));
    let shown = body.len().saturating_sub(v.scroll).min(room);
    let mut y = 0;
    let head = top.len();
    for l in top
        .into_iter()
        .chain(body.into_iter().skip(v.scroll).take(room))
    {
        put(f, area, &mut y, l);
    }
    // The hills in the rows nothing else uses, from the bottom of them up,
    // never behind text; the tune line carries their strip only when
    // there is no room for them, so the music shows in one place.
    let empty = room - shown;
    let hills_up = empty >= 3 && !s.hills.quiet();
    if hills_up {
        let depth = (empty - 1).min(DEEPEST);
        y = head + room - depth;
        for l in s.hills.lines(area.width as usize, depth) {
            put(f, area, &mut y, l);
        }
    }
    let tune = tune.map(|p| tune_line(p, (!hills_up).then_some(s.hills), right));
    y = (area.height as usize).saturating_sub(under.len() + tune.iter().len() + 1);
    for l in under.into_iter().chain(tune).chain([foot]) {
        put(f, area, &mut y, l);
    }
    ask(f, |w| asking(s, v, w));
}

/// The lines of the question the board is asking, if it is asking one:
/// what it is about, then the question or what you are typing, then the
/// keys that answer it; none are no wider than `w`.
fn asking(s: &Screen, v: &View, w: usize) -> Vec<Line<'static>> {
    let says = |text: String, color: Color| Line::styled(text, fg(color));
    let mut lines = vec![];
    match &v.mode {
        Mode::Confirm { iid, plan } => {
            // What Claude said of a landing's MR going out with the one
            // below, where you decide to merge it; the panel says it of
            // one ot merges itself.
            let merges = matches!(plan.writes.first(), Some(Write::Merge { .. }));
            if let Some(why) = s.landing.get(iid).and_then(|l| l.why.as_ref()).filter(|_| merges) {
                lines.extend(wrap(&format!("Claude: {why}"), w).into_iter().map(|l| says(l, DIM)));
                lines.push(Line::default());
            }
            lines.push(says(plan.question.clone().unwrap_or_default(), AMBER));
            lines.push(Line::default());
            lines.push(key_line(&[("y", " yes  "), ("n", " no")]));
        }
        Mode::Rebase { ready, .. } => {
            for l in &ready.said {
                let (lead, color) = if l.detail { ("  ", DIM) } else { ("", TEXT) };
                for part in wrap(&l.text, w.saturating_sub(lead.len())) {
                    lines.push(Line::from(vec![Span::raw(lead), Span::styled(part, fg(color))]));
                }
            }
            lines.push(Line::default());
            lines.push(says(ready.question.clone(), AMBER));
            lines.push(Line::default());
            lines.push(key_line(&[("y", " yes  "), ("esc", " later  "), ("n", " drop it")]));
        }
        Mode::Land(l) => {
            lines.push(says(format!("land {}?", l.names()), AMBER));
            let how = "one at a time from the bottom. Claude reads them for which can go out in the same deploy as the one below; the rest wait for it to be live in production. once one merges, the next is rebased onto main past it, and so is every other MR of yours that was on it, each on its own; the next one's row says when it is ready to land, and merges once you say y there; but one Claude said can go out with the one below, ot merges itself once it is approved and its pipeline passes. a rebase Claude settled conflicts in waits for you";
            lines.extend(wrap(how, w).into_iter().map(|part| says(part, DIM)));
            lines.push(Line::default());
            lines.push(key_line(&[("y", " yes  "), ("n", " no")]));
        }
        Mode::Approve { iid } => {
            lines.push(says(format!("approve {}?", bang(*iid)), AMBER));
            lines.push(Line::default());
            lines.push(key_line(&[("y", " yes  "), ("m", " with a note  "), ("n", " no")]));
        }
        Mode::Note { iid, text } => {
            lines.push(says(format!("approve {} saying:", bang(*iid)), DIM));
            lines.extend(typed(text, w));
            lines.push(Line::default());
            lines.push(key_line(&[("enter", " approves  "), ("esc", " drops")]));
        }
        Mode::Typing(t) => {
            let what = match t.sets {
                Sets::Reviewers => "reviewers for",
                Sets::Cc { .. } => "cc on",
            };
            lines.push(says(format!("{what} {}:", bang(t.iid)), DIM));
            lines.extend(typed(&t.text, w));
            // Who fits the name being typed, a row each, the rows there
            // whether or not anyone fits, so the box keeps its height.
            let fits = match model::split_at_typing(&t.text).1.trim() {
                "" => vec![],
                _ => model::matches(&t.text, s.people),
            };
            lines.extend((0..SUGGESTED).map(|i| says(fits.get(i).map_or("", |p| p).to_string(), DIM)));
            lines.push(Line::default());
            lines.push(key_line(&[("tab", " completes  "), ("enter", " sets  "), ("esc", " drops")]));
        }
        Mode::Tell { to, text } => {
            lines.push(says(format!("tell {}:", to.name), DIM));
            lines.extend(typed(text, w));
            lines.push(Line::default());
            lines.push(key_line(&[("enter", " sends  "), ("esc", " drops")]));
        }
        Mode::Group { iids, text } => {
            let n = iids.len();
            lines.push(says(format!("file {n} MR{} in the group:", if n == 1 { "" } else { "s" }), DIM));
            lines.extend(typed(text, w));
            lines.push(Line::default());
            let mut groups: Vec<&String> = s.snap.groups.values().collect();
            groups.sort();
            groups.dedup();
            for g in groups.iter().filter(|g| g.to_lowercase().starts_with(&text.to_lowercase())) {
                lines.push(says(cut(g, w), DIM));
            }
            lines.push(Line::default());
            lines.push(key_line(&[("tab", " completes  "), ("enter", " files them; empty takes them out  "), ("esc", " drops")]));
        }
        Mode::Rename { to, text } => {
            lines.push(says(format!("rename {}:", to.name), DIM));
            lines.extend(typed(text, w));
            lines.push(Line::default());
            lines.push(key_line(&[("enter", " renames  "), ("esc", " keeps it")]));
        }
        Mode::Find { search, text, at, found, tie } => {
            let what = match (tie, search) {
                (Some(a), _) => format!("move {} to the row of", a.name),
                (None, Search::Name) => "find a row by name".into(),
                (None, Search::Words) => "find rows by words, transcripts too".into(),
            };
            lines.push(says(format!("{what}:"), DIM));
            lines.extend(typed(text, w));
            lines.push(Line::default());
            let hits = matching(found, *search, text);
            // A window of them that keeps the cursor's in view.
            const SHOWN: usize = 8;
            let from = at.saturating_sub(SHOWN - 1);
            for (i, (f, line)) in hits.iter().enumerate().skip(from).take(SHOWN) {
                let on = i == *at;
                let head = cut(&format!("{} {}", f.kind, f.name), w.saturating_sub(2));
                lines.push(Line::from(vec![
                    Span::styled(if on { "▌ " } else { "  " }, fg(TEAL)),
                    Span::styled(head, if on { fg(TEXT).bold() } else { fg(TEXT) }),
                ]));
                if !line.is_empty() {
                    lines.push(says(format!("    {}", cut(line, w.saturating_sub(4))), DIM));
                }
            }
            if hits.is_empty() && !text.trim().is_empty() {
                lines.push(says("nothing matches".into(), DIM));
            }
            lines.push(Line::default());
            let enter = if tie.is_some() { " moves it there  " } else { " go  " };
            lines.push(key_line(&[("enter", enter), ("↑↓", " move  "), ("esc", " back")]));
        }
        Mode::Stop(to) => {
            lines.push(says(format!("stop {}? it presses the agent's stop key", to.name), AMBER));
            lines.push(Line::default());
            lines.push(key_line(&[("y", " yes  "), ("n", " no")]));
        }
        Mode::End(e) => {
            let ask = format!("end {}? its conversation stays, so claude --resume brings it back", e.name);
            lines.extend(wrap(&ask, w).into_iter().map(|part| says(part, AMBER)));
            lines.push(Line::default());
            lines.push(key_line(&[("y", " yes  "), ("n", " no")]));
        }
        Mode::Unpushed(l) => {
            if let Some(why) = &l.why {
                lines.extend(wrap(why, w).into_iter().map(|part| says(part, DIM)));
                lines.push(Line::default());
            }
            lines.push(says(format!("your change to {} isn't pushed:", bang(l.iid)), AMBER));
            lines.extend(wrap(&l.change.files.join(", "), w).into_iter().map(|part| says(part, TEXT)));
            let on = format!("on {} \"{}\"", &l.change.on[..l.change.on.len().min(7)], l.change.subject);
            lines.extend(wrap(&on, w).into_iter().map(|part| says(part, DIM)));
            lines.push(Line::default());
            lines.push(key_line(&[("a", " amend that  "), ("c", " new commit  "), ("d", " put aside  "), ("esc", " keep it there")]));
        }
        Mode::Message(l, text) => {
            lines.push(says(format!("a new commit on {}, saying:", bang(l.iid)), DIM));
            lines.extend(typed(text, w));
            lines.push(Line::default());
            lines.push(key_line(&[("enter", " commits and pushes  "), ("esc", " back")]));
        }
        Mode::Revive { lost, at } => {
            lines.push(says("crew is down. bring back:".into(), AMBER));
            for (i, (l, on)) in lost.iter().enumerate() {
                let head = format!("{} {}", if *on { "[x]" } else { "[ ]" }, l.name);
                let line = match &l.on {
                    Some(branch) => format!("{head}  {branch}"),
                    None => head,
                };
                lines.push(Line::from(vec![
                    Span::styled(if i == *at { "▌ " } else { "  " }, fg(TEAL)),
                    Span::styled(cut(&line, w.saturating_sub(2)), if i == *at { fg(TEXT).bold() } else { fg(TEXT) }),
                ]));
            }
            lines.push(Line::default());
            lines.push(key_line(&[("space", " picks  "), ("enter", " starts crew  "), ("esc", " leaves it down")]));
        }
        Mode::Board | Mode::Help | Mode::Flash { .. } => {}
    }
    lines
}

/// What plays, and `hills`' bars along the rest of the line.
fn tune_line(p: &Playing, hills: Option<&Hills>, right: usize) -> Line<'static> {
    let mut o = Out::default();
    o.put("  ♪ ", fg(TEAL));
    o.put(&p.title, fg(DIM));
    if !p.artist.is_empty() {
        o.put("  ·  ", fg(FAINT));
        o.put(&p.artist, fg(DIM));
    }
    let Some(hills) = hills else {
        return o.line();
    };
    let strip = right.saturating_sub(o.w + 2).min(32);
    o.pad_to(right.saturating_sub(strip));
    let mut l = o.line();
    l.spans.extend(hills.strip(strip));
    l
}

fn header(s: &Screen, right: usize) -> Line<'static> {
    let mut o = Out::default();
    o.put(" ot", fg(TEAL).bold());
    o.put("  ", Style::new());
    o.put(s.project, fg(DIM));
    for m in s.offline {
        o.put("  ·  ", fg(FAINT));
        match s.waking && m == crate::swarm::CREW {
            true => o.put(&format!("{m} is starting"), fg(AMBER).bold()),
            false => o.put(&format!("{m} is down"), fg(RED).bold()),
        }
    }
    o.pad_to(right.saturating_sub(width(s.stamp)).max(o.w + 2));
    o.put(s.stamp, fg(DIM));
    o.line()
}

/// The board's columns, set by the screen's width alone, so the board holds
/// still when an MR comes or goes, a move changes or a fold opens: titles,
/// then each row's number, its move, and what else holds it.
struct Cols {
    /// Where a title wraps short of; the number is right-aligned in the
    /// NUM_W columns from here.
    num_col: usize,
    move_col: usize,
    notes_col: usize,
    right: usize,
}

impl Cols {
    fn new(right: usize) -> Cols {
        let num_col = right.saturating_sub(NUM_W + 2 + MOVE_W).min(TITLE_END);
        let move_col = num_col + NUM_W + 2;
        let notes_col = move_col + MOVE_W + 2;
        Cols { num_col, move_col, notes_col, right: right.min(notes_col + NOTES_W) }
    }
}

/// Room for a move: "rerun approval check", the longest Move::word.
const MOVE_W: usize = 20;
/// An MR number's or a ticket's id's width, "!100_000" or "AP-12345".
const NUM_W: usize = 8;
/// Room for what else holds an MR, "approved · 1 thread waiting · AP-1705";
/// past it a wider screen adds only margin, so the board reads as one block.
const NOTES_W: usize = 40;
/// Where titles stop however wide the screen: a 72-character subject fits
/// a row nested twice, and the move stays beside it, not a screen away.
const TITLE_END: usize = 96;

/// Where a row's text starts: after its lead, its rails and its glyph.
fn text_x(r: &Row) -> usize {
    LEAD_W + width(&r.rails) + GLYPH_W
}

/// A ticket's row's glyph and its color, and what it says in place of a
/// move: the ticket it waits on, else its state. Its agent follows its title.
fn ticket_move(item: &Item) -> (&'static str, Color, String) {
    let Item::Ticket { state, waits_on, .. } = item else {
        return ("", DIM, String::new());
    };
    match waits_on {
        Some(_) => ("·", FAINT, "waits".to_string()),
        None => ("·", FAINT, state.to_lowercase()),
    }
}

/// The agent on a row, as a place `t` reads, when ot has its transcript.
/// Where a row is for the Claude at work on it: one whose transcript ot
/// reads, one in a Rex terminal, or both.
fn at_work(agent: &Option<Worker>) -> impl Iterator<Item = Place> {
    let read = agent.as_ref().filter(|w| w.session.is_some()).map(|_| Place::Agent);
    let attach = agent.as_ref().filter(|w| w.terminal.is_some()).map(|_| Place::AgentTerminal);
    read.into_iter().chain(attach)
}

fn agent_word(w: &Worker) -> &'static str {
    match (w.state, &w.agent) {
        (State::Busy, _) => WORKING,
        (_, Some(_)) => "agent waiting",
        (_, None) => "Claude waiting",
    }
}

/// What an MR's row says at its right.
enum Says<'a> {
    /// What waits on you there, ready (Doing::on_you).
    Yours(&'a str),
    Doing(&'a str),
    /// Its landing's word, and whether it is ready for you to merge.
    Landing(&'a str, bool),
    Move(Move),
}

/// The first that applies: what is being done to it, what its landing
/// waits on, its move. Its agent follows its branch.
fn says<'a>(mv: Move, doing: Option<&'a Doing>, landing: Option<&'a Said>) -> Says<'a> {
    match (doing, landing) {
        (Some(d), _) if d.on_you => Says::Yours(&d.word),
        (Some(d), _) => Says::Doing(&d.word),
        (None, Some(Said { word: Some(w), ready, .. })) => Says::Landing(w, *ready),
        (None, _) => Says::Move(mv),
    }
}

/// What each row waits on you for, by what a notification calls the row:
/// an entry that appears or changes is news (App::tell). An MR's is what
/// its row says when that is yours to do, read past work under way on it,
/// so a merge that GitLab is slow to show isn't news again; Claude's is
/// that it stopped, unless it runs in Rex, which tells of it first-hand.
pub fn waits(snap: &Snapshot, b: &Board, doing: &HashMap<u64, Doing>, landing: &HashMap<u64, Said>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let stopped = |w: &Worker| matches!(w.state, State::Idle | State::Asks) && w.terminal.is_none();
    for r in b.tree.iter().chain(&b.not_sent).chain(&b.claude) {
        match &r.item {
            Item::Mr { iid, branch, mv, agent, .. } => {
                let what = mr_wants(snap, *iid, *mv, doing, landing);
                out.extend(what.map(|w| (format!("{branch} {}", bang(*iid)), w)));
                out.extend(agent.as_ref().filter(|w| stopped(w)).map(|w| (w.name.clone(), agent_word(w).to_string())));
            }
            Item::Ticket { agent: Some(w), .. } | Item::Label { lead: Some(w), .. } if stopped(w) => {
                out.insert(w.name.clone(), agent_word(w).to_string());
            }
            Item::Claude { title: name, state: state @ (State::Idle | State::Asks | State::Unread | State::Marked), terminal: None, .. } => {
                out.insert(name.clone(), state.word().to_string());
            }
            _ => {}
        }
    }
    out
}

/// What an MR's row waits on you for: what it says when that is yours to
/// do, read past work under way on it.
fn mr_wants(snap: &Snapshot, iid: u64, mv: Move, doing: &HashMap<u64, Doing>, landing: &HashMap<u64, Said>) -> Option<String> {
    match says(mv, doing.get(&iid).filter(|d| d.on_you), landing.get(&iid)) {
        // A rebase shows on its row but is never news.
        Says::Yours(REBASE_READY) | Says::Move(Move::Rebase) => None,
        Says::Yours(w) | Says::Landing(w, true) => Some(w.to_string()),
        // GitLab looking again at a conflict isn't one yet.
        Says::Move(mv) if mv.on_you() && !snap.mr(iid).is_some_and(|m| m.rechecking) => Some(mv.word()),
        _ => None,
    }
}

/// Every row's pick in the board's order, folded ones too.
fn board_order(b: &Board) -> Vec<Pick> {
    b.tree.iter().chain(&b.claude).chain(&b.not_sent).filter_map(|r| pick_of(&r.item)).collect()
}

/// Of `hits`, the one after `at` in the board's order, or before it, round
/// to the start.
pub fn step(b: &Board, hits: &[Pick], at: Option<&Pick>, forward: bool) -> Option<Pick> {
    let order = board_order(b);
    let pos = |p: &Pick| order.iter().position(|q| q == p);
    let now = at.and_then(pos);
    let mut hits: Vec<&Pick> = hits.iter().collect();
    hits.sort_by_key(|p| pos(p));
    let next = match (now, forward) {
        (Some(n), true) => hits.iter().find(|p| pos(p) > Some(n)).or(hits.first()),
        (Some(n), false) => hits.iter().rev().find(|p| pos(p) < Some(n)).or(hits.last()),
        (None, _) => hits.first(),
    };
    next.map(|p| (*p).clone())
}

/// A line's lead: the margin, then the cursor's mark on the row it is on.
fn lead(o: &mut Out, marked: bool) {
    o.put("  ", Style::new());
    o.put(if marked { "▌ " } else { "  " }, fg(TEAL));
}

fn tree(s: &Screen, v: &View, right: usize) -> (Vec<Line<'static>>, Range<usize>) {
    let b = s.board;
    let mut out: Vec<Line<'static>> = vec![];
    let mut cur = 0..0;
    if b.tree.is_empty() && b.claude.is_empty() && b.not_sent.is_empty() {
        if s.snap.as_of > 0 {
            out.push(Line::styled("   nothing open", fg(DIM)));
        }
        return (out, cur);
    }
    let cols = Cols::new(right);
    // While flashing, a row that matches shows its letter where the cursor's
    // mark goes, and every other row fades.
    let flashing = matches!(&v.mode, Mode::Flash { text } if !text.is_empty());
    let labels = match &v.mode {
        Mode::Flash { text } => flash(v, b, text),
        _ => vec![],
    };
    let selected = v.selected(b);
    let rows = |rows: Vec<&Row>, out: &mut Vec<Line<'static>>, cur: &mut Range<usize>| {
        for r in rows {
            let pick = pick_of(&r.item);
            let on = pick.as_ref().is_some_and(|p| v.at.as_ref() == Some(p));
            let start = out.len();
            match &r.item {
                Item::Label { name, .. } if v.shut.contains(name) => out.push(folded(b, r, name, on)),
                _ => row(r, &cols, on, s, out),
            }
            if on {
                *cur = start..out.len();
            }
            if pick.as_ref().is_some_and(|p| selected.contains(p)) {
                for l in out[start..].iter_mut().filter(|l| l.spans.len() > 1) {
                    l.spans[1] = Span::styled("▌ ", fg(PINK));
                }
            }
            if !flashing {
                continue;
            }
            let label = pick.and_then(|p| labels.iter().find(|(q, _)| *q == p)).map(|(_, c)| *c);
            for (i, l) in out[start..].iter_mut().enumerate() {
                match label {
                    Some(c) if i == 0 && l.spans.len() > 1 => l.spans[1] = Span::styled(format!("{c} "), fg(PINK).bold()),
                    Some(_) => {}
                    None => l.spans.iter_mut().for_each(|sp| sp.style = sp.style.fg(FAINT)),
                }
            }
        }
    };
    if !b.tree.is_empty() {
        // A section's name outranks the projects under it, which are dim.
        out.push(Line::styled(
            format!("   {}", s.snap.default_branch),
            fg(DIM),
        ));
        out.push(Line::styled(format!("{}│", " ".repeat(LEAD_W)), fg(FAINT)));
        rows(v.shown(b).collect(), &mut out, &mut cur);
    }
    if !b.claude.is_empty() {
        if !out.is_empty() {
            out.push(Line::default());
        }
        out.push(Line::styled("   claude", fg(DIM)));
        rows(b.claude.iter().collect(), &mut out, &mut cur);
    }
    if !b.not_sent.is_empty() {
        out.push(Line::default());
        let on = v.at == Some(Pick::Fold);
        let n = b
            .not_sent
            .iter()
            .filter(|r| matches!(r.item, Item::Mr { .. }))
            .count();
        let mut o = Out::default();
        lead(&mut o, on);
        o.put(if v.fold_open { "▾ " } else { "▸ " }, fg(DIM));
        o.put(&format!("{n} not sent"), fg(DIM));
        if on {
            cur = out.len()..out.len() + 1;
        }
        out.push(band(o.line(), on));
        if v.fold_open {
            rows(b.not_sent.iter().collect(), &mut out, &mut cur);
        }
    }
    (out, cur)
}

/// A folded project's name, after how many MRs and tickets it holds.
fn folded(b: &Board, r: &Row, name: &str, on: bool) -> Line<'static> {
    let n = b
        .by_project()
        .filter(|(p, r)| *p == Some(name) && matches!(r.item, Item::Mr { .. } | Item::Ticket { .. }))
        .count();
    let mut o = Out::default();
    lead(&mut o, on);
    o.put(&r.rails, fg(FAINT));
    o.put("▸ ", fg(DIM));
    o.put(name, fg(DIM).bold());
    o.put(&format!(" · {n}"), fg(DIM));
    if let Some((tag, color)) = agent_tag(&r.item) {
        o.put(&tag, fg(color));
    }
    if let Some((word, color)) = label_word(&r.item) {
        o.put(&format!("  {word}"), fg(color));
    }
    band(o.line(), on)
}

fn band(l: Line<'static>, on: bool) -> Line<'static> {
    if on {
        l.style(Style::new().bg(BAND))
    } else {
        l
    }
}

/// A row as lines: its rails, glyph and text (wrapped under itself when
/// long), and on the first line its move and its number.
fn row(
    r: &Row,
    cols: &Cols,
    on: bool,
    s: &Screen,
    out: &mut Vec<Line<'static>>,
) {
    let (glyph, glyph_fg, text, iid) = match &r.item {
        Item::Gap | Item::Label { .. } => {
            let mut o = Out::default();
            lead(&mut o, on);
            o.put(&r.rails, fg(FAINT));
            if let Item::Label { name, .. } = &r.item {
                o.put(name, fg(DIM).bold());
                if let Some((tag, color)) = agent_tag(&r.item) {
                    o.put(&tag, fg(color));
                }
                if let Some((word, color)) = label_word(&r.item) {
                    o.pad_to(cols.move_col.max(o.w + 2));
                    o.put(&word, fg(color));
                }
            }
            out.push(band(o.line(), on));
            return;
        }
        Item::Mr { iid, title, mv, .. } => (mv.glyph(), tone(mv.tone()), title, bang(*iid)),
        Item::Elsewhere { iid, title, mv, .. } => (mv.glyph(), tone(mv.tone()), title, bang(*iid)),
        Item::Ticket { id, title, .. } => {
            let (glyph, color, _) = ticket_move(&r.item);
            (glyph, color, title, id.clone())
        }
        Item::Here(b) => ("◆", TEAL, b, String::new()),
        Item::Claude {
            title, state, ago, ..
        } => (state.glyph(), tone(state.tone()), title, ago.clone()),
        Item::Terminal { name, state, mr, .. } => (state.glyph(), tone(state.tone()), name, mr.map_or(String::new(), bang)),
    };
    // What is being done to it says so in place of its move, and what its
    // landing waits on, under that; then an agent busy on it.
    let mut also = vec![];
    let (word, word_fg) = match &r.item {
        Item::Mr { iid, mv, ticket, .. } => {
            let said = match says(*mv, s.doing.get(iid), s.landing.get(iid)) {
                Says::Yours(w) => (w.to_string(), ORANGE),
                Says::Doing(w) => (format!("{w}…"), AMBER),
                Says::Landing(w, ready) => (w.to_string(), if ready { TEAL } else { GREEN }),
                Says::Move(mv) => {
                    if let Some(mr) = s.snap.mr(*iid) {
                        also = model::also(mr, mv, &s.snap.me);
                    }
                    (mv.word(), word_color(mv))
                }
            };
            also.extend(ticket.clone());
            said
        }
        Item::Ticket { .. } => {
            let (_, color, word) = ticket_move(&r.item);
            (word, if color == FAINT { DIM } else { color })
        }
        Item::Elsewhere { mv, .. } => (mv.word(), word_color(*mv)),
        Item::Claude { state, .. } | Item::Terminal { state, .. } => (state.word().to_string(), tone(state.tone())),
        Item::Here(_) | Item::Gap | Item::Label { .. } => (HERE.to_string(), DIM),
    };
    let room = cols.num_col.saturating_sub(2 + text_x(r)).max(MIN_BRANCH_W);
    // Claude's: the machine it runs on unless here, then after its name what
    // it is on, cut short of its number; the panel says the ticket it works for.
    let (machine, doing) = match &r.item {
        Item::Claude { doing, .. } => ("", doing.as_str()),
        Item::Terminal { address, said, .. } => (crate::terminal::machine(address), said.as_str()),
        _ => ("", ""),
    };
    let machine = if machine.is_empty() { String::new() } else { format!(" {CLOUD}") };
    let said_x = text_x(r) + width(text) + width(&machine) + 2;
    let said = match cols.num_col.checked_sub(said_x + 2) {
        Some(w) if w >= MIN_SAID_W && !doing.is_empty() => cut(doing, w),
        _ => String::new(),
    };
    let parts = wrap(text, room);
    for (i, part) in parts.iter().enumerate() {
        let first = i == 0;
        let mut o = Out::default();
        lead(&mut o, on && first);
        if first {
            o.put(&r.rails, fg(FAINT));
            o.put(glyph, fg(glyph_fg));
            o.put(" ", Style::new());
        } else {
            o.put(&r.wrap_rails, fg(FAINT));
        }
        o.put(part, fg(TEXT));
        if !first {
            out.push(band(o.line(), on));
            continue;
        }
        o.put(&machine, fg(DIM));
        if let Some((tag, color)) = agent_tag(&r.item) {
            o.put(&tag, fg(color));
        }
        if let Some((tag, color)) = tour_tag(s.snap, &r.item) {
            o.put(tag, fg(color));
        }
        if !said.is_empty() {
            o.pad_to(said_x);
            o.put(&said, fg(DIM));
        }
        o.pad_to((cols.num_col + NUM_W).saturating_sub(width(&iid)).max(o.w + 1));
        o.put(&iid, fg(DIM));
        o.pad_to(cols.move_col.max(o.w + 2));
        o.put(&word, fg(word_fg));
        // As many of what else holds it as fit before the board's edge.
        o.pad_to(cols.notes_col.max(o.w + 2));
        let mut sep = "";
        for a in &also {
            if o.w + width(sep) + width(a) > cols.right {
                break;
            }
            o.put(sep, fg(DIM));
            o.put(a, fg(DIM));
            sep = " · ";
        }
        out.push(band(o.line(), on));
    }
}

/// The Claude on a row of the tree, after its branch or title: its name and
/// the machine it runs on unless here, in the color of its state.
fn agent_tag(item: &Item) -> Option<(String, Color)> {
    let (Item::Mr { agent: Some(w), .. } | Item::Ticket { agent: Some(w), .. } | Item::Label { lead: Some(w), .. }) = item else {
        return None;
    };
    // By what it is to the row, not its name: the swarm names an agent after
    // the ticket it started on, which is seldom the row's.
    let who = if matches!(item, Item::Label { .. }) { "lead" } else { "Claude" };
    Some((format!("  {}", called(who, w)), tone(w.state.tone())))
}

/// An MR's tour after its title while it is news: amber while Claude tells
/// it, as a busy Claude is, then teal until you read it, as an unread one is.
fn tour_tag(snap: &Snapshot, item: &Item) -> Option<(&'static str, Color)> {
    let Item::Mr { iid, .. } = item else { return None };
    match snap.mr(*iid)?.tour? {
        Toured::Telling => Some(("  touring…", AMBER)),
        Toured::Unread => Some(("  tour", TEAL)),
        Toured::Read => None,
    }
}

/// `who`, marked with CLOUD when `w` runs on another machine.
fn called(who: &str, w: &Worker) -> String {
    let remote = w.terminal.as_deref().map(crate::terminal::machine).is_some_and(|m| !m.is_empty());
    if remote { format!("{who} {CLOUD}") } else { who.to_string() }
}

/// A move's word in its glyph's color, but a draft's faint glyph would
/// leave its word unreadable.
fn word_color(mv: Move) -> Color {
    tone(if mv.tone() == Tone::Faint {
        Tone::Dim
    } else {
        mv.tone()
    })
}

/// The most lines any shown row's panel takes, its rules with them: the
/// height the panel keeps wherever the cursor goes.
fn tallest_panel(s: &Screen, v: &mut View, right: usize) -> usize {
    // Only the cursor's row is told where ␣cc would start a Claude; every row is measured as told.
    let s = &Screen { new_claude: s.new_claude.or(Some("in your checkout, ~/project on main")), ..*s };
    let picks: Vec<Pick> = v.shown(s.board).chain(&s.board.claude).chain(s.board.not_sent.iter().filter(|_| v.fold_open)).filter_map(|r| pick_of(&r.item)).collect();
    let at = v.at.take();
    let tall = picks
        .into_iter()
        .map(|p| {
            v.at = Some(p);
            panel_lines(s, v, right).len()
        })
        .max()
        .unwrap_or(0);
    v.at = at;
    tall
}

fn rule(right: usize) -> Line<'static> {
    Line::styled(
        format!(" {}", "─".repeat(right.saturating_sub(1))),
        fg(FAINT),
    )
}

fn panel_lines(s: &Screen, v: &View, right: usize) -> Vec<Line<'static>> {
    let mut out = vec![rule(right)];
    let text = right.saturating_sub(2);
    match &v.at {
        Some(Pick::Mr(iid)) => {
            let iid = *iid;
            let Some(mr) = s.snap.mr(iid) else {
                return vec![];
            };
            let agent = match v.item(s.board) {
                Some(Item::Mr { agent, .. }) => agent.as_ref(),
                _ => None,
            };
            let p = panel(mr, s.snap, s.rules, agent);
            out.extend(title_lines(&p.title, &bang(iid), right));
            // Work under way on it, the whole of what it is at; and its
            // landing, if it has come to it. The panel is a glance: Claude's
            // reason for the landing waits for the merge question, unless ot
            // merges it itself and asks none, and the ticket's comments for
            // the ticket (l).
            let (merge, land) = (keys::of(Act::Review, &[Place::Mr]), keys::of(Act::Land, &[Place::Mine]));
            let landing = s.landing.get(&iid).map(|l| match (l.ready, &l.why) {
                (true, _) => format!("landing {}: {merge} merges this one, once you say y; {land} stops it", l.names),
                (false, Some(why)) if l.itself => format!("landing {}: ot merges this one itself; {land} stops it. Claude: {why}", l.names),
                (false, _) => format!("landing {}; {land} stops it", l.names),
            });
            let detail = s.doing.get(&iid).map(|d| d.detail.clone()).filter(|d| !d.is_empty());
            for line in detail.into_iter().chain(landing) {
                out.extend(prose(&line, AMBER, text));
            }
            let head = Span::styled(format!("{} {}", p.mv.glyph(), p.mv.word()), fg(word_color(p.mv)));
            let mut facts = vec![head];
            facts.extend(p.facts.into_iter().map(|f| Span::styled(f, fg(TEXT))));
            out.extend(pack(&facts, text).into_iter().map(indent));
            out.extend(agent.into_iter().flat_map(|w| agent_lines("Claude", w, s, text)));
            out.extend(s.new_claude.and_then(|place| new_claude_line(v.item(s.board), place)).into_iter().flat_map(|l| prose(&l, DIM, text)));
        }
        Some(Pick::Elsewhere(url)) => {
            let Some(mr) = s.snap.elsewhere.values().flatten().find(|m| m.url == *url) else {
                return vec![];
            };
            let mv = model::move_of(mr, &s.snap.me, s.rules);
            out.extend(title_lines(&mr.title, &bang(mr.iid), right));
            let head = Span::styled(format!("{} {}", mv.glyph(), mv.word()), fg(word_color(mv)));
            out.extend(pack(&[head, Span::styled(mr.author.clone(), fg(TEXT))], text).into_iter().map(indent));
            out.extend(prose(&format!("{url}: another project's, so {} opens it in the browser", keys::of(Act::Web, &[Place::Elsewhere])), DIM, text));
        }
        Some(Pick::Ticket(id)) => {
            let (Some(t), Some(item)) = (s.tickets.iter().find(|t| t.id == *id), v.item(s.board)) else {
                return vec![];
            };
            out.extend(title_lines(&t.title, id, right));
            let (glyph, color, word) = ticket_move(item);
            let color = if color == FAINT { DIM } else { color };
            // The board says only that it waits; here, on what, by name.
            let by = |b: &String| s.tickets.iter().find(|t| t.id == *b).map_or_else(|| b.clone(), |t| t.title.clone());
            let waits = (!t.blocked_by.is_empty()).then(|| format!("waits on {}", t.blocked_by.iter().map(by).collect::<Vec<_>>().join(", ")));
            let word = waits.unwrap_or(word);
            let mut facts = vec![Span::styled(format!("{glyph} {word}"), fg(color))];
            if !word.eq_ignore_ascii_case(&t.state) {
                facts.push(Span::styled(t.state.clone(), fg(TEXT)));
            }
            let agent = match item {
                Item::Ticket { agent, .. } => agent.as_ref(),
                _ => None,
            };
            facts.push(Span::styled(format!("in {}", t.project), fg(TEXT)));
            facts.push(Span::styled("no MR yet".to_string(), fg(TEXT)));
            out.extend(pack(&facts, text).into_iter().map(indent));
            out.extend(agent.into_iter().flat_map(|w| agent_lines("Claude", w, s, text)));
            out.extend(s.new_claude.and_then(|place| new_claude_line(v.item(s.board), place)).into_iter().flat_map(|l| prose(&l, DIM, text)));
            // With no MR to say where it stands, the newest comment does.
            out.extend(newest_comment(t, s, text));
        }
        Some(Pick::Session(_)) => {
            let Some(Item::Claude { title, doing, facts, why, .. }) = v.item(s.board) else {
                return vec![];
            };
            out.extend(prose(title, TEXT, text));
            if !why.is_empty() {
                out.extend(prose(why, TEXT, text));
            }
            out.extend(prose(doing, DIM, text));
            let facts: Vec<Span<'static>> = facts
                .iter()
                .map(|f| Span::styled(f.clone(), fg(TEXT)))
                .collect();
            out.extend(pack(&facts, text).into_iter().map(indent));
        }
        Some(Pick::Terminal(address)) => {
            let Some(Item::Terminal { name, state, said, mr, why, .. }) = v.item(s.board) else {
                return vec![];
            };
            let place = crate::terminal::machine(address);
            out.extend(title_lines(name, &if place.is_empty() { "in Rex".to_string() } else { format!("in Rex on {place}") }, right));
            if !why.is_empty() {
                out.extend(prose(why, TEXT, text));
            }
            out.extend(prose(said, DIM, text));
            let state = Span::styled(format!("{} {}", state.glyph(), state.word()), fg(tone(state.tone())));
            let on = mr.map(|iid| Span::styled(format!("on {}", bang(iid)), fg(TEXT)));
            let facts: Vec<Span<'static>> = [state].into_iter().chain(on).collect();
            out.extend(pack(&facts, text).into_iter().map(indent));
        }
        Some(Pick::Fold) => {
            let facts = [
                "yours, and nobody was asked to review them".to_string(),
                format!("quiet for {} days or more", model::QUIET / model::DAY),
            ]
            .map(|f| Span::styled(f, fg(TEXT)));
            out.extend(pack(&facts, text).into_iter().map(indent));
        }
        Some(Pick::Project(name)) => {
            out.extend(title_lines(name, "", right));
            // Its questions are its lead's to explain; folded, what it holds.
            if let Some(Item::Label { lead: Some(w), .. }) = v.item(s.board) {
                out.extend(agent_lines("Its lead", w, s, text));
            }
            out.extend(s.new_claude.and_then(|place| new_claude_line(v.item(s.board), place)).into_iter().flat_map(|l| prose(&l, DIM, text)));
            if !v.shut.contains(name) {
                return out;
            }
            let folded: Vec<Span<'static>> = s
                .board
                .by_project()
                .filter(|(p, _)| *p == Some(name.as_str()))
                .filter_map(|(_, r)| match &r.item {
                    Item::Mr { title: t, .. } | Item::Ticket { title: t, .. } => Some(Span::styled(t.clone(), fg(DIM))),
                    _ => None,
                })
                .collect();
            out.extend(pack(&folded, text).into_iter().map(indent));
        }
        None => return vec![],
    }
    if let Some((item, at)) = v.item(s.board).and_then(|i| Some((i, Stage::of(i)?))) {
        let busy = matches!(item, Item::Mr { agent: Some(w), .. } | Item::Ticket { agent: Some(w), .. } if w.state == State::Busy);
        out.push(Line::default());
        out.extend(track(at, if busy { AMBER } else { TEAL }, text));
    }
    out.push(rule(right));
    out
}

/// Where a ticket of yours has got, `at` on the track from its ticket to
/// live: the stations passed and the line up to it in `color`, the rest
/// faint, each station's name under it.
fn track(at: Stage, color: Color, text: usize) -> Vec<Line<'static>> {
    // Five gaps between six stations, the last name four wide.
    let gap = (text.saturating_sub(4) / 5).clamp(7, 10);
    let (mut line, mut names) = (Out::default(), Out::default());
    line.put("  ", Style::new());
    for (i, stage) in Stage::ALL.into_iter().enumerate() {
        let style = fg(if stage <= at { color } else { FAINT });
        if i > 0 {
            line.put(&if stage <= at { "━" } else { "─" }.repeat(gap - 1), style);
        }
        line.put(if stage <= at { "●" } else { "○" }, style);
        names.pad_to(2 + gap * i);
        names.put(stage.word(), fg(if stage == at { color } else { DIM }));
    }
    vec![line.line(), names.line()]
}

/// A title wrapped under itself, `handle` at the right of its first line.
fn title_lines(title: &str, handle: &str, right: usize) -> Vec<Line<'static>> {
    let text = right.saturating_sub(2);
    let mut out = vec![];
    for (i, l) in wrap(title, text.saturating_sub(width(handle) + 2)).into_iter().enumerate() {
        let mut o = Out::default();
        o.put("  ", Style::new());
        o.put(&l, fg(TEXT));
        if i == 0 {
            o.pad_to(right.saturating_sub(width(handle)));
            o.put(handle, fg(DIM));
        }
        out.push(o.line());
    }
    out
}

/// What a project's name says where a row's move goes: how many of its
/// tickets ask you something, else how many of its Claudes are unread,
/// else what its lead is doing.
fn label_word(item: &Item) -> Option<(String, Color)> {
    match item {
        Item::Label { unread, .. } if *unread > 0 => Some((format!("{} · {unread}", State::Unread.word()), tone(State::Unread.tone()))),
        Item::Label { lead: Some(w), .. } => Some((w.state.word().to_string(), tone(w.state.tone()))),
        _ => None,
    }
}

/// What ␣cc does on the row, in `place`: on a project's name, take you to
/// its lead, started if it isn't, with what its tickets ask you; else start
/// a Claude on the row, whose question, if it asks one, is the lead's.
/// Nothing on a row a Claude already works on, which is its alone.
fn new_claude_line(item: Option<&Item>, place: &str) -> Option<String> {
    let key = keys::of(Act::Claude, &[Place::Board]);
    Some(match item {
        Some(Item::Label { lead: Some(_), .. }) => return None,
        Some(Item::Label { .. }) => format!("{key} starts its lead, {place}"),
        Some(Item::Mr { agent: Some(_), .. } | Item::Ticket { agent: Some(_), .. }) => return None,
        _ => format!("{key} starts a new Claude on this, {place}"),
    })
}

/// The first line of a ticket's newest comment, as of when; in the color
/// of what waits on you while it asks you something.
fn newest_comment(t: &Ticket, s: &Screen, text: usize) -> Vec<Line<'static>> {
    let Some(first) = t.comment.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return vec![];
    };
    let said = format!("{}, {}: {first}", t.id, model::ago(s.now - t.commented));
    prose(&said, DIM, text)
}

/// What the panel says of `who`, the agent on a row: what it is on while
/// it works, and once it stops, Haiku's line on where its work stands.
fn agent_lines(who: &str, w: &Worker, s: &Screen, text: usize) -> Vec<Line<'static>> {
    let (state, said, color) = match w.state {
        State::Busy => ("is working".to_string(), w.doing.as_str(), AMBER),
        State::Asks => ("needs you".to_string(), s.briefs.of(w).unwrap_or(""), ORANGE),
        State::Error => ("hit an API error".to_string(), w.doing.as_str(), RED),
        State::Idle | State::Unread | State::Marked => (
            match model::ago(s.now - w.at).as_str() {
                "now" => "just stopped".to_string(),
                ago => format!("stopped {ago} ago"),
            },
            s.briefs.of(w).unwrap_or(""),
            tone(w.state.tone()),
        ),
    };
    let said = if said.is_empty() { String::new() } else { format!(" · {said}") };
    prose(&format!("{} {state}{said}", called(who, w)), color, text)
}

/// `said` on one line under the panel's margin, cut with … where it runs
/// past `text` columns: the panel is a glance, and the rest is a key away.
fn prose(said: &str, color: Color, text: usize) -> Vec<Line<'static>> {
    let mut parts = wrap(said, text.saturating_sub(1)).into_iter();
    let Some(mut line) = parts.next().filter(|l| !l.is_empty()) else {
        return vec![];
    };
    if parts.next().is_some() {
        line.push('…');
    }
    let mut o = Out::default();
    o.put("  ", Style::new());
    o.put(&line, fg(color));
    vec![o.line()]
}

fn indent(l: Line<'static>) -> Line<'static> {
    let mut spans = vec![Span::raw("  ")];
    spans.extend(l.spans);
    Line::from(spans)
}

/// The footer, as the board's mode has it.
fn footer(s: &Screen, v: &View, right: usize) -> Line<'static> {
    let mut o = Out::default();
    o.put("  ", Style::new());
    match &v.mode {
        Mode::Help => o.put("any key goes back", fg(DIM)),
        // A question is asked in its own box over the board, with its own
        // keys; the footer says nothing that could be taken for them.
        Mode::Confirm { .. }
        | Mode::Rebase { .. }
        | Mode::Land(_)
        | Mode::Approve { .. }
        | Mode::Note { .. }
        | Mode::Typing(_)
        | Mode::Tell { .. }
        | Mode::Rename { .. }
        | Mode::Group { .. }
        | Mode::Stop(_)
        | Mode::End(_)
        | Mode::Find { .. }
        | Mode::Unpushed(_)
        | Mode::Message(..)
        | Mode::Revive { .. } => {}
        Mode::Board if v.leader.is_some() => put_keys(&mut o, &[("esc", " closes")]),
        Mode::Flash { text } => {
            o.put("flash ", fg(PINK).bold());
            o.put(text, fg(TEXT));
            o.put("▏", fg(TEXT));
            o.put("   type a name; a row's letter jumps there, enter the first, esc stops", fg(DIM));
        }
        Mode::Board => {
            match s.note {
                Some(n) => o.put(n, fg(DIM)),
                None if v.selecting() => {
                    o.put(&format!("visual {}  ", v.selected(s.board).len()), fg(PINK).bold());
                    put_keys(&mut o, &[("t", " tours  "), ("Y", " copies findings  "), ("y", " copies links  "), ("m", " files MRs in a group  "), ("esc", " stops")]);
                }
                None => board_keys(&mut o, s, v, right),
            }
            o.pad_to(right.saturating_sub(width(KEYS_HINT)));
            put_keys(&mut o, &[("?", " keys")]);
        }
    }
    o.line()
}

const KEYS_HINT: &str = "? keys";

/// Keys and what they do, the keys bright.
fn put_keys(o: &mut Out, keys: &[(&str, &str)]) {
    for (k, does) in keys {
        o.put(k, fg(TEXT));
        o.put(does, fg(DIM));
    }
}

/// The keys that work on the row, as many as fit: enter, then the row's
/// own move (what it wants is what you'd press), then link and web, which
/// you press most, then the rest in the table's order.
fn board_keys(o: &mut Out, s: &Screen, v: &View, right: usize) {
    let wanted = match &v.at {
        Some(Pick::Mr(iid)) => s
            .snap
            .mr(*iid)
            .and_then(|m| model::move_of(m, &s.snap.me, s.rules).act()),
        _ => None,
    };
    // The keys typed at once, and of those under space only what the row
    // wants next; then the menu.
    let places = v.places(s.snap, s.board);
    let mut ks: Vec<&keys::Key> = keys::footer(&places)
        .filter(|k| !k.key.starts_with(keys::LEADER) || Some(k.act) == wanted)
        .collect();
    ks.sort_by_key(|k| (k.key != "enter", Some(k.act) != wanted));
    let menu = (!keys::next(keys::LEADER, &places).is_empty()).then_some(("␣".to_string(), "menu"));
    let shown = ks.iter().map(|k| (keys::shown(k.key), k.word)).chain(menu);
    let end = right.saturating_sub(width(KEYS_HINT));
    for (key, word) in shown {
        if o.w + width(&key) + 1 + width(word) + 2 > end {
            break;
        }
        put_keys(o, &[(&key, &format!(" {word}  "))]);
    }
}

/// What an agent on another machine than this one shows after its name:
/// Nerd Font's cloud outline, which Ghostty draws at text size.
const CLOUD: &str = "\u{F0163}";

/// The letters flash jumps with, the home row first.
const LABELS: &str = "asdfghjklqwertyuiopzxcvbnm";

/// What a row is called on the board, which flash matches: its name, then
/// the MR it is on as you'd type its number, "!12345".
fn row_name(item: &Item) -> String {
    match item {
        Item::Mr { title, iid, .. } | Item::Terminal { name: title, mr: Some(iid), .. } => format!("{title} !{iid}"),
        Item::Ticket { title: t, .. } | Item::Claude { title: t, .. } | Item::Terminal { name: t, .. } => t.clone(),
        Item::Label { name, .. } => name.clone(),
        _ => String::new(),
    }
}

/// The rows on the board whose names have `text`, any case, each with the
/// letter that jumps there. A letter that comes next in one of those names
/// is never a label, so typing on narrows rather than jumps.
pub fn flash(v: &View, b: &Board, text: &str) -> Vec<(Pick, char)> {
    let q = text.to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    let picks = v.picks(b);
    let rows = v.shown(b).chain(&b.claude).chain(b.not_sent.iter().filter(|_| v.fold_open));
    let mut hits: Vec<(Pick, Option<char>)> = vec![];
    for r in rows {
        let Some(p) = pick_of(&r.item).filter(|p| picks.contains(p)) else { continue };
        let name = row_name(&r.item).to_lowercase();
        if let Some(i) = name.find(&q) {
            hits.push((p, name[i + q.len()..].chars().next()));
        }
    }
    let next: HashSet<char> = hits.iter().filter_map(|(_, c)| *c).collect();
    let mut labels = LABELS.chars().filter(|c| !next.contains(c));
    hits.into_iter().filter_map(|(p, _)| Some((p, labels.next()?))).collect()
}

/// What the finder looks for: a row by its name, fuzzily (␣sf), or by the
/// words anywhere in it, every Claude's whole transcript included (␣sg).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    Name,
    Words,
}

/// What the finder can land on: a row, or one of the keys at the cursor's,
/// done by name.
#[derive(Clone, Debug)]
pub struct Found {
    pub hit: Hit,
    pub kind: &'static str,
    pub name: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Row(Pick),
    Act(Act),
}

/// The keys the cursor's row takes, by what they do, for the finder: a
/// command named "merge" does what ␣mm does.
pub fn actions(places: &[Place]) -> Vec<Found> {
    let mut out: Vec<Found> = vec![];
    for k in keys::help(places).filter(|k| !k.word.is_empty() && !matches!(k.act, Act::Find | Act::Grep)) {
        if out.iter().any(|f| f.hit == Hit::Act(k.act)) {
            continue;
        }
        let name = format!("{}  {}", k.word, keys::shown(k.key));
        out.push(Found { hit: Hit::Act(k.act), kind: "do", name, text: k.help.to_string() });
    }
    out
}

/// Every row the finder can land on, in the board's order, folded ones too.
pub fn findable(b: &Board, snap: &Snapshot, tickets: &[Ticket], sessions: &[Session]) -> Vec<Found> {
    let ticket = |id: &str| tickets.iter().find(|t| t.id == id);
    let rows = b.tree.iter().chain(&b.claude).chain(&b.not_sent);
    rows.filter_map(|r| {
        let pick = pick_of(&r.item)?;
        let (kind, name, text) = match &r.item {
            Item::Mr { iid, title, branch, ticket: id, agent, .. } => {
                let t = id.as_deref().and_then(ticket);
                let parts = [
                    Some(title.as_str()),
                    Some(branch.as_str()),
                    snap.mr(*iid).map(|m| m.title.as_str()),
                    t.map(|t| t.id.as_str()),
                    t.map(|t| t.title.as_str()),
                    t.map(|t| t.comment.as_str()),
                    agent.as_ref().map(|w| w.name.as_str()),
                ];
                ("MR", format!("{title}  {}", bang(*iid)), parts.into_iter().flatten().collect::<Vec<_>>().join("\n"))
            }
            Item::Ticket { id, title, agent, .. } => {
                let parts = [Some(title.as_str()), Some(id.as_str()), ticket(id).map(|t| t.comment.as_str()), agent.as_ref().map(|w| w.name.as_str())];
                ("ticket", format!("{title}  {id}"), parts.into_iter().flatten().collect::<Vec<_>>().join("\n"))
            }
            Item::Label { name, lead, .. } => ("project", name.clone(), format!("{name}\n{}", lead.as_ref().map_or("", |w| w.name.as_str()))),
            Item::Claude { id, title, why, doing, .. } => {
                let said = sessions.iter().find(|s| s.id == *id).map_or(String::new(), |s| said(&s.turns));
                ("claude", title.clone(), format!("{title}\n{why}\n{doing}\n{said}"))
            }
            Item::Terminal { name, why, said, .. } => ("claude", name.clone(), format!("{name}\n{why}\n{said}")),
            _ => return None,
        };
        Some(Found { hit: Hit::Row(pick), kind, name, text })
    })
    .collect()
}

/// Everything said and done in `turns`, its agents' turns too, a line each.
fn said(turns: &[Turn]) -> String {
    turns
        .iter()
        .flat_map(|t| std::iter::once(t.text.clone()).chain(t.agent.as_ref().map(|a| said(&a.turns))))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The rows that match `query`: by name, best first; by words, every word
/// somewhere in a row, in the board's order, each with the line its first
/// word is on.
pub fn matching<'f>(found: &'f [Found], search: Search, query: &str) -> Vec<(&'f Found, String)> {
    let q = query.trim().to_lowercase();
    match search {
        Search::Name => {
            let mut scored: Vec<(i32, &Found)> = found.iter().filter_map(|f| Some((fuzzy(&q, &f.name.to_lowercase())?, f))).collect();
            // Stable, so an empty query keeps the board's order.
            scored.sort_by_key(|(score, _)| -score);
            scored.into_iter().map(|(_, f)| (f, String::new())).collect()
        }
        Search::Words => {
            let words: Vec<&str> = q.split_whitespace().collect();
            if words.is_empty() {
                return vec![];
            }
            found
                .iter()
                .filter(|f| {
                    let text = f.text.to_lowercase();
                    words.iter().all(|w| text.contains(w))
                })
                .map(|f| (f, line_with(&f.text, &words)))
                .collect()
        }
    }
}

/// The row after the cursor's, or before it, that the search matches, in
/// the board's order, round to the start.
pub fn next_match(b: &Board, found: &[Found], search: Search, query: &str, at: Option<&Pick>, forward: bool) -> Option<Pick> {
    let hits: Vec<Pick> = matching(found, search, query)
        .into_iter()
        .filter_map(|(f, _)| match &f.hit {
            Hit::Row(p) => Some(p.clone()),
            Hit::Act(_) => None,
        })
        .collect();
    step(b, &hits, at, forward)
}

/// How well `q`'s letters come in order in `name`: more for letters in a
/// row and at the start of a word; None when they don't all come.
fn fuzzy(q: &str, name: &str) -> Option<i32> {
    let chars: Vec<char> = name.chars().collect();
    let (mut score, mut from, mut last) = (0, 0, None);
    for c in q.chars().filter(|c| !c.is_whitespace()) {
        let i = (from..chars.len()).find(|&i| chars[i] == c)?;
        score += 1;
        if i > 0 && last == Some(i - 1) {
            score += 5;
        }
        if i == 0 || !chars[i - 1].is_alphanumeric() {
            score += 8;
        }
        (last, from) = (Some(i), i + 1);
    }
    Some(score)
}

/// The line of `text` with the most of `words` on it, the first such, from
/// a little before the first of them.
fn line_with(text: &str, words: &[&str]) -> String {
    let on = |l: &str| words.iter().filter(|w| l.to_lowercase().contains(**w)).count();
    let line = text.lines().rev().max_by_key(|l| on(l)).unwrap_or_default().trim();
    let low = line.to_lowercase();
    let at = words.iter().filter_map(|w| low.find(w)).min().unwrap_or(0);
    let start = line.char_indices().map(|(i, _)| i).take_while(|&i| i + 30 <= at).last().unwrap_or(0);
    if start == 0 {
        line.to_string()
    } else {
        format!("…{}", &line[start..])
    }
}

/// `text` in no more than `w` columns, cut with … where it runs over.
fn cut(text: &str, w: usize) -> String {
    let mut parts = wrap(text, w.saturating_sub(1)).into_iter();
    let first = parts.next().unwrap_or_default();
    if parts.next().is_some() {
        format!("{first}…")
    } else {
        first
    }
}

/// The menu space opens, in the panel's place: what has been typed, then
/// each key that can follow it and what it does or holds.
fn menu(s: &Screen, v: &View, typed: &str, right: usize) -> Vec<Line<'static>> {
    let mut out = vec![rule(right)];
    let mut o = Out::default();
    o.put("  ", Style::new());
    o.put(&keys::shown(typed), fg(AMBER));
    out.push(o.line());
    // A group opens more, as nvim's which-key shows it: +name, in its own colour.
    let steps: Vec<Span<'static>> = keys::next(typed, &v.places(s.snap, s.board))
        .into_iter()
        .flat_map(|(step, word, group)| {
            let word = if group { Span::styled(format!(" +{word}"), fg(TEAL)) } else { Span::styled(format!(" {word}"), fg(TEXT)) };
            [Span::styled(step, fg(AMBER)), word, Span::raw("   ")]
        })
        .collect();
    out.push(indent(Line::from(steps)));
    out
}

/// The keys that work on the cursor's row, then those that work anywhere:
/// each once, and each meaning one thing, as only one row's keys show.
fn help(at: &[Place]) -> Vec<Line<'static>> {
    let here: Vec<Place> = at.iter().copied().filter(|p| *p != Place::Board).collect();
    let line = |k: &keys::Key| {
        let mut o = Out::default();
        o.put("   ", Style::new());
        o.put(&keys::shown(k.key), fg(TEXT));
        o.pad_to(HELP_COL);
        o.put(k.help, fg(DIM));
        o.line()
    };
    let mut out = vec![];
    for (heading, keys) in [("on this row", keys::help(&here).collect::<Vec<_>>()), ("anywhere", keys::help(&[Place::Board]).collect())] {
        if keys.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(Line::default());
        }
        out.push(Line::from(Span::styled(format!("  {heading}"), fg(DIM))));
        out.extend(keys.into_iter().map(line));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Status;
    use crate::keys::Act;
    use crate::model::{board, fixture};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn frame(w: u16, h: u16, step: impl Fn(&Board, &mut View)) -> String {
        frame_of((fixture::snapshot(), vec![], fixture::sessions()), &HashMap::new(), w, h, step)
    }

    fn frame_of(
        (snap, tickets, sessions): (Snapshot, Vec<Ticket>, Vec<crate::claude::Session>),
        landing: &HashMap<u64, Said>,
        w: u16,
        h: u16,
        step: impl Fn(&Board, &mut View),
    ) -> String {
        let rules = fixture::rules();
        let b = board(&snap, &rules, &HashMap::new(), &sessions, &[], &tickets, &[], fixture::NOW, &model::Seen::default());
        let mut briefs = Briefs::default();
        for (w, _) in briefs.due(&b, &sessions) {
            briefs.heard(&w, "Line numbers show from 4f1c2d9; it waits on you to say whether the backfill (AP-5) goes in the same MR.".into());
        }
        let mut v = View::default();
        v.top(&b);
        step(&b, &mut v);
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        let doing = HashMap::from([(102, Doing::word("rebasing"))]);
        let s = Screen {
            snap: &snap,
            board: &b,
            rules: &rules,
            project: "team/app",
            stamp: "as of 13:44",
            offline: &[],
            waking: false,
            error: None,
            note: None,
            doing: &doing,
            landing,
            people: &[],
            tickets: &tickets,
            briefs: &briefs,
            now: fixture::NOW,
            playing: None,
            hills: &Hills::default(),
            new_claude: None,
        };
        t.draw(|f| draw(f, &s, &mut v)).unwrap();
        crate::ui::text(&t)
    }

    #[test]
    fn an_agent_in_rex_takes_the_cursor_and_cx_stops_it_on_a_turn_else_ends_it() {
        let snap = fixture::snapshot();
        let agent = |address: &str, name: &str, status: Status, at: i64| Agent {
            address: address.into(),
            name: name.into(),
            status,
            said: String::new(),
            at: fixture::NOW - at,
            pid: None,
            branch: String::new(),
            on: String::new(),
            shared: false,
            trouble: String::new(),
            titled: false,
        };
        let agents = [agent("crew/t3s", "ap-1000", Status::Working, 60), agent("crew/t9", "ap-969", Status::Stopped, 120)];
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &[], &agents, &[], &[], fixture::NOW, &model::Seen::default());
        // The fold of MRs not sent is the last row, under the agents in Rex.
        let mut v = View::default();
        v.bottom(&b);
        v.step(&b, -1);
        assert_eq!(v.at, Some(Pick::Terminal("crew/t9".into())));
        assert_eq!(keys::act("i", &v.places(&snap, &b)), Some(Act::Attach));
        assert_ne!(keys::act("enter", &v.places(&snap, &b)), Some(Act::Attach), "i is the one way to attach");
        assert_eq!(keys::act("<leader>cx", &v.places(&snap, &b)), Some(Act::End), "on no turn, it is ended instead of stopped");
        v.step(&b, -1);
        assert_eq!(v.at, Some(Pick::Terminal("crew/t3s".into())));
        assert_eq!(keys::act("<leader>cx", &v.places(&snap, &b)), Some(Act::Stop));
    }

    #[test]
    fn the_finder_finds_rows_by_name_fuzzily_and_by_words_anywhere_transcripts_too() {
        let (snap, tickets, sessions) = fixture::swarm();
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[], &tickets, &[], fixture::NOW, &model::Seen::default());
        let found = findable(&b, &snap, &tickets, &sessions);
        let by_name = matching(&found, Search::Name, "recerr");
        assert!(by_name[0].0.name.starts_with("Recover from errors in the parser"), "{:?}", by_name.iter().map(|(f, _)| &f.name).collect::<Vec<_>>());
        let by_words = matching(&found, Search::Words, "reads WINDOW");
        assert_eq!(by_words.len(), 1, "every word, any case, in its ticket's comment");
        assert_eq!((&by_words[0].0.hit, by_words[0].1.contains("reads by window")), (&Hit::Row(Pick::Mr(302)), true));
        let said = matching(&found, Search::Words, "src/recover.rs");
        assert!(said.iter().any(|(f, _)| f.kind == "claude"), "a Claude by what its agent did");
        assert_eq!(next_match(&b, &found, Search::Words, "reads window", None, true), Some(Pick::Mr(302)), "n goes to it");
        let mine = [Place::Board, Place::Mr, Place::Mine];
        let palette = actions(&mine);
        let merge = matching(&palette, Search::Name, "merge");
        assert_eq!(merge[0].0.hit, Hit::Act(Act::Merge), "␣␣ merge does what ␣mm does");
    }

    #[test]
    fn brackets_jump_from_section_to_section() {
        let (snap, tickets, sessions) = fixture::swarm();
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[], &tickets, &[], fixture::NOW, &model::Seen::default());
        let mut v = View::default();
        v.top(&b);
        let first = v.at.clone();
        v.section(&b, true);
        assert_eq!(v.at, Some(Pick::Project("Parser migration".into())), "] lands on the project's name");
        v.section(&b, false);
        assert_eq!(v.at, first, "[ goes back");
    }

    #[test]
    fn a_projects_name_says_the_key_that_starts_its_lead() {
        let item = Item::Label { name: "Lookup tables".into(), lead: None, unread: 0 };
        assert_eq!(new_claude_line(Some(&item), "on crew").as_deref(), Some("␣cc starts its lead, on crew"));
    }

    #[test]
    fn a_projects_name_counts_its_unread_claudes() {
        let (snap, tickets, sessions) = fixture::swarm();
        let label = |seen: &model::Seen| {
            let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[], &tickets, &[], fixture::NOW, seen);
            let row = b.tree.iter().find(|r| matches!(&r.item, Item::Label { name, .. } if name == "Parser migration")).cloned();
            row.and_then(|r| label_word(&r.item)).map(|(word, _)| word)
        };
        assert_eq!(label(&model::Seen::default()), None, "all read");
        let since_ever = model::Seen { since: 0, at: HashMap::new() };
        assert_eq!(label(&since_ever).as_deref(), Some("unread · 1"), "its idle agent moved since you looked");
        // Folded, its name still says so.
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[], &tickets, &[], fixture::NOW, &since_ever);
        let row = b.tree.iter().find(|r| matches!(&r.item, Item::Label { name, .. } if name == "Parser migration")).unwrap();
        let line: String = folded(&b, row, "Parser migration", false).spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(line.contains("▸ Parser migration") && line.contains("unread · 1"), "{line}");
    }

    #[test]
    fn a_projects_lead_is_on_its_name_and_i_attaches_to_it() {
        let (snap, tickets, sessions) = fixture::swarm();
        let plan = crate::swarm::Swarm {
            project: "P-AP-1".into(),
            url: "https://linear.example/project/parser-migration".into(),
            ..Default::default()
        };
        let lead = Agent {
            address: "crew/t1".into(),
            name: "lead-p-ap-1".into(),
            status: Status::Working,
            said: String::new(),
            at: fixture::NOW,
            pid: None,
            branch: "main".into(),
            on: String::new(),
            shared: false,
            trouble: String::new(),
            titled: false,
        };
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[lead], &tickets, &[plan], fixture::NOW, &model::Seen::default());
        let at = Pick::Project("Parser migration".into());
        let v = View { at: Some(at.clone()), ..View::default() };
        assert!(v.picks(&b).contains(&at), "an open project's name takes the cursor while its lead runs");
        assert_eq!(keys::act("i", &v.places(&snap, &b)), Some(Act::Attach));
    }

    #[test]
    fn a_row_claude_works_on_in_a_rex_terminal_shows_it_with_i() {
        let (snap, tickets, mut sessions) = fixture::swarm();
        // The swarm's lead runs in Rex tab here, and its agent ap-2 is at
        // work on !302.
        sessions[0].pid = Some(4242);
        let lead = Agent {
            address: "t9".into(),
            name: "lead".into(),
            status: Status::Stopped,
            said: String::new(),
            at: fixture::NOW,
            pid: Some(4242),
            branch: String::new(),
            on: String::new(),
            shared: false,
            trouble: String::new(),
            titled: false,
        };
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[lead], &tickets, &[], fixture::NOW, &model::Seen::default());
        let v = View { at: Some(Pick::Mr(302)), ..View::default() };
        assert_eq!(keys::act("i", &v.places(&snap, &b)), Some(Act::Attach));
        let Some(Item::Mr { agent: Some(w), .. }) = v.item(&b) else { panic!("ap-2 is at work on !302") };
        assert_eq!(w.terminal.as_deref(), Some("t9"));
        let v = View { at: Some(Pick::Mr(301)), ..View::default() };
        assert_eq!(keys::act("i", &v.places(&snap, &b)), None, "nobody is at work on it");
    }

    #[test]
    fn a_merged_row_of_yours_takes_only_the_keys_that_read_it_and_cc() {
        let mut snap = fixture::snapshot();
        snap.mrs.iter_mut().find(|m| m.iid == 105).unwrap().reach = Some(crate::model::Reach::Deploying);
        let v = View {
            at: Some(Pick::Mr(105)),
            ..View::default()
        };
        let at = v.places(&snap, &Board::default());
        assert_eq!(at, [Place::Board, Place::Mr, Place::MyMerged]);
        assert_eq!(keys::act("<leader>mc", &at), Some(Act::Cc));
        assert_eq!(keys::act("<leader>mm", &at), None);
    }

    #[test]
    fn a_row_is_news_once_what_it_says_is_yours_to_do() {
        let none = HashMap::new();
        let of = |snap: &Snapshot, doing: &HashMap<u64, Doing>| {
            let b = board(snap, &fixture::rules(), &HashMap::new(), &fixture::sessions(), &[], &[], &[], fixture::NOW, &model::Seen::default());
            waits(snap, &b, doing, &HashMap::new())
        };
        let said = |w: &BTreeMap<String, String>, row: &str| w.get(row).cloned();
        let snap = fixture::snapshot();
        let was = of(&snap, &none);
        // A pipeline still running waits on nobody; broken, on you.
        assert_eq!(said(&was, "warm-cache !107"), None);
        let mut broke = snap.clone();
        broke.mrs.iter_mut().find(|m| m.iid == 107).unwrap().pipeline = "failed".into();
        assert_eq!(said(&of(&broke, &none), "warm-cache !107"), Some("pipeline broke".into()));
        // While it merges it is no news, and none again if GitLab is slow
        // to show it merged, nor is a rebase parked for your y.
        assert_eq!(said(&was, "retry-budget !105"), Some("merge it".into()));
        let merging = HashMap::from([(105, Doing::word("merging"))]);
        assert_eq!(of(&snap, &merging), was);
        let parked = HashMap::from([(105, Doing { word: REBASE_READY.into(), detail: String::new(), on_you: true })]);
        assert_eq!(said(&of(&snap, &parked), "retry-budget !105"), None);
        // Claude, once it has stopped, unless Rex has it and tells of it itself.
        assert_eq!(said(&was, "Why the parser's error paths read better apart"), Some("idle".into()));
        let in_rex = |snap: &Snapshot| {
            let agents = [Agent { address: "block:1".into(), name: "warm-cache".into(), status: Status::Stopped, said: String::new(), at: fixture::NOW, pid: None, branch: "warm-cache".into(), on: String::new(), shared: false, trouble: String::new(), titled: false }];
            let b = board(snap, &fixture::rules(), &HashMap::new(), &fixture::sessions(), &agents, &[], &[], fixture::NOW, &model::Seen::default());
            waits(snap, &b, &none, &HashMap::new())
        };
        assert!(!in_rex(&snap).contains_key("warm-cache"), "{:?}", in_rex(&snap));
    }

    #[test]
    fn board_at_80x24() {
        insta::assert_snapshot!(frame(80, 24, |_, _| {}));
    }

    #[test]
    fn board_at_80x24_scrolled_to_the_open_fold() {
        insta::assert_snapshot!(frame(80, 24, |b, v| {
            v.bottom(b);
            v.fold_open = true;
            v.bottom(b);
        }));
    }

    #[test]
    fn a_rebase_asks_in_a_box_over_the_board() {
        use crate::rebase::{Rebased, Said};
        insta::assert_snapshot!(frame(100, 30, |_, v| {
            v.mode = Mode::Rebase {
                iid: 102,
                ready: Rebased {
                    layers: vec![],
                    said: [
                        (false, "!102  Change 102"),
                        (true, "2 commits onto main, 5 new there"),
                        (true, "Claude settled abc1234 in parser.ts: kept main's new error type and raised the parser's errors as it"),
                        (false, "it is pushed with a new pipeline; your branch here follows"),
                    ]
                    .map(|(detail, text)| Said { detail, text: text.into() })
                    .into(),
                    question: "rebase it?".into(),
                    left_out: None,
                    settled: 0,
                    changed: vec![],
                },
            }
        }));
    }

    #[test]
    fn claude_says_why_a_landing_can_go_where_you_say_merge_not_on_the_board() {
        let snap = fixture::snapshot();
        let mr = snap.mr(105).unwrap().clone();
        let why = "It only reads the column !104 adds once it is there.";
        let landing = HashMap::from([(105, Said { names: "!104, !105".into(), word: None, ready: true, why: Some(why.into()), itself: false })]);
        let board = frame_of((snap.clone(), vec![], vec![]), &landing, 100, 30, |_, v| v.at = Some(Pick::Mr(105)));
        assert!(!board.contains("only reads"), "the panel leaves it out:\n{board}");
        insta::assert_snapshot!(frame_of((snap, vec![], vec![]), &landing, 100, 30, |_, v| {
            v.at = Some(Pick::Mr(105));
            v.mode = Mode::Confirm { iid: 105, plan: model::plan(Act::Merge, &mr).unwrap() };
        }));
    }

    #[test]
    fn the_names_you_type_are_asked_in_a_box_not_the_footer() {
        insta::assert_snapshot!(frame(80, 24, |_, v| {
            v.mode = Mode::Typing(Typing {
                iid: 102,
                text: "kim@team.example al".into(),
                cycling: None,
                sets: Sets::Cc { description: String::new() },
            })
        }));
    }

    #[test]
    fn your_change_left_in_the_review_is_asked_about_naming_what_an_amend_rewrites() {
        insta::assert_snapshot!(frame(80, 24, |_, v| {
            v.mode = Mode::Unpushed(Left {
                iid: 102,
                branch: "sam/sum".into(),
                change: Change { on: "1a2b3c4d5e".into(), subject: "Sum with reduce".into(), files: vec!["src/sum.ts".into(), "src/total.ts".into()] },
                why: Some("GitLab's sam/sum had moved on to 9f8e7d6 \"theirs\", so nothing was pushed; your change is on it now, for you to look at before it goes".into()),
            })
        }));
    }

    #[test]
    fn board_at_160x48_on_a_wrapped_branch() {
        insta::assert_snapshot!(frame(160, 48, |b, v| v.step(b, 5)));
    }

    #[test]
    fn a_swarm_on_the_board_with_its_agent_and_ticket_in_the_panel() {
        insta::assert_snapshot!(frame_of(fixture::swarm(), &HashMap::new(), 110, 44, |b, v| {
            while v.at != Some(Pick::Mr(302)) {
                v.step(b, 1);
            }
        }));
    }

    #[test]
    fn an_agent_that_stopped_says_where_it_stands_in_haikus_words() {
        insta::assert_snapshot!(frame_of(fixture::swarm(), &HashMap::new(), 110, 44, |_, v| {
            v.at = Some(Pick::Ticket("AP-4".into()));
        }));
    }

    #[test]
    fn a_ticket_with_no_mr_yet_is_read_on_the_web_and_its_agent_with_t() {
        let (snap, tickets, sessions) = fixture::swarm();
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[], &tickets, &[], fixture::NOW, &model::Seen::default());
        let v = View { at: Some(Pick::Ticket("AP-4".into())), ..View::default() };
        let at = v.places(&snap, &b);
        assert_eq!(at, [Place::Board, Place::Ticket, Place::Agent, Place::InProject, Place::Resting], "its agent is between turns");
        assert_eq!(keys::act("<leader>lo", &at), Some(Act::Web), "a ticket opens in Linear under space l");
        assert_eq!(keys::act("<leader>ct", &at), Some(Act::Agent));
        assert_eq!(keys::act("<leader>mm", &at), None, "nothing to merge yet");
        let v = View { at: Some(Pick::Mr(302)), ..View::default() };
        assert_eq!(keys::act("<leader>lo", &v.places(&snap, &b)), Some(Act::Ticket), "an MR for a ticket opens it under space l");
    }

    #[test]
    fn z_on_any_row_of_a_project_folds_it_to_its_name_and_z_there_opens_it() {
        let (snap, tickets, sessions) = fixture::swarm();
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &sessions, &[], &tickets, &[], fixture::NOW, &model::Seen::default());
        let name = Pick::Project("Parser migration".into());
        let mut v = View { at: Some(Pick::Ticket("AP-6".into())), ..View::default() };
        assert!(v.picks(&b).contains(&name), "an open project's name takes a stop, where ␣cc starts its lead");
        assert_eq!(keys::act("z", &v.places(&snap, &b)), Some(Act::FoldProject));
        v.fold(&b);
        assert_eq!(v.at, Some(name.clone()));
        let picks = v.picks(&b);
        assert!(!picks.iter().any(|p| matches!(p, Pick::Mr(301 | 302)) || matches!(p, Pick::Ticket(t) if t.starts_with("AP-"))), "{picks:?}");
        assert_eq!(keys::act("z", &v.places(&snap, &b)), Some(Act::UnfoldProject));
        v.unfold(&b);
        assert_eq!(v.at, Some(Pick::Mr(301)), "the cursor lands on its first row");
        assert!(v.picks(&b).contains(&Pick::Ticket("AP-6".into())));
    }

    #[test]
    fn a_folded_project_on_the_board() {
        insta::assert_snapshot!(frame_of(fixture::swarm(), &HashMap::new(), 110, 44, |b, v| {
            v.at = Some(Pick::Mr(302));
            v.fold(b);
        }));
    }

    #[test]
    fn a_tiny_terminal_still_draws() {
        for (w, h) in [(1, 1), (12, 4), (30, 8)] {
            frame(w, h, |b, v| v.step(b, 5));
        }
    }

    #[test]
    fn the_cursor_stays_on_its_row_when_the_board_changes() {
        let snap = fixture::snapshot();
        let b = board(&snap, &fixture::rules(), &HashMap::new(), &[], &[], &[], &[], fixture::NOW, &model::Seen::default());
        let mut v = View::default();
        v.top(&b);
        v.step(&b, 3);
        assert_eq!(v.at, Some(Pick::Mr(104)));
        let mut less = snap.clone();
        less.mrs.retain(|m| m.iid != 101 && m.iid != 104);
        let b2 = board(&less, &fixture::rules(), &HashMap::new(), &[], &[], &[], &[], fixture::NOW, &model::Seen::default());
        v.settle(&b2);
        assert_eq!(
            v.at,
            Some(Pick::Mr(106)),
            "104 went, so the cursor lands on what took its place"
        );
        v.step(&b2, -1);
        v.settle(&b);
        assert_eq!(v.at, Some(Pick::Mr(105)));
    }
}

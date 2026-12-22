//! ot: your GitLab merge requests as a board you can trust to be current,
//! and a review of one, by the symbols it changed, in nvim.
//!
//! The UI thread only draws and answers keys. GitLab and git run on other
//! threads, and everything comes back to the UI as a message, so no key
//! ever waits on either.
mod ask;
mod brief;
mod cache;
mod claude;
mod clipboard;
mod config;
mod float;
mod git;
mod gitlab;
mod terminal;
mod judge;
mod keys;
mod land;
mod linear;
mod model;
mod music;
mod nvim;
mod rebase;
mod review;
mod slack;
mod swarm;
mod tabname;
mod tour;
mod ui;
mod worktree;
mod write;

use config::Config;
use gitlab::Shared;
use keys::Act;
use model::{bang, Board, Mr, Snapshot};
use ratatui::crossterm::event::{self, DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange, Event, KeyEventKind};
use ratatui::crossterm::execute;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui::board::{self as boardui, Doing, Left, Mode, Pick, Sets, Typing};
use ui::music as musicui;
use ui::session as sessionui;
use write::Writer;

/// How often the board asks GitLab while it is open.
const EVERY: Duration = Duration::from_secs(30);

/// How often instead for SOON_FOR after a write of ot's own, while GitLab
/// is still taking it in (a merge, a pipeline starting) on the row you are
/// watching. A refresh is about four requests, so this is some 50 a minute
/// of the 2,000 GitLab allows.
const SOON: Duration = Duration::from_secs(5);
const SOON_FOR: Duration = Duration::from_secs(60);

/// What a row says while Claude reads it for its landing.
const READING: &str = "Claude reading";

enum Msg {
    Term(Event),
    Fetched(Result<Snapshot, String>),
    /// The board's MRs again with what fill() asked after it went up.
    Filled(Result<Vec<model::Mr>, String>),
    /// Claude's sessions on this repo, whenever one of them changes.
    Claude(Vec<claude::Session>),
    /// The Claude Code agents in Rex, whenever one of them changes, and the
    /// swarm plans, which are written before their agents start.
    /// the agents in Rex, the machines it can't reach, and the swarms' plans.
    Terminals(Vec<terminal::Agent>, Vec<String>, Vec<swarm::Swarm>),
    /// What cliamp plays and its bands, FPS times a second while it plays.
    Music(music::Frame),
    /// What a search for `query` found.
    Found {
        query: String,
        hits: Result<Vec<music::Hit>, String>,
    },
    /// A pick at `url` played, or why not.
    Played {
        url: String,
        result: Result<(), String>,
    },
    /// A plan's writes to an MR are done, or failed.
    Wrote {
        iid: u64,
        doing: &'static str,
        result: Result<(), String>,
    },
    /// What a rebase being prepared is at: a word for the row, the whole
    /// of it for the panel.
    Step {
        iid: u64,
        word: &'static str,
        detail: String,
    },
    /// A rebase is prepared, to ask about, or could not be.
    Rebased {
        iid: u64,
        result: Result<rebase::Rebased, String>,
    },
    /// A rebase is pushed, with the branches it had to leave alone; or
    /// GitLab took none of it. `past` is its bottom layer and the merged MR
    /// whose commits that left out, if any (Rebased::past).
    Pushed {
        iid: u64,
        past: Option<(u64, u64)>,
        result: Result<Vec<String>, String>,
    },
    /// What Claude said of the landing's MRs it was reading, `read`, or why
    /// it couldn't say.
    Judged {
        read: Vec<u64>,
        result: Result<Vec<land::Verdict>, String>,
    },
    /// An MR's description, read for c, or why it couldn't be.
    Described {
        iid: u64,
        result: Result<String, String>,
    },
    /// How something asked of one of Rex's agents went, for the note.
    Asked(String),
    /// How Claude's telling of the tour of `mark` (tour::mark) went, for
    /// the note: its row says so.
    Told { mark: String, how: String },
    /// Haiku's line on where an agent that stopped stands, or why not.
    Brief {
        worker: model::Worker,
        result: Result<String, String>,
    },
    /// Everyone in your Slack, by email, or why not.
    Slack(Result<Vec<String>, String>),
    /// Everyone in the GitLab project, by username, or why not.
    Members(Result<Vec<String>, String>),
    /// Crew started in the background (Mode::Revive), or why it didn't.
    Woke(Result<(), String>),
    /// Your tickets, as Linear gave them after GitLab's answer, or why not.
    Tickets(Result<Vec<model::Ticket>, String>),
    /// The review checkout, looked at once nothing else was at it: how
    /// `went` went, a push or putting aside for an MR, if one ran; the
    /// change of yours it holds now, and the MR of yours it is on.
    Checkout {
        went: Option<(u64, Result<String, String>)>,
        change: Option<worktree::Change>,
        owner: Option<(u64, String)>,
    },
}

/// Something done in the review checkout, given where it is, with a line
/// on how it went.
type Work = Box<dyn FnOnce(&Path) -> Result<String, String> + Send>;

/// What the terminal shows: the board, one of Claude's sessions or the
/// agent of one named `agent`, or the music.
enum Shown {
    Board,
    Session {
        id: String,
        agent: Option<String>,
        view: sessionui::View,
    },
    Music(musicui::View),
}

/// What a key asks of the loop, beyond changing the app.
enum Next {
    Stay,
    Quit,
    /// The terminal to nvim, for a review, until it quits.
    Review(nvim::Open),
    /// The terminal to your nvim or shell in the review checkout at an
    /// MR's head (nvim::at_head), until it exits.
    InCheckout(Mr, Tool),
    /// One of Rex's agents, shown in its tab.
    Attach(terminal::Agent),
    /// The terminal to starting the swarm's VM, which brings back the
    /// Claudes it ran; then the act again.
    Wake(Act),
}

/// What runs in the review checkout for Next::InCheckout.
#[derive(Clone, Copy)]
enum Tool {
    Nvim,
    Shell,
}

/// A pick cliamp is loading, until it answers for that url.
struct Load {
    url: String,
    title: String,
}

struct App {
    cfg: Config,
    gitlab: Shared,
    writer: Arc<dyn Writer>,
    server: nvim::Server,
    tx: Sender<Msg>,
    /// Each () asks the fetcher thread for a fresh snapshot.
    fetches: Sender<()>,
    /// When the board next asks GitLab on its own.
    next_fetch: Instant,
    /// A fetch is out.
    fetching: bool,
    /// A write landed while a fetch was already out: that fetch's answer
    /// may be from before it, so one more is asked for.
    fetch_again: bool,
    /// When ot last wrote to GitLab, after which it asks more often (SOON).
    wrote: Option<Instant>,
    snap: Snapshot,
    sessions: Vec<claude::Session>,
    agents: Vec<terminal::Agent>,
    /// The hosts Rex can't reach: the crew VM while it is stopped.
    unreached: Vec<String>,
    /// Crew was found down once this run and you were asked what to bring
    /// back, so it isn't asked again.
    revive_asked: bool,
    /// Crew is starting in the background.
    waking: bool,
    /// When you last looked at each Claude, which turns an idle one read.
    seen: model::Seen,
    playing: Option<music::Playing>,
    hills: ui::music::Hills,
    /// How wide the last draw was, which the bars are laid out for.
    width: usize,
    /// Seconds of seeking asked for and not sent yet, and when to send
    /// them: one seek, a moment after the last press, since each restarts
    /// the stream.
    seek: f64,
    seek_due: Option<Instant>,
    /// Where a seek is taking the track, from the press: the track it was
    /// on, the clock it should land on and when it was asked, shown until
    /// cliamp's clock gets there or a few seconds pass without it.
    sought: Option<(i64, f64, Instant)>,
    /// A pick on its way to cliamp, said on the music screen from the
    /// press until cliamp answers.
    loading: Option<Load>,
    board: Board,
    view: boardui::View,
    shown: Shown,
    error: Option<String>,
    note: Option<String>,
    /// What is being done to an MR, said on its row until GitLab's next
    /// answer shows how it came out.
    doing: HashMap<u64, Doing>,
    /// Rebases ready to push, each waiting on its row for enter or b to
    /// ask about it.
    prepared: HashMap<u64, rebase::Rebased>,
    /// Those done, waiting for that answer.
    settling: HashSet<u64>,
    /// The stacks you asked to land (land.rs), kept between runs.
    landings: Vec<land::Landing>,
    /// Who each MR was stacked on (model::remember), kept between runs.
    was_on: HashMap<u64, u64>,
    /// What Claude has been asked to read this run, by the heads of the
    /// landing's MRs: once per version of a landing, so one it couldn't
    /// read waits for each deploy until a push or ot's next start.
    asked: HashSet<String>,
    /// The rebases ot has started on its own this run (due), by MR and its
    /// head then: once each, so one that fails or that you drop waits for a
    /// push to it, or b, not for the next refresh.
    tried: HashSet<(u64, String)>,
    /// The merges ot has sent on its own this run (land::Step::Merge), by
    /// MR and its head then: once each, so one GitLab refuses isn't sent
    /// again on every refresh.
    merges_sent: HashSet<(u64, String)>,
    /// Reviews opened so far, which keeps each open's files apart.
    reviews_opened: u64,
    /// Everyone in your Slack, by email, once it has answered.
    slack: Vec<String>,
    /// Everyone in the GitLab project, by username, once it has answered.
    members: Vec<String>,
    /// Your tickets, as Linear last said, kept between runs.
    tickets: Vec<model::Ticket>,
    swarms: Vec<swarm::Swarm>,
    /// What you last searched for, which n and N step through.
    last_find: Option<(boardui::Search, String)>,
    /// The Claude you last attached to, which ctrl+\ goes back to.
    last_attached: Option<terminal::Agent>,
    /// The Mac's clipboard image kept on a host, from when a Claude there is
    /// first shown until ot ends, as its tab outlives any one look at it.
    pasting: Option<clipboard::Mirror>,
    /// Haiku's line on each agent on the board that stopped.
    briefs: brief::Briefs,
    /// The tours (tour::mark) this ot asked for and is still telling: Claude
    /// takes its lock only once the change and its description are read.
    telling: HashSet<String>,
    /// What each row waited on you for when ot last looked (tell).
    told: BTreeMap<String, String>,
    /// What came to wait on you while ot was out of sight, until you look.
    unseen: Vec<String>,
    /// What ot last told Rex of itself.
    reported: terminal::Report,
    /// The terminal has focus, as far as it has said.
    focused: bool,
}

impl App {
    /// The board on what was cached, and the threads that keep it current:
    /// the fetcher, asked by refresh(), and the server nvim's review talks to.
    fn new(
        cfg: Config,
        snap: Snapshot,
        gitlab: Shared,
        writer: Arc<dyn Writer>,
    ) -> (App, Receiver<Msg>) {
        let (tx, rx) = mpsc::channel();
        let fetches = fetcher(cfg.clone(), gitlab.clone(), tx.clone());
        let landings = cache::landings(&cfg.project);
        let was_on = model::remember(&cache::stacked(&cfg.project), &snap);
        let tickets = cache::tickets(&cfg.project);
        let server = nvim::Server::new(writer.clone(), gitlab.clone());
        let mut app = App {
            cfg,
            gitlab,
            writer,
            server,
            tx,
            fetches,
            next_fetch: Instant::now(),
            fetching: false,
            fetch_again: false,
            wrote: None,
            snap,
            sessions: vec![],
            agents: vec![],
            unreached: vec![],
            revive_asked: false,
            waking: false,
            seen: model::Seen::default(),
            playing: None,
            hills: ui::music::Hills::default(),
            width: 80,
            seek: 0.0,
            seek_due: None,
            sought: None,
            loading: None,
            board: Board::default(),
            view: boardui::View::default(),
            shown: Shown::Board,
            error: None,
            note: None,
            doing: HashMap::new(),
            prepared: HashMap::new(),
            settling: HashSet::new(),
            landings,
            was_on,
            asked: HashSet::new(),
            tried: HashSet::new(),
            merges_sent: HashSet::new(),
            reviews_opened: 0,
            slack: vec![],
            members: vec![],
            tickets,
            swarms: vec![],
            last_find: None,
            last_attached: None,
            pasting: None,
            briefs: brief::Briefs::default(),
            telling: HashSet::new(),
            told: BTreeMap::new(),
            unseen: vec![],
            reported: terminal::Report::Quiet,
            focused: true,
        };
        app.view.shut = cache::folded(&app.cfg.project);
        app.seen = cache::seen(&app.cfg.project);
        // The first run's marks start now; kept, they keep starting then.
        let _ = cache::save_seen(&app.cfg.project, &app.seen);
        app.read_tours();
        app.rebuild();
        app.view.top(&app.board);
        (app, rx)
    }

    fn rebuild(&mut self) {
        self.board = model::board(
            &self.snap,
            &self.cfg.rules,
            &self.was_on,
            &self.sessions,
            &self.agents,
            &self.tickets,
            &self.swarms,
            jiff::Timestamp::now().as_second(),
            &self.seen,
        );
        self.view.settle(&self.board);
    }

    /// Haiku reads each agent on the board that has stopped, off the UI
    /// thread, for the panel's line on where its work stands. The loop
    /// asks before each frame, never rebuild(), so tests start no Claude.
    fn brief(&mut self) {
        let run = cache::brief_dir(&self.cfg.project);
        for (worker, log) in self.briefs.due(&self.board, &self.sessions) {
            let (tx, run) = (self.tx.clone(), run.clone());
            std::thread::spawn(move || {
                let result = brief::read(&worker.name, &log, &run);
                let _ = tx.send(Msg::Brief { worker, result });
            });
        }
    }

    /// Without Haiku's line, the panel says what the agent said, as before.
    fn on_brief(&mut self, w: model::Worker, result: Result<String, String>) {
        let said = result.unwrap_or_else(|e| {
            self.note = Some(format!("Haiku couldn't read {}: {e}", w.name));
            w.doing.clone()
        });
        self.briefs.heard(&w, said);
    }

    /// A notification for each row that has come to wait on you since the
    /// last look, unless you are looking at ot. The loop asks before each
    /// frame, never rebuild(), so tests notify nobody.
    fn tell(&mut self) {
        let landing = land::said(&self.landings, &self.snap, &self.cfg.rules);
        let now = boardui::waits(&self.snap, &self.board, &self.doing, &landing);
        let news: Vec<String> = now
            .iter()
            .filter(|(row, what)| self.told.get(*row) != Some(*what))
            .map(|(row, what)| format!("{row}: {what}"))
            .collect();
        self.told = now;
        if !self.focused {
            self.unseen.extend(news);
        }
    }

    /// Tells Rex what ot waits on you for since you last looked, else what
    /// it is doing; only when that changed.
    fn report(&mut self) {
        let now = if !self.unseen.is_empty() {
            terminal::Report::Waiting(self.unseen.clone())
        } else if self.doing.values().any(|d| !d.on_you) {
            let mut doing: Vec<(&u64, &Doing)> = self.doing.iter().filter(|(_, d)| !d.on_you).collect();
            doing.sort_by_key(|(iid, _)| **iid);
            terminal::Report::Working(doing.iter().map(|(iid, d)| format!("{} {}", d.word, bang(**iid))).collect())
        } else {
            terminal::Report::Quiet
        };
        if now != self.reported {
            terminal::report(&now);
            self.reported = now;
        }
    }

    /// The screen the next key goes to, as the key log names it, and the
    /// places whose keys work there (keys.rs); None while a question or an
    /// input has the keys.
    fn places(&self) -> Option<(&'static str, Vec<keys::Place>)> {
        match &self.shown {
            Shown::Music(view) => match view.search {
                musicui::Search::Typing(_) => None,
                musicui::Search::Hits { .. } => Some(("hits", vec![keys::Place::Hits])),
                _ => Some(("music", vec![keys::Place::Music])),
            },
            Shown::Session { .. } => Some(("session", vec![keys::Place::Transcript])),
            Shown::Board => matches!(self.view.mode, Mode::Board).then(|| ("board", self.view.places(&self.snap, &self.board))),
        }
    }

    /// How long until the board asks GitLab again on its own.
    fn every(&self) -> Duration {
        if self.wrote.is_some_and(|at| at.elapsed() < SOON_FOR) {
            SOON
        } else {
            EVERY
        }
    }

    /// A write to `iid` landed: its row says so until GitLab's next answer,
    /// asked for now and often for a while.
    fn written(&mut self, iid: u64) {
        self.wrote = Some(Instant::now());
        self.settling.insert(iid);
        self.fetch_again |= self.fetching;
        self.refresh();
    }

    /// Asks GitLab, unless a fetch is already out, and puts the next ask off.
    fn refresh(&mut self) {
        self.next_fetch = Instant::now() + self.every();
        if !self.fetching {
            self.fetching = self.fetches.send(()).is_ok();
        }
    }

    /// Where each MR's tour stands, as the tours on disk and v's marks say:
    /// after a refresh, a review, or Claude finishing one.
    fn read_tours(&mut self) {
        let (tours, viewed) = (cache::tour_dir(&self.cfg.project), cache::viewed(&self.cfg.project));
        for m in &mut self.snap.mrs {
            let asked = self.telling.contains(&tour::mark(m)).then_some(model::Toured::Telling);
            m.tour = tour::stand(&tours, m, &viewed).or(asked);
        }
    }

    /// fill()'s answer, onto the board's MRs still as it found them.
    fn on_filled(&mut self, answer: Result<Vec<model::Mr>, String>) {
        let filled = match answer {
            Ok(filled) => filled,
            Err(e) => return self.note = Some(format!("couldn't size MRs: {e}")),
        };
        for m in &mut self.snap.mrs {
            let Some(f) = filled.iter().find(|f| f.iid == m.iid && f.head == m.head && f.base == m.base) else {
                continue;
            };
            (m.adds, m.dels, m.files) = (f.adds, f.dels, f.files);
            if f.open_threads == m.open_threads {
                m.threads_waiting = f.threads_waiting;
            }
        }
        self.rebuild();
    }

    fn on_fetched(&mut self, answer: Result<Snapshot, String>) {
        self.fetching = false;
        self.next_fetch = Instant::now() + self.every();
        match answer {
            Ok(snap) => {
                self.snap = snap;
                self.error = None;
                let was_on = model::remember(&self.was_on, &self.snap);
                if was_on != self.was_on {
                    self.was_on = was_on;
                    if let Err(e) = cache::save_stacked(&self.cfg.project, &self.was_on) {
                        self.note = Some(e);
                    }
                }
                let again = std::mem::take(&mut self.fetch_again);
                if again {
                    self.refresh();
                } else {
                    for iid in self.settling.drain() {
                        self.doing.remove(&iid);
                    }
                }
                self.read_tours();
                self.rebuild();
                // Only on an answer from after every write landed.
                if !again {
                    self.land();
                }
            }
            Err(e) => self.error = Some(format!("{e}, trying again in {}s", self.every().as_secs())),
        }
    }

    /// Seeks `by` seconds, with whatever else is asked within 400ms.
    fn seek(&mut self, by: f64) {
        self.seek += by;
        self.seek_due = Some(Instant::now() + Duration::from_millis(400));
        if let Some(p) = &self.playing {
            let from = self.sought.map(|(_, at, _)| at).unwrap_or(p.position);
            self.sought = Some((p.index, (from + by).max(0.0), Instant::now()));
        }
    }

    /// The seek asked for, once its moment has come.
    fn send_seek(&mut self) {
        if self.seek_due.is_some_and(|due| Instant::now() >= due) {
            let by = std::mem::take(&mut self.seek);
            self.seek_due = None;
            if by != 0.0 {
                off_thread("cliamp", &["seek", &format!("{by}")], String::new());
            }
        }
    }

    /// A search came back: its hits to pick from, unless you have moved
    /// on, or why there are none.
    fn on_found(&mut self, query: &str, hits: Result<Vec<music::Hit>, String>) {
        let Shown::Music(view) = &mut self.shown else {
            return;
        };
        if !matches!(&view.search, musicui::Search::Searching(q) if q == query) {
            return;
        }
        match hits {
            Ok(hits) => view.search = musicui::Search::Hits { hits, at: 0 },
            Err(e) => {
                view.search = musicui::Search::Off;
                view.said = Some(e);
            }
        }
    }

    /// cliamp answered a pick: the wait for it is over, and the music
    /// screen says why when it was refused.
    fn on_played(&mut self, url: &str, result: Result<(), String>) {
        if self.loading.as_ref().is_some_and(|l| l.url == url) {
            self.loading = None;
        }
        if let (Shown::Music(view), Err(e)) = (&mut self.shown, result) {
            view.said = Some(e);
        }
    }

    /// A frame of music: the bars move on by the time since the last.
    fn on_music(&mut self, frame: music::Frame) {
        self.playing = frame.playing;
        // The seek has landed, the track moved on without it, or cliamp
        // had its say (a seek past the end lands nowhere near).
        if let (Some((index, at, asked)), Some(p)) = (self.sought, &self.playing) {
            if p.index != index
                || (p.position - at).abs() < 2.0
                || asked.elapsed() > Duration::from_secs(5)
            {
                self.sought = None;
            }
        }
        self.hills.tick(&frame.bands, self.width);
    }

    /// Claude's sessions changed. One being read that went off the board
    /// (quiet too long) takes the screen back to the board.
    fn on_sessions(&mut self, sessions: Vec<claude::Session>) {
        self.sessions = sessions;
        if let Shown::Session { id, .. } = &self.shown {
            if !self.sessions.iter().any(|s| s.id == *id) {
                self.shown = Shown::Board;
            }
        }
        self.rebuild();
    }

    /// Linear answered. Without an answer the board keeps the tickets it
    /// had, so a hiccup doesn't empty a project.
    fn on_tickets(&mut self, answer: Result<Vec<model::Ticket>, String>) {
        match answer {
            Ok(tickets) if tickets != self.tickets => {
                self.tickets = tickets;
                if let Err(e) = cache::save_tickets(&self.cfg.project, &self.tickets) {
                    self.note = Some(e);
                }
                self.rebuild();
            }
            Ok(_) => {}
            Err(e) => self.note = Some(e),
        }
    }

    fn on_wrote(&mut self, iid: u64, doing: &'static str, result: Result<(), String>) {
        match result {
            Ok(()) => self.written(iid),
            Err(e) => {
                self.doing.remove(&iid);
                self.note = Some(format!("{doing} {} failed: {e}", bang(iid)));
            }
        }
    }

    /// On GitLab's fresh answer, ot readies each rebase that is due, once,
    /// unless its MR already has one under way or waiting on you, and each
    /// landing ends once it is done or can't go on. Its merges wait for you
    /// (ask), but for one Claude said can go out with the one below, which
    /// ot sends itself, once.
    fn land(&mut self) {
        let unread: Vec<Vec<model::Mr>> = self.landings.iter().filter_map(|l| l.to_read(&self.snap)).collect();
        for layers in unread {
            let heads: Vec<&str> = layers.iter().map(|m| m.head.as_str()).collect();
            if self.asked.insert(heads.join(" ")) {
                self.judge(layers);
            }
        }
        for iid in self.due() {
            let head = self.snap.mr(iid).map(|m| m.head.clone()).unwrap_or_default();
            if !self.doing.contains_key(&iid) && self.tried.insert((iid, head)) {
                self.rebase(iid);
            }
        }
        let steps: Vec<land::Step> = self
            .landings
            .iter()
            .map(|l| l.next(&self.snap, &self.cfg.rules))
            .collect();
        let mut ended = vec![];
        for (i, step) in steps.into_iter().enumerate() {
            match step {
                land::Step::Done => ended.push((i, None)),
                land::Step::Stop(why) => ended.push((i, Some(why))),
                land::Step::Merge(iid) => {
                    let plan = self.snap.mr(iid).and_then(|m| Some((m.head.clone(), model::plan(Act::Merge, m)?)));
                    if let Some((head, plan)) = plan {
                        if !self.doing.contains_key(&iid) && self.merges_sent.insert((iid, head)) {
                            carry_out(self, iid, plan);
                        }
                    }
                }
                _ => {}
            }
        }
        for (i, why) in ended.into_iter().rev() {
            let l = self.unland(i);
            self.note = Some(match why {
                None => format!("landed {}", l.names()),
                Some(why) => format!("stopped landing {}: {why}", l.names()),
            });
        }
    }

    /// Claude reads a landing's MRs, off the UI thread, for which can go
    /// out in the same deploy as the one below.
    fn judge(&mut self, layers: Vec<model::Mr>) {
        let Some(top) = layers.last().map(|m| m.iid) else {
            return;
        };
        // Each it reads says so, unless something else is under way there.
        let mut read = vec![];
        for pair in layers.windows(2).filter(|p| p[1].reach.is_none()) {
            let (b, m) = (pair[0].iid, pair[1].iid);
            read.push(m);
            self.doing.entry(m).or_insert(Doing {
                word: READING.into(),
                detail: format!("Claude is reading whether {} can go out in the same deploy as {}", bang(m), bang(b)),
                on_you: false,
            });
        }
        let (gitlab, tx) = (self.gitlab.clone(), self.tx.clone());
        let (project, main) = (self.cfg.project.clone(), self.snap.default_branch.clone());
        let run = cache::land_dir(&project).join(top.to_string());
        std::thread::spawn(move || {
            let result = gitlab
                .get()
                .and_then(|g| judge::together(Path::new("."), &g, &project, &main, &layers, &run));
            let _ = tx.send(Msg::Judged { read, result });
        });
    }

    /// Kept with its landing. Without it, each waits for the one below
    /// to be live, as a landing does anyway.
    fn on_judged(&mut self, read: Vec<u64>, result: Result<Vec<land::Verdict>, String>) {
        for i in &read {
            if self.doing.get(i).is_some_and(|d| d.word == READING) {
                self.doing.remove(i);
            }
        }
        let names: Vec<String> = read.iter().map(|&i| bang(i)).collect();
        match (result, read.first().and_then(|&i| self.landing_of(i))) {
            (Ok(verdicts), Some(i)) => {
                self.landings[i].judged(&self.snap, verdicts);
                self.keep_landings();
            }
            (Ok(_), None) => {}
            (Err(e), _) => {
                self.note = Some(format!("Claude couldn't read {}, so each waits for the one below to be live: {e}", names.join(", ")))
            }
        }
    }

    /// The landing `iid` is in, by its place.
    fn landing_of(&self, iid: u64) -> Option<usize> {
        self.landings.iter().position(|l| l.iids.contains(&iid))
    }

    /// The landing whose next step is to rebase `iid`, which can't go on
    /// past a rebase of it that failed or that you dropped.
    fn rebasing(&self, iid: u64) -> Option<usize> {
        let step = land::Step::Rebase(iid);
        self.landings.iter().position(|l| l.next(&self.snap, &self.cfg.rules) == step)
    }

    /// The landing at `i`, no longer landed.
    fn unland(&mut self, i: usize) -> land::Landing {
        let l = self.landings.remove(i);
        self.keep_landings();
        l
    }

    /// The rebases ot does without being asked: what a landing's next step
    /// is to rebase, then each MR of yours still with the commits of a
    /// merged one it sat on (Mr::carries), however that merged.
    fn due(&self) -> Vec<u64> {
        let mut all = vec![];
        for l in &self.landings {
            if let land::Step::Rebase(iid) = l.next(&self.snap, &self.cfg.rules) {
                all.push(iid);
            }
        }
        for m in self.snap.mrs.iter().filter(|m| m.reach.is_none() && m.carries.is_some()) {
            if !all.contains(&m.iid) {
                all.push(m.iid);
            }
        }
        all
    }

    /// A rebase is in place whose bottom layer left out the commits of the
    /// merged MR it sat on (Rebased::past).
    fn rebased(&mut self, past: Option<(u64, u64)>) {
        if let Some((iid, merged)) = past {
            for l in &mut self.landings {
                l.rebased(iid, merged);
            }
            self.keep_landings();
        }
    }

    fn keep_landings(&mut self) {
        if let Err(e) = cache::save_landings(&self.cfg.project, &self.landings) {
            self.note = Some(e);
        }
    }

    fn keep_folded(&mut self) {
        if let Err(e) = cache::save_folded(&self.cfg.project, &self.view.shut) {
            self.note = Some(e);
        }
    }

    /// b: the MR's stack rebased here, off the UI thread, its row saying
    /// what that is at; what it will do comes back to ask about. Past the
    /// MR it sat on, if that merged, however it did (model::layers).
    fn rebase(&mut self, iid: u64) {
        let (layers, below) = model::layers(&self.snap, &self.was_on, iid);
        if layers.is_empty() {
            self.note = Some(format!("{} merged, so there is nothing of it to rebase; b on what was on it rebases that past it", bang(iid)));
            return;
        }
        let layers: Vec<model::Mr> = layers.into_iter().cloned().collect();
        let at = cache::settle_dir(&self.cfg.project);
        self.doing.insert(iid, Doing::word("rebasing"));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut step = |word: &'static str, detail: &str| {
                let _ = tx.send(Msg::Step { iid, word, detail: detail.into() });
            };
            let result = rebase::prepare(Path::new("."), &layers, below, &at, &mut step);
            let _ = tx.send(Msg::Rebased { iid, result });
        });
    }

    /// Ready to ask, it never interrupts: the row says so, and enter or b
    /// there asks. One that is due goes on its own when it is only git's
    /// replay of your branches; you see first one where Claude settled
    /// conflicts, that pushes commits of yours GitLab hasn't seen, or that
    /// moves someone else's branch.
    fn on_rebased(&mut self, iid: u64, result: Result<rebase::Rebased, String>) {
        self.doing.remove(&iid);
        match result {
            Err(e) => {
                self.note = Some(match self.rebasing(iid) {
                    Some(i) => format!("stopped landing {}: {e}", self.unland(i).names()),
                    None => e,
                })
            }
            Ok(r) if !r.moves() => {
                self.rebased(r.past());
                self.note = Some(r.said.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" "))
            }
            Ok(ready) => {
                let yours = |l: &rebase::Layer| l.new == l.remote || self.snap.mr(l.iid).is_some_and(|m| m.author == self.snap.me);
                if self.due().contains(&iid) && ready.plain() && ready.layers.iter().all(yours) {
                    self.push(iid, ready)
                } else {
                    self.park(iid, ready)
                }
            }
        }
    }

    /// Asks about the MR's ready rebase, if it has one.
    fn ask(&mut self, iid: u64) -> bool {
        let Some(ready) = self.prepared.remove(&iid) else {
            return false;
        };
        self.doing.remove(&iid);
        self.view.mode = Mode::Rebase { iid, ready };
        true
    }

    /// Asks to merge the MR, if its landing says it is ready, or it is one
    /// ot merges itself, whose merge GitLab may have refused.
    fn ask_landing(&mut self, iid: u64) -> bool {
        let ready = self.landing_of(iid).is_some_and(|i| {
            let step = self.landings[i].next(&self.snap, &self.cfg.rules);
            step == land::Step::Ready(iid) || step == land::Step::Merge(iid)
        });
        let Some(plan) = self.snap.mr(iid).and_then(|m| model::plan(Act::Merge, m)).filter(|_| ready) else {
            return false;
        };
        self.view.mode = Mode::Confirm { iid, plan };
        true
    }

    fn park(&mut self, iid: u64, ready: rebase::Rebased) {
        self.prepared.insert(iid, ready);
        self.doing.insert(
            iid,
            Doing {
                word: boardui::REBASE_READY.into(),
                detail: format!("the rebase is ready to push: {} or {} shows what it will do and asks", keys::of(Act::Review, &[keys::Place::Mr]), keys::of(Act::Rebase, &[keys::Place::Mine])),
                on_you: true,
            },
        );
    }

    /// y on a prepared rebase: pushed, the local branches following.
    fn push(&mut self, iid: u64, ready: rebase::Rebased) {
        self.doing.insert(iid, Doing::word("pushing"));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut step = |word: &'static str, detail: &str| {
                let _ = tx.send(Msg::Step { iid, word, detail: detail.into() });
            };
            let result = rebase::push(Path::new("."), &ready, &mut step);
            let _ = tx.send(Msg::Pushed { iid, past: ready.past(), result });
        });
    }

    /// The input of who an MR's description cc's opens on who it does,
    /// unless you have gone into something else meanwhile.
    fn on_described(&mut self, iid: u64, result: Result<String, String>) {
        match result {
            Ok(description) => {
                if matches!((&self.shown, &self.view.mode), (Shown::Board, Mode::Board)) {
                    let ccs = model::ccs(&description);
                    let text = if ccs.is_empty() { String::new() } else { format!("{} ", ccs.join(" ")) };
                    let sets = Sets::Cc { description };
                    self.view.mode = Mode::Typing(Typing { iid, text, cycling: None, sets });
                }
            }
            Err(e) => self.note = Some(format!("reading {}'s description failed: {e}", bang(iid))),
        }
    }

    /// The review checkout, off this thread and once nothing else is at it
    /// (a push nvim started, still going), after `work` runs there for an
    /// MR, its row saying `doing` meanwhile; what of yours it holds then
    /// comes back to on_checkout.
    fn checkout(&mut self, work: Option<(u64, &'static str, Work)>) {
        if let Some((iid, doing, _)) = &work {
            self.doing.insert(*iid, Doing::word(doing));
        }
        // Yours, by the head GitLab last said, or the one ot last pushed
        // or fetched for it, which a board not refreshed yet hasn't seen.
        let mine: Vec<(u64, String, String)> = self.snap.mrs.iter().filter(|m| m.author == self.snap.me).map(|m| (m.iid, m.source.clone(), m.head.clone())).collect();
        let (tx, tree) = (self.tx.clone(), cache::review_tree(&self.cfg.project));
        std::thread::spawn(move || {
            let _one = worktree::CHECKOUT.lock().unwrap_or_else(|e| e.into_inner());
            let went = work.map(|(iid, _, w)| (iid, w(&tree)));
            let change = worktree::change(&tree);
            let owner = change.as_ref().and_then(|c| {
                let on = |(_, branch, head): &&(u64, String, String)| *head == c.on || git::rev(&tree, &format!("refs/remotes/origin/{branch}")).as_ref() == Some(&c.on);
                mine.iter().find(on).map(|(iid, branch, _)| (*iid, branch.clone()))
            });
            let _ = tx.send(Msg::Checkout { went, change, owner });
        });
    }

    /// Your change in the review checkout asked about on the board, with
    /// why the last try didn't go; or said, while the board is busy.
    fn on_checkout(&mut self, went: Option<(u64, Result<String, String>)>, change: Option<worktree::Change>, owner: Option<(u64, String)>) {
        let mut why = None;
        if let Some((iid, result)) = went {
            self.doing.remove(&iid);
            match result {
                Ok(said) => {
                    self.note = Some(said);
                    self.wrote = Some(Instant::now());
                    self.refresh();
                }
                Err(e) => why = Some(e),
            }
        }
        let Some(change) = change else {
            self.note = why.or(self.note.take());
            return;
        };
        let free = matches!((&self.shown, &self.view.mode), (Shown::Board, Mode::Board));
        self.note = Some(match owner {
            Some((iid, branch)) if free => {
                self.view.mode = Mode::Unpushed(Left { iid, branch, change, why });
                return;
            }
            Some((iid, _)) => format!("your change to {} is still in the review checkout; leave a review and ot asks about it", bang(iid)),
            None => format!(
                "the review checkout holds edits on none of your MRs ({}), so it can't move to another MR: {}",
                change.files.join(", "),
                cache::review_tree(&self.cfg.project).display()
            ),
        });
    }

    fn on_pushed(&mut self, iid: u64, past: Option<(u64, u64)>, result: Result<Vec<String>, String>) {
        match result {
            Ok(left) => {
                for l in &mut self.landings {
                    l.pushed(iid);
                }
                self.keep_landings();
                self.rebased(past);
                self.written(iid);
                if !left.is_empty() {
                    self.note = Some(format!("rebased and pushed, but {}", left.join("; ")));
                }
            }
            Err(e) => {
                self.doing.remove(&iid);
                self.note = Some(e);
            }
        }
    }

    fn stamp(&self) -> String {
        let at = (self.snap.as_of > 0).then(|| {
            let t = jiff::Timestamp::from_second(self.snap.as_of)
                .unwrap_or_default()
                .to_zoned(jiff::tz::TimeZone::system());
            format!("as of {}", t.strftime("%H:%M"))
        });
        let fetching = self.fetching.then(|| "asking GitLab…".to_string());
        at.into_iter().chain(fetching).collect::<Vec<_>>().join("  ·  ")
    }

    /// You looked at the Claudes kept under `keys` just now: idle, they read.
    fn saw(&mut self, keys: Vec<String>) {
        let now = jiff::Timestamp::now().as_second();
        for k in keys {
            self.seen.saw(k, now);
        }
        let _ = cache::save_seen(&self.cfg.project, &self.seen);
        self.rebuild();
    }

    /// Nothing you are in the middle of and nothing ot is doing for you, so
    /// ot can start over without losing either.
    fn at_rest(&self) -> bool {
        matches!(self.shown, Shown::Board) && matches!(self.view.mode, Mode::Board) && self.view.leader.is_none() && self.doing.is_empty() && self.prepared.is_empty()
    }

    fn picked(&self) -> Option<&model::Mr> {
        match self.view.at {
            Some(Pick::Mr(iid)) => self.snap.mr(iid),
            _ => None,
        }
    }

    /// The open MRs selected, or with nothing selected the one the cursor
    /// is on. A merged one's tour would be swept as it is told.
    fn picked_mrs(&self) -> Vec<Mr> {
        if !self.view.selecting() {
            return self.picked().cloned().into_iter().collect();
        }
        let of = |p: &Pick| if let Pick::Mr(iid) = p { self.snap.mr(*iid).cloned() } else { None };
        self.view.selected(&self.board).iter().filter_map(of).filter(|m| m.reach.is_none()).collect()
    }

    /// Has a Claude tour each of `mrs`, all at once in the background, told
    /// `again` from scratch or not.
    fn tour(&mut self, mrs: Vec<Mr>, again: bool) {
        if mrs.is_empty() {
            return self.note = Some("no open MRs selected".into());
        }
        if again {
            for mr in &mrs {
                tour::forget(&cache::tour_dir(&self.cfg.project), &cache::raised_path(&self.cfg.project, mr.iid), mr);
                cache::unview(&self.cfg.project, &tour::mark(mr));
            }
        }
        let all = mrs.len();
        self.note = Some(match &mrs[..] {
            [mr] => format!("Claude is touring {}…", bang(mr.iid)),
            _ => format!("Claude is touring {all} MRs…"),
        });
        self.telling.extend(mrs.iter().map(tour::mark));
        self.read_tours();
        let tell = |mr: Mr| {
            let (tx, project, gitlab) = (self.tx.clone(), self.cfg.project.clone(), self.gitlab.clone());
            let stack = tour::Stack::of(&self.snap, &self.was_on, &mr);
            std::thread::spawn(move || {
                let iid = bang(mr.iid);
                let failed = nvim::tell(&project, &mr, &stack, &gitlab).err().map(|e| format!("no tour of {iid}: {e}"));
                let how = failed.clone().unwrap_or_else(|| format!("{iid}'s tour is ready; enter opens it"));
                let _ = tx.send(Msg::Told { mark: tour::mark(&mr), how });
                failed
            })
        };
        let telling: Vec<_> = mrs.into_iter().map(tell).collect();
        if all == 1 {
            return;
        }
        // Each note takes the last one's place, so the failures are said
        // again together at the end.
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let failed: Vec<String> = telling.into_iter().filter_map(|t| t.join().unwrap_or_else(|_| Some("a tour stopped".into()))).collect();
            let ready = format!("{} of {all} tours are ready", all - failed.len());
            tx.send(Msg::Asked([vec![ready], failed].concat().join("; ")))
        });
    }

    /// Copies what the tours of `mrs` raise as one text, and says which MRs
    /// had nothing to copy.
    fn copy_raised(&mut self, mrs: Vec<Mr>) {
        self.note = Some("copying findings…".into());
        let (tx, project) = (self.tx.clone(), self.cfg.project.clone());
        let mrs: Vec<(bool, Mr)> = mrs.into_iter().map(|m| (model::drives(&m, &self.snap.me, &self.cfg.rules), m)).collect();
        std::thread::spawn(move || {
            let (mut found, mut raised, mut without) = (0, vec![], vec![]);
            for (mine, mr) in mrs {
                let iid = bang(mr.iid);
                if !told(&mr) {
                    without.push(format!("{iid} has no finished tour"));
                    continue;
                }
                match nvim::raised(&project, &mr) {
                    Ok(Some((_, 0))) => without.push(format!("{iid} raises nothing")),
                    Ok(Some((text, n))) => {
                        found += n;
                        raised.push((mine, text));
                    }
                    Ok(None) => without.push(format!("{iid}'s tour is gone")),
                    Err(e) => without.push(format!("{iid}: {e}")),
                }
            }
            let s = |n: usize| if n == 1 { "" } else { "s" };
            let copied = match raised.len() {
                0 => "nothing copied".to_string(),
                on => format!("copied {found} finding{} on {on} MR{}", s(found), s(on)),
            };
            if !raised.is_empty() {
                off_thread("pbcopy", &[], tour::paste(raised));
            }
            tx.send(Msg::Asked([vec![copied], without].concat().join("; ")))
        });
    }

    fn picked_agent(&self) -> Option<&terminal::Agent> {
        self.agent_of(self.view.item(&self.board)?)
    }

    /// The agent in Rex that is the Claude on `item`'s row, if it runs in Rex.
    fn agent_of(&self, item: &model::Item) -> Option<&terminal::Agent> {
        let address = match item {
            model::Item::Terminal { address, .. } => address,
            model::Item::Claude { terminal, .. } => terminal.as_ref()?,
            model::Item::Mr { agent, .. } | model::Item::Ticket { agent, .. } | model::Item::Label { lead: agent, .. } => agent.as_ref()?.terminal.as_ref()?,
            _ => return None,
        };
        self.agents.iter().find(|a| a.address == *address)
    }

    /// The Claude on `item`'s row as ␣cx ends it: by its Rex terminal, else its
    /// process. None for an agent within a session, which would end the session.
    fn ending(&self, item: &model::Item) -> Option<boardui::Ending> {
        let name = match item {
            model::Item::Claude { title, .. } => title.clone(),
            model::Item::Terminal { name, .. } => name.clone(),
            model::Item::Mr { title, .. } | model::Item::Ticket { title, .. } => format!("the Claude on {title}"),
            model::Item::Label { name, .. } => format!("{name}'s lead"),
            _ => return None,
        };
        let session = match item {
            model::Item::Claude { id, .. } => Some(id),
            model::Item::Mr { agent: Some(w), .. } | model::Item::Ticket { agent: Some(w), .. } | model::Item::Label { lead: Some(w), .. } => {
                if w.agent.is_some() {
                    return None;
                }
                w.session.as_ref()
            }
            _ => None,
        };
        let pid = session.and_then(|id| self.sessions.iter().find(|s| s.id == *id)).and_then(|s| s.pid);
        let how = match (self.agent_of(item), pid) {
            (Some(a), _) => boardui::End::Terminal(a.address.clone()),
            (None, Some(pid)) => boardui::End::Process(pid),
            (None, None) => return None,
        };
        Some(boardui::Ending { name, how })
    }

    /// Ends the Claude off the UI thread; the note says how it went.
    fn end(&mut self, e: boardui::Ending) {
        self.note = Some(format!("ending {}…", e.name));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let ended = match &e.how {
                boardui::End::Terminal(address) => terminal::end(address),
                boardui::End::Process(pid) => claude::end(*pid),
            };
            tx.send(Msg::Asked(match ended {
                Ok(()) => format!("{} ended", e.name),
                Err(err) => format!("{} not ended: {err}", e.name),
            }))
        });
    }

    /// What a Claude on `item`'s row is tied to it by (terminal::tie): an
    /// MR's branch, a ticket's key, a project's page; none for other rows.
    fn tie_of(&self, item: &model::Item) -> Option<String> {
        match item {
            model::Item::Mr { iid, .. } => self.snap.mr(*iid).map(|m| m.source.clone()),
            model::Item::Ticket { id, .. } => model::key(id),
            model::Item::Label { name, .. } => self.tickets.iter().find(|t| t.project == *name).map(|t| t.project_url.clone()),
            _ => None,
        }
    }

    /// A new Claude for the row, and its folder in words for the panel: on a
    /// project's name, its lead; else one told the row's MR or ticket, in the
    /// swarm's clone for its ticket when there is one, else in ot's checkout.
    fn new_claude(&self) -> Result<(terminal::Start, String), String> {
        let briefly = format!("The user hasn't read it. Say where it stands in two plain lines, what is next and whether anything waits on them, then wait for them. {PLAIN}");
        // `on` ties it to the row: the MR's branch, or the ticket's key. What
        // it is on goes out of sight; you see only the question.
        let item = self.view.item(&self.board);
        let on = item.and_then(|i| self.tie_of(i));
        let (key, on, system, prompt) = match item {
            Some(model::Item::Label { name, .. }) => return self.new_lead(name),
            Some(model::Item::Mr { iid, branch, ticket, .. }) => {
                let t = ticket.as_ref().and_then(|id| self.tickets.iter().find(|t| t.id == *id));
                let of = t.map_or(String::new(), |t| format!(", for {} {}", t.id, t.title));
                let key = ticket.as_deref().and_then(model::key).or_else(|| model::key(branch));
                let mr = model::bang(*iid);
                // What you send from a review names files as ot://<iid>/<path>.
                let tree = tilde(&cache::review_tree(&self.cfg.project));
                let files = format!(
                    "A path like ot://{iid}/<file> is that file in this MR. ot's review checkout, {tree}, holds the MR while the user reviews it, but moves to whichever MR they open next; otherwise read it with git fetch origin {branch} and git show origin/{branch}:<file>."
                );
                (key, on, Some(format!("You're on MR {mr} ({branch}){of}. {files} {briefly}")), Some(format!("Where does {branch} stand?")))
            }
            Some(model::Item::Ticket { id, title, .. }) => {
                let system = format!("You're on {id} {title}, which has no MR yet. {briefly}");
                (model::key(id), on, Some(system), Some(format!("Where does {title} stand?")))
            }
            _ => (None, None, None, None),
        };
        let clone = key.as_ref().map(|k| home().join("ot-slots").join(k)).filter(|p| p.is_dir());
        let (cwd, place) = match clone {
            Some(c) => {
                let place = format!("in its clone, {}", tilde(&c));
                (c, place)
            }
            None => self.here()?,
        };
        let name = key.filter(|k| !self.agents.iter().any(|a| a.name == *k));
        Ok((terminal::Start { name, on, cwd, machine: None, system, prompt }, place))
    }

    /// The lead of the project named `project`, on the machine its swarm runs
    /// on, named as the swarm names leads, and tied to the project by its page.
    fn new_lead(&self, project: &str) -> Result<(terminal::Start, String), String> {
        let url = self.tickets.iter().find(|t| t.project == project).map(|t| t.project_url.clone()).ok_or("none of its tickets is yours")?;
        let swarm = self.swarms.iter().find(|s| s.url == url);
        let prompt = format!("Where does {project} stand?");
        let next = "Read the project and its tickets, then tell the user in a few plain lines where it stands and whether anything waits on them, and wait for them.";
        let system = match swarm {
            Some(s) => format!(
                "You lead the Linear project {project} ({0}). Its plan is ~/ot-slots/.swarm/{0}.json, with briefs and notes in ~/ot-slots/.swarm/{0}/. {next}",
                s.project
            ),
            None => format!("You lead the Linear project {project}, {url}. {next}"),
        };
        let name = swarm.map(|s| format!("lead-{}", s.project.to_lowercase())).filter(|n| !self.agents.iter().any(|a| a.name == *n));
        // Where its chains run, so it reaches their clones.
        let remote = swarm.and_then(|s| s.chains.iter().find(|c| !c.machine.is_empty()));
        let (cwd, machine, place) = match remote {
            Some(c) => {
                let home = Path::new(&c.worktree).parent().and_then(Path::parent).ok_or("its plan names no clone")?;
                (home.join(swarm::CREW_CHECKOUT), Some(c.machine.clone()), format!("on {}", c.machine))
            }
            None => {
                let (cwd, place) = self.here()?;
                (cwd, None, place)
            }
        };
        Ok((terminal::Start { name, on: Some(url), cwd, machine, system: Some(system), prompt: Some(prompt) }, place))
    }

    /// ot's checkout, and it in words.
    fn here(&self) -> Result<(PathBuf, String), String> {
        let here = std::env::current_dir().map_err(|e| e.to_string())?;
        let on = if self.snap.here.is_empty() { "a detached HEAD".to_string() } else { self.snap.here.clone() };
        let place = format!("in your checkout, {} on {on}", tilde(&here));
        Ok((here, place))
    }

    /// The Claude that has the row: the one on it, else the agent of the
    /// swarm chain that built its ticket and has moved up the chain since.
    fn row_claude(&self) -> Option<&terminal::Agent> {
        self.picked_agent().or_else(|| {
            let id = match self.view.item(&self.board)? {
                model::Item::Mr { ticket, .. } => ticket.as_deref()?,
                model::Item::Ticket { id, .. } => id,
                _ => return None,
            };
            let name = swarm::builder(&self.swarms, id)?;
            self.agents.iter().find(|a| a.name == name)
        })
    }

    /// The first time this run Rex finds crew down with Claudes recorded,
    /// asks which come back; the board waits behind the question.
    fn ask_revive(&mut self) {
        if self.revive_asked || !self.unreached.iter().any(|m| m == swarm::CREW) {
            return;
        }
        self.revive_asked = true;
        let lost = swarm::lost();
        if !lost.is_empty() && matches!(self.view.mode, Mode::Board) {
            self.view.mode = Mode::Revive { lost: lost.into_iter().map(|l| (l, true)).collect(), at: 0 };
        }
    }

    /// Starts crew with only `names` back, out of sight, so the board stays
    /// yours while it boots.
    fn revive(&mut self, names: Vec<String>) {
        if names.is_empty() {
            self.note = Some("none picked; crew stays down".into());
            return;
        }
        self.waking = true;
        self.note = Some(format!("starting crew with {}", names.join(", ")));
        let tx = self.tx.clone();
        std::thread::spawn(move || tx.send(Msg::Woke(swarm::wake_only(&names))));
    }

    /// The link of an MR's or a ticket's row, for copying.
    fn link_of(&self, pick: &Pick) -> Option<String> {
        match pick {
            Pick::Mr(iid) => self.snap.mr(*iid).map(|m| m.url.clone()),
            Pick::Ticket(id) => self.tickets.iter().find(|t| t.id == *id).map(|t| t.url.clone()),
            _ => None,
        }
    }

    fn picked_ticket(&self) -> Option<&model::Ticket> {
        match &self.view.at {
            Some(Pick::Ticket(id)) => self.tickets.iter().find(|t| t.id == *id),
            _ => None,
        }
    }
}

/// Whether Claude has finished `mr`'s tour, what it raises too.
fn told(mr: &Mr) -> bool {
    matches!(mr.tour, Some(model::Toured::Read | model::Toured::Unread))
}

/// How a Claude ot starts talks to you, out of sight in its system prompt.
const PLAIN: &str = "Write for someone who has never seen this work. Name each piece of work by what it does for the people who use it, never by its ticket or MR number alone; a number goes in parentheses after the name, at most once. Explain every term they may not know (a vendor's feature, the team's own names for things) in plain words the first time, or don't use it. No file or function names unless they ask.";

/// `start` on the crew VM, in its ~/project unless it runs elsewhere already,
/// and named, as the VM's keeper resumes only named Claudes after a restart.
fn on_crew(mut start: terminal::Start, agents: &[terminal::Agent]) -> terminal::Start {
    if start.machine.is_none() {
        // A relative folder is from that machine's home.
        start.cwd = PathBuf::from(swarm::CREW_CHECKOUT);
        start.machine = Some(swarm::CREW.into());
    }
    if start.name.is_none() {
        start.name = (1..).map(terminal::placeholder).find(|n| !agents.iter().any(|a| a.name == *n));
    }
    start
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// `p` as you'd type it, under ~ when it is in your home.
fn tilde(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("float") && std::env::args().len() == 2 {
        if let Err(e) = float::run() {
            eprintln!("ot float: {e}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().len() > 1 {
        eprintln!("usage: ot [float]\n  run it in a checkout whose origin is a GitLab project");
        std::process::exit(2);
    }
    // Both git calls at once, since the first frame waits on them.
    let here = std::thread::spawn(git::branch);
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ot: {e}");
            std::process::exit(1);
        }
    };
    let mut snap = cache::load(&cfg.project).unwrap_or_default();
    snap.here = here.join().unwrap_or_default();
    let gitlab = Shared::new(&cfg.host);
    let writer: Arc<dyn Writer> = Arc::new(gitlab::Live {
        gitlab: gitlab.clone(),
        project: cfg.project.clone(),
    });
    let (mut app, rx) = App::new(cfg, snap, gitlab, writer);
    // Builds seam's language rules now, so the first review doesn't wait.
    std::thread::spawn(review::rules);

    let mut term = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableFocusChange, EnableBracketedPaste);
    let result = run(&mut term, &mut app, rx);
    terminal::report(&terminal::Report::Quiet);
    let _ = execute!(std::io::stdout(), DisableFocusChange, DisableBracketedPaste);
    ratatui::restore();
    let _ = std::fs::remove_dir_all(nvim::scratch());
    match result {
        Ok(End::Quit) => {}
        // The new build in its place, as if you had quit and run ot again.
        Ok(End::NewBuild) => {
            let e = std::os::unix::process::CommandExt::exec(&mut Command::new(std::env::current_exe().unwrap_or_else(|_| "ot".into())));
            eprintln!("ot: {e}");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("ot: {e}");
            std::process::exit(1);
        }
    }
}

/// Why the board ended.
enum End {
    Quit,
    /// ot's file was replaced by a new build while nothing was under way.
    NewBuild,
}

/// When ot's own file was last written, which a new build changes.
fn built() -> Option<std::time::SystemTime> {
    std::env::current_exe().ok()?.metadata().ok()?.modified().ok()
}

/// The input thread lends the terminal out (to nvim) on request: it says it
/// has parked, stops touching the terminal, polling included, since a poll
/// reads keys, and waits to be given it back.
struct Lend {
    parked: Sender<()>,
    back: Receiver<()>,
}

fn input(tx: Sender<Msg>, lend: Receiver<Lend>) {
    loop {
        if let Ok(l) = lend.try_recv() {
            let _ = l.parked.send(());
            let _ = l.back.recv();
            continue;
        }
        match event::poll(Duration::from_millis(50)) {
            Ok(true) => {
                let Ok(ev) = event::read() else { return };
                if tx.send(Msg::Term(ev)).is_err() {
                    return;
                }
            }
            Ok(false) => {}
            Err(_) => return,
        }
    }
}

fn run(
    term: &mut ratatui::DefaultTerminal,
    app: &mut App,
    rx: Receiver<Msg>,
) -> std::io::Result<End> {
    let started = built();
    app.refresh();
    draw(term, app)?;
    let (lend, lent) = mpsc::channel();
    let tx = app.tx.clone();
    std::thread::spawn(move || input(tx, lent));
    watch_claude(app.tx.clone());
    nvim::warm();
    let (tx, tabs) = (app.tx.clone(), cache::tab_name_dir(&app.cfg.project));
    terminal::watch(move |agents, unreached| {
        tabname::name(&agents, &tabs);
        let _ = tx.send(Msg::Terminals(agents, unreached, swarm::read()));
    });
    // Read once a run: who works here changes slower than ot restarts.
    if let Some(token) = app.cfg.slack_token.clone() {
        let tx = app.tx.clone();
        std::thread::spawn(move || tx.send(Msg::Slack(slack::emails(&token))));
    }
    let (tx, gitlab, project) = (app.tx.clone(), app.gitlab.clone(), app.cfg.project.clone());
    std::thread::spawn(move || tx.send(Msg::Members(gitlab.get().and_then(|g| g.members(&project)))));
    let tx = app.tx.clone();
    music::feed(move |frame| {
        nvim::music(&frame);
        let _ = tx.send(Msg::Music(frame));
    });
    loop {
        let due = app
            .seek_due
            .map_or(app.next_fetch, |d| d.min(app.next_fetch));
        let wait = due.saturating_duration_since(Instant::now());
        let mut msgs: Vec<Msg> = match rx.recv_timeout(wait) {
            Ok(m) => vec![m],
            Err(RecvTimeoutError::Timeout) => vec![],
            Err(RecvTimeoutError::Disconnected) => return Ok(End::Quit),
        };
        // Everything already waiting is handled before the next frame, so a
        // burst of keys costs one draw.
        msgs.extend(std::iter::from_fn(|| rx.try_recv().ok()));
        if Instant::now() >= app.next_fetch {
            app.refresh();
        }
        app.send_seek();
        for m in msgs {
            match m {
                Msg::Fetched(answer) => app.on_fetched(answer),
                Msg::Filled(answer) => app.on_filled(answer),
                Msg::Claude(sessions) => app.on_sessions(sessions),
                Msg::Terminals(agents, unreached, swarms) => {
                    (app.agents, app.unreached, app.swarms) = (agents, unreached, swarms);
                    app.rebuild();
                    app.ask_revive();
                }
                Msg::Woke(went) => {
                    app.waking = false;
                    app.note = Some(match went {
                        Ok(()) => "crew is up".into(),
                        Err(e) => format!("crew didn't start: {e}"),
                    });
                    app.agents = terminal::agents();
                    app.rebuild();
                }
                Msg::Found { query, hits } => app.on_found(&query, hits),
                Msg::Played { url, result } => app.on_played(&url, result),
                Msg::Music(frame) => app.on_music(frame),
                Msg::Wrote { iid, doing, result } => app.on_wrote(iid, doing, result),
                Msg::Step { iid, word, detail } => {
                    app.doing.insert(iid, Doing { word: word.into(), detail, on_you: false });
                }
                Msg::Rebased { iid, result } => app.on_rebased(iid, result),
                Msg::Pushed { iid, past, result } => app.on_pushed(iid, past, result),
                Msg::Judged { read, result } => app.on_judged(read, result),
                Msg::Brief { worker, result } => app.on_brief(worker, result),
                Msg::Asked(how) => app.note = Some(how),
                Msg::Told { mark, how } => {
                    app.telling.remove(&mark);
                    app.note = Some(how);
                    app.read_tours();
                }
                Msg::Described { iid, result } => app.on_described(iid, result),
                Msg::Slack(Ok(emails)) => app.slack = emails,
                // Completion falls back on the board's names: nothing for you to do about it.
                Msg::Slack(Err(_)) => {}
                Msg::Members(Ok(names)) => app.members = names,
                Msg::Members(Err(_)) => {}
                Msg::Tickets(answer) => app.on_tickets(answer),
                Msg::Checkout { went, change, owner } => app.on_checkout(went, change, owner),
                Msg::Term(Event::FocusGained) => {
                    app.focused = true;
                    app.unseen.clear();
                    app.refresh();
                }
                Msg::Term(Event::FocusLost) => app.focused = false,
                Msg::Term(Event::Key(k)) if k.kind == KeyEventKind::Press => {
                    let name = keys::name(&k);
                    if let Some((screen, places)) = app.places() {
                        cache::pressed(screen, &name, keys::act(&name, &places));
                    }
                    let mut next = key(app, &name);
                    loop {
                        next = match next {
                            Next::Stay => break,
                            Next::Quit => return Ok(End::Quit),
                            Next::Review(open) => {
                                review_in_nvim(term, &lend, app, open);
                                break;
                            }
                            Next::InCheckout(mr, tool) => {
                                app.note = Some(format!("moving the review checkout to {}…", bang(mr.iid)));
                                draw(term, app)?;
                                in_checkout(term, &lend, app, &mr, tool);
                                break;
                            }
                            Next::Attach(agent) => {
                                // Rex shows it in ot's place, so it counts as read once shown.
                                let shown = terminal::show(&agent.address);
                                if app.pasting.is_none() {
                                    app.pasting = terminal::ssh_target(terminal::machine(&agent.address)).and_then(clipboard::mirror);
                                }
                                match shown {
                                    Ok(()) => {
                                        app.last_attached = Some(agent.clone());
                                        app.saw(model::seen_keys(&agent, &app.sessions, &app.agents));
                                    }
                                    Err(e) => app.note = Some(format!("couldn't show {}: {e}", agent.name)),
                                }
                                break;
                            }
                            Next::Wake(_) if app.waking => {
                                app.note = Some("crew is still starting".into());
                                break;
                            }
                            Next::Wake(act) => match lend_terminal(term, &lend, swarm::wake(), Uses::Lines) {
                                // Its agents came back with it, the lead among them.
                                Ok(up) if up.success() => {
                                    app.agents = terminal::agents();
                                    app.unreached.clear();
                                    app.rebuild();
                                    board_act(app, act)
                                }
                                Ok(_) => break,
                                Err(e) => {
                                    app.note = Some(e);
                                    break;
                                }
                            },
                        }
                    }
                }
                Msg::Term(Event::Paste(text)) => pasted(app, &text),
                Msg::Term(_) => {}
            }
        }
        app.brief();
        app.tell();
        app.report();
        // A build lands as one write; a second's quiet after it, it is whole.
        let settled = built().is_some_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() >= 1));
        if built() != started && settled && app.at_rest() {
            return Ok(End::NewBuild);
        }
        draw(term, app)?;
    }
}

/// The review, in nvim, which has the terminal until it quits. Then what
/// the review did (approved, commented) shows on the board.
fn review_in_nvim(
    term: &mut ratatui::DefaultTerminal,
    lend: &Sender<Lend>,
    app: &mut App,
    open: nvim::Open,
) {
    // The cursor is still on the MR: ctrl+\ in the review takes you to the
    // Claude ␣cc would, pasting images as an attach from the board does.
    let claude = app.row_claude().map(|a| a.address.clone());
    let _pasting = claude.as_deref().and_then(|a| terminal::ssh_target(terminal::machine(a))).and_then(clipboard::mirror);
    if let Err(e) = lend_terminal(term, lend, nvim::command(&open, claude.as_deref()), Uses::Screen) {
        app.note = Some(e);
    }
    app.server.end(open);
    nvim::warm();
    app.read_tours();
    // However nvim was left (:wq, a crash), a change of yours it leaves in
    // the checkout is asked about here.
    app.checkout(None);
    app.refresh();
}

/// Your nvim (with no ot plugin) or shell in the review checkout at the
/// MR's head, which has the terminal until it exits; an edit it leaves is
/// asked about as the review's is.
fn in_checkout(term: &mut ratatui::DefaultTerminal, lend: &Sender<Lend>, app: &mut App, mr: &Mr, tool: Tool) {
    app.note = None;
    let ran = nvim::at_head(&app.cfg.project, mr).and_then(|tree| {
        let (program, args, uses): (String, &[&str], Uses) = match tool {
            Tool::Nvim => ("nvim".into(), &["."], Uses::Screen),
            Tool::Shell => (std::env::var("SHELL").unwrap_or_else(|_| "zsh".into()), &[], Uses::Lines),
        };
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(tree);
        lend_terminal(term, lend, cmd, uses)
    });
    if let Err(e) = ran {
        app.note = Some(e);
    }
    app.checkout(None);
    app.refresh();
}

/// A key goes to the screen that is up: to what it is asking or taking as
/// text, else as the act the key is there (keys.rs).
fn key(app: &mut App, name: &str) -> Next {
    app.note = None;
    if let Shown::Music(view) = &mut app.shown {
        view.said = None;
    }
    let Some((_, places)) = app.places() else {
        match &app.shown {
            Shown::Music(_) => search_typed(app, name),
            _ => return answer(app, name),
        }
        return Next::Stay;
    };
    // space starts a key the board's menu shows the rest of (keys::next);
    // esc, or a key nothing follows, leaves it.
    let typed = match app.view.leader.take() {
        Some(_) if name == "esc" => return Next::Stay,
        Some(typed) => format!("{typed}{name}"),
        None if name == "space" && !keys::next(keys::LEADER, &places).is_empty() => keys::LEADER.to_string(),
        None => name.to_string(),
    };
    let Some(act) = keys::act(&typed, &places) else {
        if !keys::next(&typed, &places).is_empty() {
            app.view.leader = Some(typed);
        }
        return Next::Stay;
    };
    match &app.shown {
        Shown::Music(_) => music_act(app, act),
        Shown::Session { .. } => session_act(app, act),
        Shown::Board => return board_act(app, act),
    }
    Next::Stay
}

/// A paste goes into what you are typing as one line, and nowhere else:
/// taken as keys, its line ends would send what is typed and the rest
/// would act on the board.
fn pasted(app: &mut App, text: &str) {
    let into = match (&mut app.shown, &mut app.view.mode) {
        (Shown::Music(view), _) => match &mut view.search {
            musicui::Search::Typing(typed) => typed,
            _ => return,
        },
        (Shown::Board, Mode::Tell { text, .. } | Mode::Rename { text, .. } | Mode::Group { text, .. } | Mode::Note { text, .. } | Mode::Message(_, text)) => text,
        (Shown::Board, Mode::Typing(t)) => {
            t.cycling = None;
            &mut t.text
        }
        _ => return,
    };
    into.push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
}

/// A key typed into the music screen's search.
fn search_typed(app: &mut App, name: &str) {
    let Shown::Music(view) = &mut app.shown else { return };
    let musicui::Search::Typing(text) = &mut view.search else { return };
    match name {
        "esc" => view.search = musicui::Search::Off,
        "enter" => {
            let query = text.trim().to_string();
            if !query.is_empty() {
                let tx = app.tx.clone();
                let q = query.clone();
                std::thread::spawn(move || {
                    let hits = music::search(&q);
                    let _ = tx.send(Msg::Found { query: q, hits });
                });
                view.search = musicui::Search::Searching(query);
            }
        }
        _ => {
            keys::edit(text, name);
        }
    }
}

/// The music screen's keys, and those of a search's results on it.
fn music_act(app: &mut App, act: Act) {
    let Shown::Music(view) = &mut app.shown else { return };
    match act {
        Act::Down => view.step(1),
        Act::Up => view.step(-1),
        Act::PlayNow | Act::PlayNext => {
            if let Some(hit) = view.picked() {
                let (url, tx) = (hit.url.clone(), app.tx.clone());
                let now = act == Act::PlayNow;
                app.loading = Some(Load {
                    url: url.clone(),
                    title: hit.title.clone(),
                });
                std::thread::spawn(move || {
                    let result = music::play(&url, now);
                    let _ = tx.send(Msg::Played { url, result });
                });
                view.search = musicui::Search::Off;
            }
        }
        // From a search's results, back to the player; from that, the board.
        Act::Leave if matches!(view.search, musicui::Search::Hits { .. }) => view.search = musicui::Search::Off,
        Act::Leave => app.shown = Shown::Board,
        Act::PlayPause => off_thread("cliamp", &["toggle"], String::new()),
        Act::NextTrack => off_thread("cliamp", &["next"], String::new()),
        Act::PrevTrack => off_thread("cliamp", &["prev"], String::new()),
        Act::Shuffle => off_thread("cliamp", &["shuffle"], String::new()),
        Act::Louder => volume(2),
        Act::Softer => volume(-2),
        Act::SeekForward => app.seek(10.0),
        Act::SeekBack => app.seek(-10.0),
        Act::Search => view.search = musicui::Search::Typing(String::new()),
        _ => {}
    }
}

/// The keys of a session being read.
fn session_act(app: &mut App, act: Act) {
    let Shown::Session { view, .. } = &mut app.shown else { return };
    match act {
        Act::Down => view.step(1),
        Act::Up => view.step(-1),
        Act::PageDown => view.page(1),
        Act::PageUp => view.page(-1),
        Act::Top => view.top(),
        Act::Bottom => view.bottom(),
        Act::Leave => {
            // What you read is read.
            if let Shown::Session { id, agent, .. } = std::mem::replace(&mut app.shown, Shown::Board) {
                app.saw(vec![agent.map_or(id.clone(), |a| format!("{id}/{a}"))]);
            }
        }
        _ => {}
    }
}

/// A key for what the board is asking or taking as text.
fn answer(app: &mut App, name: &str) -> Next {
    match std::mem::take(&mut app.view.mode) {
        Mode::Board => {}
        // Any key leaves the keys' screen.
        Mode::Help => {}
        // A question waits for its answer: y for yes, n or esc for no. Any
        // other key is not one, so a stray one can't throw the work away.
        Mode::Confirm { iid, plan } => {
            match name {
                "y" => carry_out(app, iid, plan),
                "n" | "esc" => {}
                _ => app.view.mode = Mode::Confirm { iid, plan },
            }
        }
        // esc keeps it for later, on its row; n lets it go, and the
        // landing waiting on it.
        Mode::Rebase { iid, ready } => {
            match name {
                "y" => app.push(iid, ready),
                "n" => {
                    if let Some(i) = app.rebasing(iid) {
                        let l = app.unland(i);
                        app.note = Some(format!("stopped landing {}: you dropped {}'s rebase", l.names(), bang(iid)));
                    }
                }
                "esc" => app.park(iid, ready),
                _ => app.view.mode = Mode::Rebase { iid, ready },
            }
        }
        // On y it waits for GitLab's next answer to take its first step.
        Mode::Land(l) => {
            match name {
                "y" => {
                    app.landings.push(l);
                    app.keep_landings();
                    app.refresh();
                }
                "n" | "esc" => {}
                _ => app.view.mode = Mode::Land(l),
            }
        }
        // Approving asks: y as it is, m with a note first.
        Mode::Approve { iid } => {
            match name {
                "y" => {
                    if let Some(plan) = app.snap.mr(iid).map(|mr| model::approve(mr, "")) {
                        carry_out(app, iid, plan);
                    }
                }
                "m" => {
                    app.view.mode = Mode::Note {
                        iid,
                        text: String::new(),
                    }
                }
                "n" | "esc" => {}
                _ => app.view.mode = Mode::Approve { iid },
            }
        }
        Mode::Note { iid, mut text } => {
            match name {
                "esc" => {}
                "enter" => {
                    if let Some(plan) = app.snap.mr(iid).map(|mr| model::approve(mr, &text)) {
                        carry_out(app, iid, plan);
                    }
                }
                _ => {
                    keys::edit(&mut text, name);
                    app.view.mode = Mode::Note { iid, text };
                }
            }
        }
        // Your change in the review checkout: a amends the commit it is on,
        // c takes a message first, d puts it in git's stash, esc keeps it.
        Mode::Unpushed(l) => {
            match name {
                "a" => {
                    let Left { iid, branch, change, .. } = l;
                    app.checkout(Some((iid, "pushing", Box::new(move |tree| worktree::push(tree, &branch, &change.on, worktree::Commit::Amend)))));
                }
                "c" => app.view.mode = Mode::Message(l, String::new()),
                "d" => app.checkout(Some((l.iid, "putting aside", Box::new(worktree::put_aside)))),
                "esc" => app.note = Some(format!("your change to {} stays in the review checkout, which can't move to another MR until it goes", bang(l.iid))),
                _ => app.view.mode = Mode::Unpushed(l),
            }
        }
        Mode::Message(l, mut text) => {
            match name {
                "esc" => app.view.mode = Mode::Unpushed(l),
                "enter" => {
                    let Left { iid, branch, change, .. } = l;
                    app.checkout(Some((iid, "pushing", Box::new(move |tree| worktree::push(tree, &branch, &change.on, worktree::Commit::New(text))))));
                }
                _ => {
                    keys::edit(&mut text, name);
                    app.view.mode = Mode::Message(l, text);
                }
            }
        }
        Mode::Typing(t) => app.view.mode = typing(app, t, name),
        Mode::Tell { to, mut text } => {
            match name {
                "esc" => {}
                "enter" if text.trim().is_empty() => {}
                "enter" => {
                    app.note = Some(format!("sending to {}, once nobody is typing there…", to.name));
                    let tx = app.tx.clone();
                    std::thread::spawn(move || {
                        let how = match terminal::send(&to.address, &text) {
                            Ok(()) => format!("sent to {}", to.name),
                            Err(e) => format!("not sent to {}: {e}", to.name),
                        };
                        tx.send(Msg::Asked(how))
                    });
                }
                _ => {
                    keys::edit(&mut text, name);
                    app.view.mode = Mode::Tell { to, text };
                }
            }
        }
        Mode::Group { iids, mut text } => match name {
            "esc" => {}
            "tab" => {
                let typed = text.to_lowercase();
                if let Some(g) = app.snap.groups.values().filter(|g| g.to_lowercase().starts_with(&typed)).min() {
                    text = g.clone();
                }
                app.view.mode = Mode::Group { iids, text };
            }
            "enter" => {
                let group = Some(text.trim().to_string()).filter(|g| !g.is_empty());
                // The board takes the groups now; the next fetch reads them back.
                for i in &iids {
                    match &group {
                        Some(g) => app.snap.groups.insert(*i, g.clone()),
                        None => app.snap.groups.remove(i),
                    };
                }
                app.rebuild();
                let (gitlab, tx) = (app.gitlab.clone(), app.tx.clone());
                std::thread::spawn(move || {
                    let n = iids.len();
                    let how = match gitlab.get().and_then(|gl| gl.file(&iids, group.as_deref())) {
                        Ok(()) => format!("filed {n} MR{} {}", if n == 1 { "" } else { "s" }, group.map_or("out of any group".into(), |g| format!("in {g}"))),
                        Err(e) => format!("couldn't file them: {e}"),
                    };
                    let _ = tx.send(Msg::Asked(how));
                });
            }
            _ => {
                keys::edit(&mut text, name);
                app.view.mode = Mode::Group { iids, text };
            }
        },
        Mode::Rename { to, mut text } => match name {
            "esc" => {}
            "enter" => {
                // The row takes the name now; Rex's next read says if it didn't stick.
                if let Some(a) = app.agents.iter_mut().find(|a| a.address == to.address).filter(|_| !text.trim().is_empty()) {
                    a.name = text.trim().to_string();
                    app.rebuild();
                }
                let tx = app.tx.clone();
                std::thread::spawn(move || {
                    if let Err(e) = terminal::rename(&to.address, &text) {
                        let _ = tx.send(Msg::Asked(format!("couldn't rename {}: {e}", to.name)));
                    }
                });
            }
            _ => {
                keys::edit(&mut text, name);
                app.view.mode = Mode::Rename { to, text };
            }
        },
        Mode::Flash { mut text } => {
            let jump = |app: &mut App, pick: Pick| {
                app.view.at = Some(pick);
                app.view.settle(&app.board);
            };
            let labels = boardui::flash(&app.view, &app.board, &text);
            match name {
                "esc" => {}
                "enter" => {
                    if let Some((pick, _)) = labels.first().cloned() {
                        jump(app, pick);
                    }
                }
                "backspace" => {
                    text.pop();
                    app.view.mode = Mode::Flash { text };
                }
                _ => match labels.iter().find(|(_, c)| c.to_string() == name) {
                    Some((pick, _)) => jump(app, pick.clone()),
                    None => {
                        if keys::edit(&mut text, name) {
                            // A name nothing has stops, as flash does.
                            if boardui::flash(&app.view, &app.board, &text).is_empty() {
                                app.note = Some(format!("no row is called {text}"));
                                return Next::Stay;
                            }
                        }
                        app.view.mode = Mode::Flash { text };
                    }
                },
            }
        }
        Mode::Find { search, mut text, mut at, found, tie } => {
            let hits = boardui::matching(&found, search, &text);
            match name {
                "esc" => return Next::Stay,
                "enter" if tie.is_some() => {
                    let (Some(a), Some(boardui::Hit::Row(pick))) = (tie, hits.get(at).map(|(f, _)| f.hit.clone())) else {
                        return Next::Stay;
                    };
                    let Some(on) = boardui::item_at(&app.board, &pick).and_then(|i| app.tie_of(i)) else {
                        return Next::Stay;
                    };
                    // The row takes it now; Rex's next read says if it didn't stick.
                    if let Some(b) = app.agents.iter_mut().find(|b| b.address == a.address) {
                        b.on = on.clone();
                        app.rebuild();
                    }
                    let tx = app.tx.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = terminal::tie(&a.address, &on) {
                            let _ = tx.send(Msg::Asked(format!("couldn't move {}: {e}", a.name)));
                        }
                    });
                    return Next::Stay;
                }
                "enter" => {
                    let hit = hits.get(at).map(|(f, _)| f.hit.clone());
                    return match hit {
                        Some(boardui::Hit::Row(pick)) => {
                            app.view.reveal(&app.board, pick);
                            app.last_find = Some((search, text));
                            Next::Stay
                        }
                        // A key's act, on the row the cursor is on.
                        Some(boardui::Hit::Act(act)) => board_act(app, act),
                        None => Next::Stay,
                    };
                }
                "down" | "ctrl-n" | "tab" => at = (at + 1).min(hits.len().saturating_sub(1)),
                "up" | "ctrl-p" => at = at.saturating_sub(1),
                _ => {
                    if keys::edit(&mut text, name) {
                        at = 0;
                    }
                }
            }
            app.view.mode = Mode::Find { search, text, at, found, tie };
        }
        Mode::Stop(to) => {
            match name {
                "y" => {
                    app.note = Some(format!("stopping {}…", to.name));
                    let tx = app.tx.clone();
                    std::thread::spawn(move || {
                        let how = match terminal::interrupt(&to.address) {
                            Ok(true) => format!("{} stopped", to.name),
                            Ok(false) => format!("{} is still working", to.name),
                            Err(e) => format!("{} not stopped: {e}", to.name),
                        };
                        tx.send(Msg::Asked(how))
                    });
                }
                "n" | "esc" => {}
                _ => app.view.mode = Mode::Stop(to),
            }
        }
        Mode::End(e) => match name {
            "y" => app.end(e),
            "n" | "esc" => {}
            _ => app.view.mode = Mode::End(e),
        },
        Mode::Revive { mut lost, at } => match name {
            "enter" => app.revive(lost.into_iter().filter(|(_, on)| *on).map(|(l, _)| l.name).collect()),
            "esc" => app.note = Some("crew stays down; space c r starts it with everyone".into()),
            "space" => {
                if let Some((_, on)) = lost.get_mut(at) {
                    *on = !*on;
                }
                app.view.mode = Mode::Revive { lost, at };
            }
            "down" | "j" => app.view.mode = Mode::Revive { at: (at + 1).min(lost.len() - 1), lost },
            "up" | "k" => app.view.mode = Mode::Revive { at: at.saturating_sub(1), lost },
            _ => app.view.mode = Mode::Revive { lost, at },
        },
    }
    Next::Stay
}

/// The board's keys on the row the cursor is on.
fn board_act(app: &mut App, act: Act) -> Next {
    let b = &app.board;
    match act {
        Act::Down => app.view.step(b, 1),
        Act::Up => app.view.step(b, -1),
        Act::Top => app.view.top(b),
        Act::Bottom => app.view.bottom(b),
        // V again keeps the range as marks, so v can then let rows of it go.
        Act::Visual if app.view.visual.is_some() => {
            app.view.marked = app.view.selected(b);
            app.view.visual = None;
        }
        Act::Visual => app.view.visual = app.view.at.clone(),
        Act::Mark => {
            if let Some(p) = app.view.at.clone() {
                match app.view.marked.iter().position(|m| *m == p) {
                    Some(i) => drop(app.view.marked.remove(i)),
                    None => app.view.marked.push(p),
                }
                app.view.step(b, 1);
            }
        }
        Act::Unselect => {
            app.view.visual = None;
            app.view.marked.clear();
        }
        Act::Copy => {
            let picks = app.view.selected(b);
            let links: Vec<String> = picks.iter().filter_map(|p| app.link_of(p)).collect();
            app.note = Some(format!("copied {} link{}", links.len(), if links.len() == 1 { "" } else { "s" }));
            off_thread("pbcopy", &[], links.join("\n"));
            app.view.visual = None;
            app.view.marked.clear();
        }
        Act::Group => {
            let iids: Vec<u64> = app.view.selected(b).iter().filter_map(|p| if let Pick::Mr(i) = p { Some(*i) } else { None }).collect();
            app.view.visual = None;
            app.view.marked.clear();
            match iids.is_empty() {
                true => app.note = Some("no MRs selected".into()),
                false => app.view.mode = Mode::Group { iids, text: String::new() },
            }
        }
        Act::Unfold => app.view.fold_open = true,
        Act::Fold => app.view.fold_open = false,
        Act::FoldProject => {
            app.view.fold(b);
            app.keep_folded();
        }
        Act::UnfoldProject => {
            app.view.unfold(b);
            app.keep_folded();
        }
        // On a row whose rebase is ready, or that its landing says is
        // ready to merge, enter asks about that instead.
        Act::Review => {
            if app.picked().map(|mr| mr.iid).is_some_and(|iid| app.ask(iid) || app.ask_landing(iid)) {
                return Next::Stay;
            }
            if let Some(mr) = app.picked().cloned() {
                app.reviews_opened += 1;
                return Next::Review(nvim::start(
                    &app.server,
                    &app.cfg.project,
                    &mr,
                    tour::Stack::of(&app.snap, &app.was_on, &mr),
                    model::drives(&mr, &app.snap.me, &app.cfg.rules),
                    app.gitlab.clone(),
                    app.reviews_opened,
                ));
            }
        }
        Act::Edit | Act::Shell => {
            if let Some(mr) = app.picked().cloned() {
                let tool = if act == Act::Edit { Tool::Nvim } else { Tool::Shell };
                return Next::InCheckout(mr, tool);
            }
        }
        Act::Tour | Act::Retour => {
            let mrs = app.picked_mrs();
            // Kept as marks, so Y can copy these once they are told.
            app.view.marked = app.view.selected(b);
            app.view.visual = None;
            app.tour(mrs, act == Act::Retour);
        }
        Act::CopyRaised => {
            let mrs = app.picked_mrs();
            if !mrs.iter().any(told) {
                app.note = Some("no finished tour among the selected MRs; t tours them".into());
                return Next::Stay;
            }
            app.view.visual = None;
            app.view.marked.clear();
            app.copy_raised(mrs);
        }
        Act::Music => app.shown = Shown::Music(musicui::View::default()),
        Act::Read => {
            if let Some(Pick::Session(id)) = &app.view.at {
                app.shown = Shown::Session {
                    id: id.clone(),
                    agent: None,
                    view: sessionui::View::at_end(),
                };
            }
        }
        Act::Attach => {
            if let Some(a) = app.picked_agent() {
                return Next::Attach(a.clone());
            }
        }
        Act::Tell => {
            if let Some(a) = app.picked_agent() {
                app.view.mode = Mode::Tell { to: a.clone(), text: String::new() };
            }
        }
        Act::Rename => {
            if let Some(a) = app.picked_agent() {
                app.view.mode = Mode::Rename { to: a.clone(), text: a.name.clone() };
            }
        }
        Act::Tie => {
            if let Some(a) = app.picked_agent().cloned() {
                let found = boardui::findable(&app.board, &app.snap, &app.tickets, &app.sessions)
                    .into_iter()
                    .filter(|f| matches!(&f.hit, boardui::Hit::Row(p) if boardui::item_at(&app.board, p).and_then(|i| app.tie_of(i)).is_some()))
                    .collect();
                app.view.mode = Mode::Find { search: boardui::Search::Name, text: String::new(), at: 0, found, tie: Some(a) };
            }
        }
        Act::Stop => {
            if let Some(a) = app.picked_agent() {
                app.view.mode = Mode::Stop(a.clone());
            }
        }
        Act::End => {
            if let Some(e) = app.view.item(&app.board).and_then(|item| app.ending(item)) {
                app.view.mode = Mode::End(e);
            }
        }
        Act::Claude => {
            if let Some(a) = app.row_claude() {
                return Next::Attach(a.clone());
            }
            match app.new_claude() {
                Ok((start, _)) if start.machine.as_deref().is_some_and(|m| !terminal::reaches(m)) => return Next::Wake(Act::Claude),
                Ok((start, _)) => match terminal::start(&start) {
                    Ok(a) => return Next::Attach(a),
                    Err(e) => app.note = Some(format!("no new Claude: {e}")),
                },
                Err(e) => app.note = Some(format!("no new Claude: {e}")),
            }
        }
        Act::Flash => app.view.mode = Mode::Flash { text: String::new() },
        Act::ToggleRead => {
            if let Some((key, state)) = app.view.item(&app.board).and_then(model::Item::claude) {
                if matches!(state, claude::State::Unread | claude::State::Marked) {
                    app.saw(vec![key]);
                } else {
                    app.seen.unsee(key);
                    let _ = cache::save_seen(&app.cfg.project, &app.seen);
                    app.rebuild();
                }
            }
        }
        Act::Back => match &app.last_attached {
            Some(a) if app.agents.iter().any(|b| b.address == a.address) => return Next::Attach(a.clone()),
            Some(a) => app.note = Some(format!("{} is gone", a.name)),
            None => app.note = Some("no Claude attached to yet: i on a row with one".into()),
        },
        Act::Find | Act::Grep => {
            let search = if act == Act::Find { boardui::Search::Name } else { boardui::Search::Words };
            let mut found = boardui::findable(&app.board, &app.snap, &app.tickets, &app.sessions);
            // By name, what the cursor's row takes too, as a palette.
            if search == boardui::Search::Name {
                found.extend(boardui::actions(&app.view.places(&app.snap, &app.board)));
            }
            app.view.mode = Mode::Find { search, text: String::new(), at: 0, found, tie: None };
        }
        Act::NextSection | Act::PrevSection => app.view.section(&app.board, act == Act::NextSection),
        Act::NextMatch | Act::PrevMatch => match app.last_find.clone() {
            Some((search, text)) => {
                let found = boardui::findable(&app.board, &app.snap, &app.tickets, &app.sessions);
                match boardui::next_match(&app.board, &found, search, &text, app.view.at.as_ref(), act == Act::NextMatch) {
                    Some(pick) => app.view.reveal(&app.board, pick),
                    None => app.note = Some(format!("nothing matches {text} now")),
                }
            }
            None => app.note = Some(format!("nothing searched yet: {} finds a row, {} greps them", keys::of(Act::Find, &[keys::Place::Board]), keys::of(Act::Grep, &[keys::Place::Board]))),
        },
        Act::OneOff => {
            let start = app.here().map(|(cwd, _)| terminal::Start { name: None, on: None, cwd, machine: None, system: None, prompt: None });
            match start.and_then(|s| terminal::start(&s)) {
                Ok(a) => return Next::Attach(a),
                Err(e) => app.note = Some(format!("no new Claude: {e}")),
            }
        }
        Act::OnCrew => {
            // Always a new one, so a row or project can have several; ␣cc and i reach the one it has.
            let work = matches!(app.view.item(&app.board), Some(model::Item::Mr { .. } | model::Item::Ticket { .. } | model::Item::Label { .. }));
            if !terminal::reaches(swarm::CREW) {
                return Next::Wake(Act::OnCrew);
            }
            // Tied to the work row it starts on, so the row seats it; else a one-off.
            let start = if work { app.new_claude().map(|(s, _)| s) } else { Ok(terminal::Start::default()) };
            match start.and_then(|s| terminal::start(&on_crew(s, &app.agents))) {
                Ok(a) => return Next::Attach(a),
                Err(e) => app.note = Some(format!("no new Claude on crew: {e}")),
            }
        }
        Act::Agent => {
            let agent = match app.view.item(&app.board) {
                Some(model::Item::Mr { agent, .. } | model::Item::Ticket { agent, .. }) => agent.as_ref(),
                _ => None,
            };
            if let Some(w @ model::Worker { session: Some(id), .. }) = agent {
                app.shown = Shown::Session {
                    id: id.clone(),
                    agent: w.agent.clone(),
                    view: sessionui::View::at_end(),
                };
            }
        }
        Act::Ticket => {
            if let Some(model::Item::Mr { ticket: Some(id), .. }) = app.view.item(&app.board) {
                if let Some(t) = app.tickets.iter().find(|t| t.id == *id) {
                    off_thread("open", &[&t.url], String::new());
                }
            }
        }
        Act::Reviewers => {
            if let Some(mr) = app.picked() {
                let now = model::others(&mr.reviewers, &app.snap.me);
                let text = if now.is_empty() {
                    String::new()
                } else {
                    format!("{}, ", now.join(", "))
                };
                app.view.mode = Mode::Typing(Typing {
                    iid: mr.iid,
                    text,
                    cycling: None,
                    sets: Sets::Reviewers,
                });
            }
        }
        // Read on the press, not taken from the board's last answer, so the
        // cc goes onto the description as it was when you opened the input.
        Act::Cc => {
            if let Some(iid) = app.picked().map(|mr| mr.iid) {
                app.note = Some(format!("reading {}'s cc…", bang(iid)));
                let (gitlab, tx, project) = (app.gitlab.clone(), app.tx.clone(), app.cfg.project.clone());
                std::thread::spawn(move || {
                    let result = gitlab.get().and_then(|g| g.description(&project, iid));
                    tx.send(Msg::Described { iid, result })
                });
            }
        }
        // On a ticket's row, the ticket.
        Act::Link => {
            if let Some(mr) = app.picked() {
                off_thread("pbcopy", &[], mr.url.clone());
                app.note = Some(format!("copied the link to {}", bang(mr.iid)));
            } else if let Some(t) = app.picked_ticket() {
                off_thread("pbcopy", &[], t.url.clone());
                app.note = Some(format!("copied the link to {}", t.id));
            }
        }
        Act::Web => {
            let elsewhere = match &app.view.at {
                Some(Pick::Elsewhere(url)) => Some(url),
                _ => None,
            };
            let url = app.picked().map(|mr| &mr.url).or_else(|| app.picked_ticket().map(|t| &t.url)).or(elsewhere);
            if let Some(url) = url {
                off_thread("open", &[url], String::new());
            }
        }
        Act::Approve => {
            if let Some(mr) = app.picked() {
                app.view.mode = Mode::Approve { iid: mr.iid };
            }
        }
        Act::Refresh => app.refresh(),
        // Rebased here, not by GitLab (rebase.rs); it asks once it knows
        // what it will do.
        Act::Rebase => {
            if let Some(iid) = app.picked().map(|mr| mr.iid) {
                if !app.ask(iid) {
                    app.rebase(iid);
                }
            }
        }
        // Again on a stack that is landing, it stops: every landing with
        // that MR in it, as the MRs under a fork are in each branch's.
        Act::Land => {
            if let Some(mr) = app.picked() {
                let iid = mr.iid;
                if app.landing_of(iid).is_some() {
                    let (stopped, kept): (Vec<land::Landing>, _) = std::mem::take(&mut app.landings).into_iter().partition(|l| l.iids.contains(&iid));
                    app.landings = kept;
                    app.keep_landings();
                    let names: Vec<String> = stopped.iter().map(|l| l.names()).collect();
                    app.note = Some(format!("stopped landing {}", names.join(" and ")));
                } else if app.cfg.rules.deploy_job.is_none() {
                    app.note = Some("landing waits on production deploys, so it needs git config ot.deployjob".into());
                } else {
                    match land::Landing::of(&app.snap, &app.was_on, mr) {
                        Ok(l) => app.view.mode = Mode::Land(l),
                        Err(e) => app.note = Some(e),
                    }
                }
            }
        }
        Act::Help => app.view.mode = Mode::Help,
        Act::Quit => return Next::Quit,
        // Every other board key is a plan of writes to the MR (model::plan),
        // asked about first when it can't be undone.
        act => {
            let planned = app
                .picked()
                .and_then(|mr| Some((mr.iid, model::plan(act, mr)?)));
            if let Some((iid, plan)) = planned {
                match plan.question {
                    Some(_) => app.view.mode = Mode::Confirm { iid, plan },
                    None => carry_out(app, iid, plan),
                }
            }
        }
    }
    Next::Stay
}


/// The input of names: letters type, tab completes (again cycles), enter
/// sets them, esc drops it. What the board does with the next key.
fn typing(app: &mut App, mut t: Typing, name: &str) -> Mode {
    match name {
        "esc" => return Mode::Board,
        "enter" => {
            let plan = app.snap.mr(t.iid).map(|mr| match &t.sets {
                Sets::Reviewers => model::reviewers(mr, &t.text),
                Sets::Cc { description } => model::cc(mr, description, &t.text),
            });
            if let Some(plan) = plan {
                carry_out(app, t.iid, plan);
            }
            return Mode::Board;
        }
        "tab" => {
            let (typed, nth) = match t.cycling.take() {
                Some((typed, nth)) => (typed, nth + 1),
                None => (t.text.clone(), 0),
            };
            t.text = model::complete(&typed, &people(&t.sets, &app.snap, &app.members, &app.slack), nth);
            t.cycling = Some((typed, nth));
        }
        _ => {
            if keys::edit(&mut t.text, name) {
                t.cycling = None;
            }
        }
    }
    Mode::Typing(t)
}

/// Who the input of names completes from: reviewers from the project and
/// who the board has seen, a cc from everyone in your Slack.
fn people<'a>(sets: &Sets, snap: &Snapshot, members: &[String], slack: &'a [String]) -> Cow<'a, [String]> {
    match sets {
        Sets::Reviewers => Cow::Owned(model::people(snap, members)),
        Sets::Cc { .. } => Cow::Borrowed(slack),
    }
}

/// A plan's writes, off the UI thread, its row saying what is happening.
fn carry_out(app: &mut App, iid: u64, plan: model::Plan) {
    app.doing.insert(iid, Doing::word(plan.doing));
    let (writer, tx) = (app.writer.clone(), app.tx.clone());
    std::thread::spawn(move || {
        let result = write::all(writer.as_ref(), &plan.writes);
        let doing = plan.doing;
        let _ = tx.send(Msg::Wrote { iid, doing, result });
    });
}

/// cliamp's volume `by` dB from where it is. The review's player in nvim
/// runs the same cliamp commands (nvim/ot.lua, player_acts).
fn volume(by: i32) {
    let params = format!("{{\"value\":{by}}}");
    off_thread(
        "cliamp",
        &["remote", "call", "volume.adjust", "--params", &params],
        String::new(),
    );
}

/// A command run for its effect, fed `input`, with nobody waiting on it.
fn off_thread(cmd: &str, args: &[&str], input: String) {
    let (cmd, args): (String, Vec<String>) =
        (cmd.into(), args.iter().map(|a| a.to_string()).collect());
    std::thread::spawn(move || {
        let child = Command::new(&cmd)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut c) = child {
            if let Some(mut i) = c.stdin.take() {
                let _ = i.write_all(input.as_bytes());
            }
            let _ = c.wait();
        }
    });
}

/// How a program lent the terminal uses it.
#[derive(Clone, Copy, PartialEq)]
enum Uses {
    /// It draws the whole screen, as nvim does.
    Screen,
    /// It prints lines you may scroll back through, as a shell does.
    Lines,
}

/// The terminal is the command's until it exits; then the board's again.
fn lend_terminal(
    term: &mut ratatui::DefaultTerminal,
    lend: &Sender<Lend>,
    mut cmd: Command,
    uses: Uses,
) -> Result<std::process::ExitStatus, String> {
    let (parked, wait_parked) = mpsc::channel();
    let (give_back, back) = mpsc::channel();
    lend.send(Lend { parked, back })
        .map_err(|e| e.to_string())?;
    let _ = wait_parked.recv();
    let _ = execute!(std::io::stdout(), DisableFocusChange, DisableBracketedPaste);
    match uses {
        // The board stays up until the program draws over it, so the shell's
        // scrollback under ot never shows between the two.
        Uses::Screen => {
            let _ = execute!(std::io::stdout(), Show);
            let _ = disable_raw_mode();
        }
        Uses::Lines => ratatui::restore(),
    }
    let ran = cmd.status();
    let _ = enable_raw_mode();
    let _ = execute!(std::io::stdout(), EnterAlternateScreen, EnableFocusChange, EnableBracketedPaste);
    let _ = term.clear();
    let _ = give_back.send(());
    ran.map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))
}

fn draw(term: &mut ratatui::DefaultTerminal, app: &mut App) -> std::io::Result<()> {
    if let Shown::Music(view) = &app.shown {
        return term
            .draw(|f| {
                let aim = app.sought.map(|(_, at, _)| at);
                let loading = app.loading.as_ref().map(|l| l.title.as_str());
                musicui::draw(f, app.playing.as_ref(), &app.hills, aim, loading, view)
            })
            .map(|_| ());
    }
    if let Shown::Session { id, agent, view } = &mut app.shown {
        // on_sessions keeps the one shown on the board, and a session's
        // agents stay in it.
        let s = app.sessions.iter().find(|s| s.id == *id).unwrap();
        let now = jiff::Timestamp::now().as_second();
        let t = match agent {
            Some(name) => sessionui::Transcript::agent(s, name, now).unwrap(),
            None => sessionui::Transcript::session(s, now),
        };
        return term.draw(|f| sessionui::draw(f, &t, now, view)).map(|_| ());
    }
    let stamp = app.stamp();
    let people = match &app.view.mode {
        Mode::Typing(t) => people(&t.sets, &app.snap, &app.members, &app.slack),
        _ => Cow::default(),
    };
    let landing = land::said(&app.landings, &app.snap, &app.cfg.rules);
    let new_claude = if app.row_claude().is_some() { None } else { app.new_claude().ok().map(|(_, place)| place) };
    app.width = term.size().map_or(app.width, |s| s.width as usize);
    term.draw(|f| {
        let s = boardui::Screen {
            snap: &app.snap,
            board: &app.board,
            rules: &app.cfg.rules,
            project: &app.cfg.project,
            stamp: &stamp,
            offline: &app.unreached,
            waking: app.waking,
            error: app.error.as_deref(),
            note: app.note.as_deref(),
            doing: &app.doing,
            landing: &landing,
            people: &people,
            tickets: &app.tickets,
            briefs: &app.briefs,
            now: jiff::Timestamp::now().as_second(),
            playing: app.playing.as_ref(),
            hills: &app.hills,
            new_claude: new_claude.as_deref(),
        };
        boardui::draw(f, &s, &mut app.view);
    })?;
    Ok(())
}

/// How often the board looks at what Claude is doing.
const CLAUDE_EVERY: Duration = Duration::from_secs(2);

/// The thread that watches Claude's sessions on this repo's checkouts and
/// says when they change.
fn watch_claude(tx: Sender<Msg>) {
    std::thread::spawn(move || {
        let mut reader = claude::Reader::default();
        let mut last = vec![];
        loop {
            let found = reader.sessions(&git::worktrees());
            if found != last {
                last = found.clone();
                if tx.send(Msg::Claude(found)).is_err() {
                    return;
                }
            }
            std::thread::sleep(CLAUDE_EVERY);
        }
    });
}

/// The thread that refreshes the board, asking GitLab and, with a key,
/// Linear on a thread of its own, so a slow Linear never holds GitLab's
/// answer up, then bringing your main, and crew's, up to origin's. Each () asks
/// once; asks that pile up while one is out are answered by that one.
fn fetcher(cfg: Config, gitlab: Shared, tx: Sender<Msg>) -> Sender<()> {
    let (fetches, asked) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        while asked.recv().is_ok() {
            while asked.try_recv().is_ok() {}
            let yours = cfg.linear_key.clone().map(|key| {
                let (tx, since) = (tx.clone(), cfg.linear_since);
                std::thread::spawn(move || {
                    let answer = linear::tickets(&key, since);
                    let _ = tx.send(Msg::Tickets(answer.clone()));
                    answer
                })
            });
            let (g, mut snap) = match gitlab.get().and_then(|g| snapshot(&cfg, &g).map(|s| (g, s))) {
                Ok(answer) => answer,
                Err(e) => match tx.send(Msg::Fetched(Err(e))) {
                    Ok(()) => continue,
                    Err(_) => break,
                },
            };
            if tx.send(Msg::Fetched(Ok(snap.clone()))).is_err() {
                break;
            }
            forward_off_thread(&snap.default_branch);
            if let (Some(yours), Some(key)) = (yours, cfg.linear_key.clone()) {
                let ids = agent_ticket_ids(&cfg, &snap);
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let Ok(mut tickets) = yours.join().unwrap() else { return };
                    let ids: Vec<String> = ids.into_iter().filter(|id| tickets.iter().all(|t| !t.id.eq_ignore_ascii_case(id))).collect();
                    match linear::by_id(&key, &ids) {
                        Ok(theirs) if !theirs.is_empty() => {
                            tickets.extend(theirs);
                            let _ = tx.send(Msg::Tickets(Ok(tickets)));
                        }
                        Ok(_) => {}
                        Err(e) => {
                            let _ = tx.send(Msg::Tickets(Err(e)));
                        }
                    }
                });
            }
            let filled = fill(&cfg, &g, &mut snap).map(|()| snap.mrs.clone());
            if tx.send(Msg::Filled(filled)).is_err() {
                break;
            }
            // A cache that can't be written costs the next launch its head start, nothing more.
            let _ = cache::save(&cfg.project, &snap);
        }
    });
    fetches
}

/// The ticket ids ("AP-1733") the branches of your agents' open MRs name.
fn agent_ticket_ids(cfg: &Config, snap: &Snapshot) -> Vec<String> {
    let mut ids: Vec<String> = snap
        .mrs
        .iter()
        .filter(|m| cfg.rules.agents.contains(&m.author))
        .filter_map(|m| model::key(&m.source))
        .map(|k| k.to_uppercase())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// What the board can show a moment late, asked after it is up: the sizes
/// the cache didn't have, and which of your open threads wait on someone else.
fn fill(cfg: &Config, gl: &gitlab::GitLab, snap: &mut Snapshot) -> Result<(), String> {
    let me = snap.me.clone();
    let talking: Vec<u64> = snap.mrs.iter().filter(|m| m.author == me && m.open_threads > 0).map(|m| m.iid).collect();
    let (sized, waiting) = std::thread::scope(|s| {
        let waiting: Vec<_> = talking
            .iter()
            .map(|&iid| {
                let me = &me;
                (iid, s.spawn(move || gl.threads_waiting(&cfg.project, iid, me)))
            })
            .collect();
        let sized = gl.size(&cfg.project, &mut snap.mrs);
        // One that can't be read counts as yours to answer.
        let waiting: Vec<(u64, u32)> = waiting
            .into_iter()
            .map(|(iid, w)| (iid, w.join().ok().and_then(Result::ok).unwrap_or(0)))
            .collect();
        (sized, waiting)
    });
    for (iid, w) in waiting {
        if let Some(m) = snap.mrs.iter_mut().find(|m| m.iid == iid) {
            m.threads_waiting = w;
        }
    }
    sized
}

/// Brings your main, and crew's, up to origin's, on a thread of its own so the
/// next refresh never waits on it. One already going answers for this one.
fn forward_off_thread(main: &str) {
    static GOING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if GOING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let main = main.to_string();
    std::thread::spawn(move || {
        git::forward(Path::new("."), &main);
        swarm::forward(&main);
        GOING.store(false, std::sync::atomic::Ordering::Release);
    });
}

/// GitLab can measure an MR's newest diff from a commit off its target,
/// the branch it sat on before a rebase, and a review from that base shows
/// every change the target got since (thousands of files for a few).
/// Each such MR takes its newest diff measured from the target instead.
fn mend_bases(cfg: &Config, gl: &gitlab::GitLab, mrs: &mut [Mr]) {
    // On its target's tip base is start, and a start off the target never
    // is: head doesn't have it after the rebase.
    let suspects: Vec<usize> = (0..mrs.len()).filter(|&i| !mrs[i].start.is_empty() && mrs[i].start != mrs[i].base).collect();
    let pairs: Vec<(&str, &str)> = suspects.iter().map(|&i| (mrs[i].start.as_str(), mrs[i].target.as_str())).collect();
    let on = git::on_targets(Path::new("."), &pairs);
    let off: Vec<usize> = suspects.into_iter().zip(on).filter(|(_, on)| !on).map(|(i, _)| i).collect();
    for i in off {
        let m = &mut mrs[i];
        let Ok(versions) = gl.versions(&cfg.project, m.iid) else { continue };
        let mine: Vec<_> = versions.into_iter().filter(|v| v.head == m.head).collect();
        let pairs: Vec<(&str, &str)> = mine.iter().map(|v| (v.start.as_str(), m.target.as_str())).collect();
        let on = git::on_targets(Path::new("."), &pairs);
        if let Some(v) = mine.iter().zip(on).find(|(_, on)| *on).map(|(v, _)| v) {
            (m.base, m.start) = (v.base.clone(), v.start.clone());
        }
    }
}

/// GitLab's answer with what local git knows added (the branch you are on,
/// how old your MRs' bases are), and, with ot.deployJob set, yours that
/// merged and production doesn't have yet, with what the cache knows lent;
/// the tours it leaves nobody to read are forgotten.
fn snapshot(cfg: &Config, gl: &gitlab::GitLab) -> Result<Snapshot, String> {
    let known = cache::load(&cfg.project).unwrap_or_default();
    // Asked alongside the board, from the main the last board named.
    let guess = known.default_branch.as_str();
    let job = cfg.rules.deploy_job.as_deref().filter(|_| !guess.is_empty());
    let (board, guessed, elsewhere) = std::thread::scope(|s| {
        let guessed = job.map(|job| s.spawn(move || gl.production(&cfg.project, guess, job)));
        let elsewhere: Vec<_> = cfg.elsewhere.iter().map(|p| (p, s.spawn(move || gl.snapshot(p)))).collect();
        let board = gl.snapshot(&cfg.project);
        let elsewhere: Vec<_> = elsewhere.into_iter().map(|(p, e)| (p, e.join().unwrap())).collect();
        (board, guessed.map(|g| g.join().unwrap()), elsewhere)
    });
    let mut snap = board?;
    // A project that can't be read keeps the MRs the last board had of it.
    snap.elsewhere = elsewhere
        .into_iter()
        .filter_map(|(p, e)| Some((p.clone(), e.map(|e| e.mrs).ok().or_else(|| known.elsewhere.get(p).cloned())?)))
        .collect();
    mend_bases(cfg, gl, &mut snap.mrs);
    snap.here = git::branch();
    // A snippet that can't be read keeps the groups the last board had.
    snap.groups = gl.groups().unwrap_or(known.groups);
    let me = snap.me.clone();
    let main = snap.default_branch.clone();
    let pairs: Vec<(String, String)> = snap
        .mrs
        .iter()
        .filter(|m| m.author == me)
        .map(|m| (m.head.clone(), m.target.clone()))
        .collect();
    // Local git and GitLab at once.
    let (ages, landed) = std::thread::scope(|s| {
        let ages = s.spawn(|| git::split_ages(&pairs.iter().map(|(h, t)| (h.as_str(), t.as_str())).collect::<Vec<_>>()));
        let landed = cfg.rules.deploy_job.as_ref().map(|job| match guessed {
            Some(prod) if guess == main => (gl.merged(&cfg.project, &main), prod),
            _ => {
                let prod = s.spawn(|| gl.production(&cfg.project, &main, job));
                (gl.merged(&cfg.project, &main), prod.join().unwrap())
            }
        });
        (ages.join().unwrap(), landed)
    });
    for (m, age) in snap.mrs.iter_mut().filter(|m| m.author == me).zip(ages) {
        m.split_age = age;
    }
    // Yours that merged stay until production has them.
    if let Some((merged, prod)) = landed {
        let (merged, prod) = (merged?, prod?);
        let commits: Vec<&str> = merged.iter().map(|m| m.merge_commit.as_str()).collect();
        // Live ones too: one still had its parent's commits after it went
        // live, and b replayed them onto its squash.
        let heads_merged: Vec<(u64, &str)> = merged.iter().map(|m| (m.iid, m.head.as_str())).collect();
        // Yours on main still with one of those's own commits, which ot
        // rebases past it on its own (App::due).
        let on_main = |m: &model::Mr| m.author == me && m.reach.is_none() && m.target == main && heads_merged.iter().all(|(i, _)| *i != m.iid);
        let heads: Vec<&str> = snap.mrs.iter().filter(|m| on_main(m)).map(|m| m.head.as_str()).collect();
        let (reach, carries) = std::thread::scope(|s| {
            let carries = s.spawn(|| git::carries(Path::new("."), &main, &heads_merged, &heads));
            (git::reach(Path::new("."), &prod, &main, &commits), carries.join().unwrap())
        });
        let reach = reach?;
        for (m, c) in snap.mrs.iter_mut().filter(|m| on_main(m)).zip(carries) {
            m.carries = c;
        }
        // Read after the board, so one that merged in between is merged.
        snap.mrs.retain(|o| merged.iter().all(|m| m.iid != o.iid));
        for (m, r) in merged.into_iter().zip(reach) {
            if r != model::Reach::Live {
                snap.mrs.push(model::Mr { reach: Some(r), ..m });
            }
        }
    }
    // The last board kept lends this one what fill() will ask again.
    model::lend(&mut snap.mrs, &known.mrs, &me);
    tour::sweep(&cache::tour_dir(&cfg.project), &snap);
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::fixture;
    use write::{At, Recorder, Write};

    fn app(writer: Arc<Recorder>) -> (App, Receiver<Msg>) {
        let cfg = Config {
            host: "git.example".into(),
            project: "team/app".into(),
            rules: fixture::rules(),
            slack_token: None,
            linear_key: None,
            linear_since: None,
            elsewhere: vec![],
        };
        App::new(cfg, fixture::snapshot(), Shared::new("git.example"), writer)
    }

    /// Keys as typed, then what the writes came to.
    fn press(app: &mut App, rx: &Receiver<Msg>, keys: &[&str]) -> Vec<Msg> {
        for k in keys {
            key(app, k);
        }
        std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(200)).ok()).collect()
    }

    fn onto(app: &mut App, iid: u64) {
        while app.view.at != Some(Pick::Mr(iid)) {
            app.view.step(&app.board, 1);
        }
    }

    #[test]
    fn a_tour_is_of_every_selected_mr_or_the_cursors() {
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        let iids = |app: &App| app.picked_mrs().iter().map(|m| m.iid).collect::<Vec<_>>();
        onto(&mut app, 105);
        assert_eq!(iids(&app), [105]);
        key(&mut app, "v");
        app.view.top(&app.board);
        onto(&mut app, 102);
        key(&mut app, "v");
        let mut both = iids(&app);
        both.sort();
        assert_eq!(both, [102, 105], "the cursor has moved on to a row that isn't selected");
        for m in &mut app.snap.mrs {
            m.tour = None;
        }
        key(&mut app, "Y");
        assert!(app.view.selecting() && app.note.as_deref().is_some_and(|n| n.starts_with("no finished tour")), "with nothing to copy they stay selected");
    }

    #[test]
    fn a_ready_rebase_waits_on_its_row_until_enter_and_esc_keeps_it_there() {
        use crate::rebase::{Layer, Rebased, Said};
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        let ready = || Rebased {
            layers: vec![Layer {
                iid: 105,
                branch: "sam/retry-budget".into(),
                remote: "a1".into(),
                local: None,
                start: "a1".into(),
                new: "b2".into(),
            }],
            said: vec![Said { detail: false, text: "!105  Change 105".into() }],
            question: "rebase it?".into(),
            left_out: None,
            settled: 0,
            changed: vec![],
        };
        app.on_rebased(105, Ok(ready()));
        assert!(matches!(app.view.mode, Mode::Board), "nothing pops up");
        let row = app.doing.get(&105).unwrap();
        assert!(row.on_you && row.word == boardui::REBASE_READY);
        onto(&mut app, 105);
        key(&mut app, "enter");
        assert!(matches!(app.view.mode, Mode::Rebase { iid: 105, .. }), "enter on its row asks");
        key(&mut app, "j");
        assert!(matches!(app.view.mode, Mode::Rebase { .. }), "a stray key is not an answer");
        key(&mut app, "esc");
        assert!(matches!(app.view.mode, Mode::Board) && app.prepared.contains_key(&105), "esc keeps it for later");
        for k in ["space", "m", "b", "n"] {
            key(&mut app, k);
        }
        assert!(!app.prepared.contains_key(&105) && !app.doing.contains_key(&105), "n lets it go");
    }

    #[test]
    fn t_on_a_row_an_agent_is_at_work_on_reads_that_agent() {
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        (app.snap, app.tickets, app.sessions) = fixture::swarm();
        app.rebuild();
        onto(&mut app, 302);
        for k in ["space", "c", "t"] {
            key(&mut app, k);
        }
        assert!(matches!(&app.shown, Shown::Session { id, agent: Some(a), .. } if id == "s3" && a == "ap-2"));
    }

    #[test]
    fn a_new_claude_is_for_the_row_and_says_its_folder() {
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        onto(&mut app, 105);
        let (start, place) = app.new_claude().unwrap();
        assert_eq!(start.prompt.as_deref(), Some("Where does retry-budget stand?"), "you see one short question, by name");
        assert!(start.system.is_some_and(|p| p.starts_with("You're on MR !105")), "and it is told its MR out of sight");
        assert_eq!(start.on.as_deref(), app.snap.mr(105).map(|m| m.source.as_str()), "tied to the row");
        assert!(place.starts_with("in your checkout"), "with no clone for its ticket it runs here: {place}");
    }

    #[test]
    fn a_rows_claude_is_the_chain_agent_that_built_it_after_it_moves_on() {
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        (app.snap, app.tickets, app.sessions) = fixture::swarm();
        let chain = swarm::Chain { agent: "ap-1".into(), tickets: vec![swarm::ChainTicket { id: "AP-1".into() }], ..Default::default() };
        app.swarms = vec![swarm::Swarm { project: "P-AP-1".into(), chains: vec![chain], ..Default::default() }];
        let builder = terminal::Agent {
            name: "ap-1".into(),
            address: "crew/t9".into(),
            status: terminal::Status::Working,
            said: String::new(),
            at: 0,
            pid: None,
            branch: "sam/ap-9-next".into(),
            on: String::new(),
            shared: false,
            trouble: String::new(),
            titled: false,
        };
        app.agents = vec![builder];
        app.rebuild();
        onto(&mut app, 301);
        assert_eq!(app.row_claude().map(|a| a.name.as_str()), Some("ap-1"), "␣cc takes you to it instead of starting another");
    }

    #[test]
    fn c_on_a_projects_name_starts_its_lead() {
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        (app.snap, app.tickets, app.sessions) = fixture::swarm();
        let url = app.tickets.iter().find(|t| t.id == "AP-2").unwrap().project_url.clone();
        app.swarms = vec![swarm::Swarm { project: "P-AP-1".into(), url: url.clone(), ..Default::default() }];
        app.rebuild();
        app.view.at = Some(Pick::Project("Parser migration".into()));
        let (start, place) = app.new_claude().unwrap();
        assert_eq!((start.name.as_deref(), start.on.as_deref()), (Some("lead-p-ap-1"), Some(url.as_str())), "named and tied as the project's lead");
        assert_eq!(start.prompt.as_deref(), Some("Where does Parser migration stand?"));
        assert!(place.contains("your checkout"), "a swarm with no machine runs here: {place}");
    }

    #[test]
    fn flash_narrows_as_you_type_and_a_rows_letter_jumps_there() {
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        for k in ["s", "p", "a", "r", "s", "e", "r", "space"] {
            key(&mut app, k);
        }
        let labels = boardui::flash(&app.view, &app.board, "parser ");
        assert!(labels.len() == 2 && labels.iter().all(|(_, c)| !"ea".contains(*c)), "a letter that comes next narrows instead: {labels:?}");
        key(&mut app, "e");
        assert!(matches!(&app.view.mode, Mode::Flash { text } if text == "parser e"), "e narrows to Parser errors");
        key(&mut app, "a");
        assert_eq!(app.view.at, Some(Pick::Mr(102)), "and its letter jumps there");
        assert!(matches!(app.view.mode, Mode::Board));
    }

    #[test]
    fn flash_finds_an_mr_by_its_number() {
        let (mut app, _rx) = app(Arc::new(Recorder::default()));
        for k in ["s", "1", "0", "5", "enter"] {
            key(&mut app, k);
        }
        assert_eq!(app.view.at, Some(Pick::Mr(105)));
    }

    #[test]
    fn merge_asks_first_and_only_y_merges() {
        let rec = Arc::new(Recorder::default());
        let (mut app, rx) = app(rec.clone());
        onto(&mut app, 105);
        press(&mut app, &rx, &["space", "m", "m", "n"]);
        assert!(rec.took().is_empty(), "anything but y leaves it");
        let done = press(&mut app, &rx, &["space", "m", "m", "y"]);
        assert_eq!(
            rec.took(),
            [Write::Merge {
                iid: 105,
                head: String::new()
            }]
        );
        assert!(matches!(
            done[..],
            [Msg::Wrote {
                iid: 105,
                doing: "merging",
                result: Ok(())
            }]
        ));
        assert_eq!(
            app.doing.get(&105).map(|d| d.word.as_str()),
            Some("merging"),
            "the row says so until GitLab's next answer"
        );
    }

    #[test]
    fn your_change_left_in_the_review_is_asked_about_until_you_say() {
        let (mut app, rx) = app(Arc::new(Recorder::default()));
        let change = worktree::Change { on: "h102".into(), subject: "Sum".into(), files: vec!["f".into()] };
        app.on_checkout(None, Some(change.clone()), Some((102, "sam/sum".into())));
        assert!(matches!(&app.view.mode, Mode::Unpushed(l) if l.iid == 102 && l.change == change && l.why.is_none()));
        press(&mut app, &rx, &["x", "c", "S", "a", "y", " ", "i", "t"]);
        assert!(matches!(&app.view.mode, Mode::Message(_, text) if text == "Say it"), "a stray key is no answer; c types a message");
        press(&mut app, &rx, &["esc"]);
        assert!(matches!(app.view.mode, Mode::Unpushed(_)), "esc goes back to the question");
        press(&mut app, &rx, &["esc"]);
        assert!(matches!(app.view.mode, Mode::Board) && app.note.as_deref().is_some_and(|n| n.contains("stays in the review checkout")));
        // A try that didn't go asks again, saying why; one that did says what went.
        app.on_checkout(Some((102, Err("refused".into()))), Some(change), Some((102, "sam/sum".into())));
        assert!(matches!(&app.view.mode, Mode::Unpushed(l) if l.why.as_deref() == Some("refused")));
        app.view.mode = Mode::Board;
        app.on_checkout(Some((102, Ok("amended and pushed".into()))), None, None);
        assert_eq!(app.note.as_deref(), Some("amended and pushed"));
    }

    #[test]
    fn reviewers_are_typed_completed_and_set() {
        let rec = Arc::new(Recorder::default());
        let (mut app, rx) = app(rec.clone());
        onto(&mut app, 102);
        press(
            &mut app,
            &rx,
            &["space", "m", "a", "a", "l", "tab", ",", " ", "k", "tab", "enter"],
        );
        assert_eq!(
            rec.took(),
            [Write::Reviewers {
                iid: 102,
                names: vec!["alex".into(), "kim".into()]
            }]
        );
    }

    #[test]
    fn cc_opens_on_who_the_description_ccs_completes_from_slack_and_is_set() {
        let rec = Arc::new(Recorder::default());
        let (mut app, rx) = app(rec.clone());
        app.slack = vec!["alex@team.example".into(), "kim@team.example".into()];
        onto(&mut app, 102);
        app.on_described(102, Ok("Fixes it.\n\ncc: alex@team.example".into()));
        press(&mut app, &rx, &["k", "tab", "enter"]);
        assert_eq!(
            rec.took(),
            [Write::Description {
                iid: 102,
                text: "Fixes it.\n\ncc: alex@team.example kim@team.example".into()
            }]
        );
    }

    #[test]
    fn approving_asks_first() {
        let rec = Arc::new(Recorder::default());
        let (mut app, rx) = app(rec.clone());
        onto(&mut app, 201);
        press(&mut app, &rx, &["space", "m", "a", "esc"]);
        assert!(rec.took().is_empty());
        press(&mut app, &rx, &["space", "m", "a", "y"]);
        assert_eq!(
            rec.took(),
            [Write::Approve {
                iid: 201,
                head: String::new()
            }]
        );
    }

    #[test]
    fn approving_with_a_note_says_it_first() {
        let rec = Arc::new(Recorder::default());
        let (mut app, rx) = app(rec.clone());
        onto(&mut app, 201);
        press(&mut app, &rx, &["space", "m", "a", "m", "o", "k", "enter"]);
        assert_eq!(
            rec.took(),
            [
                Write::Comment {
                    iid: 201,
                    at: At::Mr,
                    body: "ok".into()
                },
                Write::Approve {
                    iid: 201,
                    head: String::new()
                }
            ]
        );
    }
}

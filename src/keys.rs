//! Every key ot answers to, in one table. The event loop, the footer and the
//! help screen all read it, so a key is added in one place.
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What a key does. The review's acts cross to the nvim plugin by name
/// (nvim.rs sends `format!("{:?}", act)`, and ot.lua's list_acts and
/// code_acts are keyed by it), so renaming a variant here unbinds its key
/// there without an error: rename both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Down,
    Up,
    Top,
    Bottom,
    Unfold,
    Fold,
    Link,
    /// Copy what you are on as you'd paste it: a symbol and its path from
    /// the repo root ("total in src/sum.ts"), or what the tour would raise.
    Copy,
    /// Pick a row of the review's list by name, closed ones too.
    Find,
    Web,
    Refresh,
    Review,
    /// Your own nvim, without ot's review, in the review checkout at the
    /// MR's head.
    Edit,
    /// Your shell, in the same checkout.
    Shell,
    /// Open the review with Claude's tour of the change (tour.rs).
    Tour,
    /// Forget the change's tour and have Claude tell it again.
    Retour,
    /// Go to the line of the finding you are on, its comment copied.
    CommentRaised,
    /// The tour's next and previous step.
    NextStep,
    PrevStep,
    /// Read one of Claude's sessions.
    Read,
    /// Mark the Claude on the row read, or unread again (model::Seen).
    ToggleRead,
    /// Read the agent at work on a row.
    Agent,
    /// Show one of Rex's agents in its tab, in ot's place.
    Attach,
    /// Type something to it.
    Tell,
    /// Name its Rex tab.
    Rename,
    /// Tie it to another row, picked in the finder.
    Tie,
    /// Press its stop key.
    Stop,
    /// End a Claude that isn't on a turn.
    End,
    /// Start a Claude in Rex on the row, and show its tab.
    Claude,
    /// Start a Claude in Rex on nothing in particular, and show its tab.
    OneOff,
    /// The same on the crew VM, starting the VM first when it is down.
    OnCrew,
    /// Find rows by the words anywhere in them.
    Grep,
    /// Start selecting rows from the cursor's as it moves, or stop.
    Visual,
    /// Select the cursor's row alone, or let it go, and step down.
    Mark,
    /// Copy what the selected MRs' tours raise, as one text to paste.
    CopyRaised,
    /// Let go of every selected row.
    Unselect,
    /// File the selected MRs in a group you name.
    Group,
    /// Jump to a row on the board as flash.nvim does.
    Flash,
    /// Attach again to the Claude you last attached to.
    Back,
    /// The start of the next section of the board, or of the one before.
    NextSection,
    PrevSection,
    /// The next row the last search matched, or the one before.
    NextMatch,
    PrevMatch,
    /// Open a row's ticket in Linear.
    Ticket,
    /// The music screen.
    Music,
    PlayPause,
    NextTrack,
    PrevTrack,
    SeekForward,
    SeekBack,
    Louder,
    Softer,
    Shuffle,
    /// Search YouTube.
    Search,
    PlayNow,
    PlayNext,
    Into,
    Open,
    Collapse,
    NextHunk,
    PrevHunk,
    PageDown,
    PageUp,
    LineDown,
    LineUp,
    Tab,
    Aside,
    Viewed,
    Merge,
    Rebase,
    /// Land the stack up to it (land.rs).
    Land,
    /// Fold the project a row is under down to its name.
    FoldProject,
    /// Open it again.
    UnfoldProject,
    Close,
    Ready,
    Pipeline,
    Retry,
    Reviewers,
    /// Who its description cc's.
    Cc,
    Approve,
    Submit,
    Comment,
    CommentGone,
    Reply,
    Resolve,
    Leave,
    Help,
    Quit,
}

/// Where the cursor is, which decides the keys that work. A row can be in
/// several places at once (an MR of yours that is a draft is in Board, Mr,
/// Mine and MyDraft), and a key works in any place it lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Anywhere on the board.
    Board,
    /// On any MR's row.
    Mr,
    /// On one of yours.
    Mine,
    /// On one of yours that is a draft.
    MyDraft,
    /// On one of yours whose head pipeline failed.
    MyFailed,
    /// On one of yours that merged; it leaves the board once it is live.
    MyMerged,
    /// On someone else's.
    Theirs,
    /// On an MR of another project (ot.alsoProject).
    Elsewhere,
    /// On one of Claude's sessions.
    Session,
    /// On one of your tickets that has no MR yet.
    Ticket,
    /// On an MR for one of your tickets.
    TicketMr,
    /// On a row one of Claude's agents is at work on.
    Agent,
    /// On a row Claude is at work on in a Rex terminal.
    AgentTerminal,
    /// On an agent in Rex, or the session of Claude's that is one.
    Terminal,
    /// On one that is on a turn.
    TerminalWorking,
    /// On a Claude that isn't on a turn: idle, unread, waiting on you, or
    /// stopped on an API error.
    Resting,
    /// In one, reading it.
    Transcript,
    /// On the music screen.
    Music,
    /// On a search's results there.
    Hits,
    /// On the fold of MRs not sent, while it is shut.
    FoldShut,
    /// On it while it is open.
    FoldOpen,
    /// On an MR or ticket under a project's name.
    InProject,
    /// On a project's name while it is folded.
    ProjectShut,
    /// In nvim's review, which the plugin maps: its list.
    List,
    /// And its code, which on your own MR you edit: the review's keys
    /// there are none vim edits with, so its own are under <leader>m.
    Code,
    /// Lines of the code you selected.
    Selection,
    /// On the page of Claude's tour.
    Tour,
    /// With rows selected on the board (Act::Visual, Act::Mark).
    Visual,
}

/// Every place in nvim's review, for the plugin.
/// The places the review in nvim has, whose keys it is sent; the player
/// it opens on M has the music screen's.
pub const REVIEW: &[Place] = &[Place::List, Place::Code, Place::Selection, Place::Tour, Place::Music];

pub struct Key {
    /// As name() writes a key: "j", "G", "enter", "ctrl-d".
    pub key: &'static str,
    /// The footer's one word; empty keeps it off the footer.
    pub word: &'static str,
    pub help: &'static str,
    pub on: &'static [Place],
    pub act: Act,
}

const fn k(
    key: &'static str,
    word: &'static str,
    help: &'static str,
    on: &'static [Place],
    act: Act,
) -> Key {
    Key {
        key,
        word,
        help,
        on,
        act,
    }
}

use Place::*;

pub const KEYS: &[Key] = &[
    k("j", "", "next row", &[Board, List], Act::Down),
    k("k", "", "previous row", &[Board, List], Act::Up),
    k("j", "", "next line", &[Code], Act::Down),
    k("k", "", "previous line", &[Code], Act::Up),
    k("g", "", "first row", &[Board], Act::Top),
    k("G", "", "last row", &[Board], Act::Bottom),
    k("v", "", "select this row, or let it go, for t, Y, y or m", &[Board], Act::Mark),
    k("V", "", "select rows from this one as you move, for t, Y, y or m; V again keeps them selected and stops", &[Board], Act::Visual),
    k("t", "tour", "have Claude tour every selected MR at once, in the background; they stay selected for Y", &[Visual], Act::Tour),
    k("Y", "findings", "copy what the selected MRs' tours raise, as one text to paste to a Claude", &[Visual], Act::CopyRaised),
    k("y", "copy", "copy the selected rows' links, one a line", &[Visual], Act::Copy),
    k("m", "group", "file the selected MRs in a group you name", &[Visual], Act::Group),
    k("esc", "stop", "let go of every selected row", &[Visual], Act::Unselect),
    k("enter", "open", "open the review, on Claude's tour if it has one; on a row whose rebase is ready, see it and say y", &[Mr], Act::Review),
    k("<leader>mt", "tour", "have Claude tour the change in the background, what it does, then its code in the order it runs; enter opens it; with rows selected, every MR of them", &[Mr], Act::Tour),
    k("<leader>mT", "retour", "throw away the change's tour and have Claude tour it again, with today's prompt; with rows selected, every MR of them", &[Mr], Act::Retour),
    k("n", "", "the tour's next step", &[List], Act::NextStep),
    k("p", "", "the tour's previous step", &[List], Act::PrevStep),
    k("n", "next step", "the next step", &[Tour], Act::NextStep),
    k("p", "previous", "the step before", &[Tour], Act::PrevStep),
    k("enter", "its code", "into the file, at the step you are reading", &[Tour], Act::Into),
    k("c", "comment it", "into the file at the finding you are on, with Claude's comment on it copied to paste", &[Tour], Act::CommentRaised),
    k("q", "", "back to the board", &[Tour], Act::Leave),
    k("<leader>mn", "", "back to the tour, at its next step", &[Code], Act::NextStep),
    k("<leader>mp", "", "back to the tour, at the step you came from", &[Code], Act::PrevStep),
    k("<leader>ct", "read", "read what the Claude says and does", &[Session], Act::Read),
    k("<leader>ct", "read", "read what the Claude on it says and does", &[Agent], Act::Agent),
    k("i", "attach", "show the Claude on it in its Rex tab, in ot's place; Rex's Navigate Back comes back", &[AgentTerminal, Terminal], Act::Attach),
    k("<leader>cs", "tell", "type something to it; enter sends it", &[Terminal], Act::Tell),
    k("<leader>ce", "rename", "name it, here and in Rex's sidebar; an empty name goes back to Claude's own", &[AgentTerminal, Terminal], Act::Rename),
    k("<leader>cm", "move", "move it to another MR, ticket or project, picked by name, as when it starts on a row; it stays there until moved again", &[AgentTerminal, Terminal], Act::Tie),
    k("<leader>cx", "stop", "press its stop key, once you say y", &[TerminalWorking], Act::Stop),
    k("<leader>cx", "end", "end it, once you say y; its conversation stays, so claude --resume brings it back", &[Resting], Act::End),
    k("<leader>lo", "open", "open the ticket it is for in Linear", &[TicketMr], Act::Ticket),
    k("j", "", "down a line", &[Transcript], Act::Down),
    k("k", "", "up a line", &[Transcript], Act::Up),
    k(
        "ctrl-d",
        "",
        "down half a screen",
        &[Transcript],
        Act::PageDown,
    ),
    k("ctrl-u", "", "up half a screen", &[Transcript], Act::PageUp),
    k("g", "", "the start", &[Transcript], Act::Top),
    k(
        "G",
        "end",
        "the end, and stay with it",
        &[Transcript],
        Act::Bottom,
    ),
    k("q", "back", "back to the board", &[Transcript], Act::Leave),
    k(
        "M",
        "",
        "music: what cliamp is playing",
        &[Board, List, Code, Music],
        Act::Music,
    ),
    k(
        "space",
        "pause|play",
        "pause, or play again",
        &[Music],
        Act::PlayPause,
    ),
    k("n", "next", "the next track", &[Music], Act::NextTrack),
    k(
        "p",
        "previous",
        "the track before",
        &[Music],
        Act::PrevTrack,
    ),
    k("right", "", "10 seconds on", &[Music], Act::SeekForward),
    k("l", "seek", "10 seconds on", &[Music], Act::SeekForward),
    k("left", "", "10 seconds back", &[Music], Act::SeekBack),
    k("h", "", "10 seconds back", &[Music], Act::SeekBack),
    k("+", "louder", "2 dB louder", &[Music], Act::Louder),
    k("=", "", "2 dB louder", &[Music], Act::Louder),
    k("-", "softer", "2 dB softer", &[Music], Act::Softer),
    k("s", "shuffle", "shuffle, or not", &[Music], Act::Shuffle),
    k("/", "search", "search YouTube", &[Music], Act::Search),
    k("q", "back", "back to the board", &[Music], Act::Leave),
    k("j", "", "next result", &[Hits], Act::Down),
    k("k", "", "previous result", &[Hits], Act::Up),
    k("enter", "play", "play it now", &[Hits], Act::PlayNow),
    k(
        "a",
        "play next",
        "play it after this",
        &[Hits],
        Act::PlayNext,
    ),
    k("esc", "back", "back to the player", &[Hits], Act::Leave),
    k("q", "", "back to the player", &[Hits], Act::Leave),
    k(
        "enter",
        "open",
        "show the MRs nobody was asked to review",
        &[FoldShut],
        Act::Unfold,
    ),
    k(
        "enter",
        "close",
        "fold them away again",
        &[FoldOpen],
        Act::Fold,
    ),
    k("enter", "code", "into the code", &[List], Act::Into),
    k("/", "find", "find a symbol by name, closed ones too, and land on it", &[List], Act::Find),
    k(
        "l",
        "open",
        "open a symbol to what it uses",
        &[List],
        Act::Open,
    ),
    k(
        "h",
        "",
        "close a symbol, or the one it is under",
        &[List],
        Act::Collapse,
    ),
    k(
        "]",
        "hunk",
        "next hunk of this symbol; stops at its last",
        &[List, Code],
        Act::NextHunk,
    ),
    k(
        "[",
        "",
        "previous hunk of this symbol; stops at its first",
        &[List, Code],
        Act::PrevHunk,
    ),
    k(
        "ctrl-d",
        "",
        "scroll the code down",
        &[List, Code],
        Act::PageDown,
    ),
    k(
        "ctrl-u",
        "",
        "scroll the code up",
        &[List, Code],
        Act::PageUp,
    ),
    k("ctrl-e", "", "scroll the code down a line", &[List], Act::LineDown),
    k("ctrl-y", "", "scroll the code up a line", &[List], Act::LineUp),
    k("tab", "", "symbols or files", &[List], Act::Tab),
    k(
        "t",
        "",
        "show or hide tests and generated files",
        &[List],
        Act::Aside,
    ),
    k(
        "v",
        "viewed",
        "mark the row viewed, or not",
        &[List],
        Act::Viewed,
    ),
    k(
        "<leader>mm",
        "merge",
        "merge it, now or once its pipeline passes and it's approved, once you say y",
        &[Mine],
        Act::Merge,
    ),
    k(
        "<leader>mb",
        "rebase",
        "rebase it here with the stack it is in, Claude settling conflicts; pushed once you see it and say y",
        &[Mine],
        Act::Rebase,
    ),
    k(
        "<leader>mR",
        "ready",
        "mark it ready and start a pipeline, once you say y",
        &[MyDraft],
        Act::Ready,
    ),
    k(
        "<leader>mr",
        "retry",
        "retry its failed jobs",
        &[MyFailed],
        Act::Retry,
    ),
    k(
        "<leader>mp",
        "pipeline",
        "start a new pipeline",
        &[Mine],
        Act::Pipeline,
    ),
    k(
        "<leader>ml",
        "land",
        "land it and the MRs under it, one at a time, each once the one below is live in production; again stops it",
        &[Mine],
        Act::Land,
    ),
    k(
        "<leader>ma",
        "reviewers",
        "change who reviews it",
        &[Mine],
        Act::Reviewers,
    ),
    k(
        "<leader>mc",
        "cc",
        "change who its description cc's, from your Slack; until it is live in production",
        &[Mine, MyMerged],
        Act::Cc,
    ),
    k(
        "<leader>mx",
        "close",
        "close it, once you say y",
        &[Mine],
        Act::Close,
    ),
    k("z", "fold", "fold its project down to its name", &[InProject], Act::FoldProject),
    k("z", "unfold", "open the project again", &[ProjectShut], Act::UnfoldProject),
    k("<leader>ma", "approve", "approve it, once you say how", &[Theirs], Act::Approve),
    k("A", "approve", "approve it, once you say how", &[List], Act::Approve),
    k(
        "S",
        "submit",
        "finish the review: send your drafts and a comment, not approving",
        &[List],
        Act::Submit,
    ),
    k(
        "<leader>mc",
        "comment",
        "comment on this line; on your draft, change it (saved empty, it goes)",
        &[Code],
        Act::Comment,
    ),
    k(
        "<leader>mc",
        "",
        "comment on the lines selected",
        &[Selection],
        Act::Comment,
    ),
    k(
        "<leader>mc",
        "comment",
        "comment on the code line you are on, else on the step's line; outside a step, on the MR",
        &[Tour],
        Act::Comment,
    ),
    k(
        "<leader>mC",
        "",
        "comment on the removed lines just above this one",
        &[Code],
        Act::CommentGone,
    ),
    k(
        "<leader>mr",
        "reply",
        "reply to the thread on this line",
        &[Code],
        Act::Reply,
    ),
    k(
        "<leader>mx",
        "resolve",
        "resolve the thread on this line, or reopen it",
        &[Code],
        Act::Resolve,
    ),
    k("<leader>my", "link", "copy the MR's link", &[Mr], Act::Link),
    k("<leader>ly", "link", "copy the ticket's link", &[Ticket], Act::Link),
    k(
        "y",
        "",
        "copy the symbol and its path from the repo root: \"total in src/sum.ts\"",
        &[List],
        Act::Copy,
    ),
    k("<leader>my", "copy", "copy every flag and question to raise, under the MR's number", &[Tour], Act::Copy),
    k("<leader>mw", "web", "open the MR in the browser", &[Mr], Act::Web),
    k("enter", "open", "open the MR in the browser: its project isn't this checkout", &[Elsewhere], Act::Web),
    k("<leader>mv", "nvim", "your own nvim, without the review, in ot's review checkout at the MR's head", &[Mr], Act::Edit),
    k("<leader>ms", "shell", "your shell in ot's review checkout at the MR's head; exit comes back", &[Mr], Act::Shell),
    k("w", "web", "open the MR in the browser", &[List], Act::Web),
    k("ctrl-\\", "claude", "show the MR's Claude, the one ␣cc takes you to, in its Rex tab; Rex's Navigate Back comes back to the review", &[List, Code, Tour], Act::Attach),
    k("<leader>lo", "open", "open the ticket in Linear", &[Ticket], Act::Web),
    k(
        "u",
        "",
        "ask GitLab now; it also asks on its own, and when you come back",
        &[Board],
        Act::Refresh,
    ),
    k("?", "", "these keys", &[Board, List, Code], Act::Help),
    k("q", "", "back to the board", &[List, Code], Act::Leave),
    k("q", "", "quit", &[Board], Act::Quit),
    k("r", "un/read", "mark the Claude on it read, or unread again; coming back from one marks it read", &[Session, Terminal, Agent, AgentTerminal], Act::ToggleRead),
    k("<leader>cc", "on this row", "the row's Claude: the one on it or on its swarm chain, else a new one told this row's MR, ticket or project; the panel says which folder", &[Board], Act::Claude),
    k("<leader>cn", "one-off", "start a one-off Claude in your checkout, tied to no row, and attach", &[Board], Act::OneOff),
    k("<leader>cr", "on crew", "a new Claude on the crew VM, tied to this MR, ticket or project so it shows under it, even when it has one already (␣cc reaches that one); on any other row a one-off in crew's ~/project; with the VM down, wake it first", &[Board], Act::OnCrew),
    k("s", "", "jump as flash does: type a name, then the letter on the row you want", &[Board], Act::Flash),
    k("ctrl-\\", "", "back to the Claude you last attached to; ctrl+\\ there comes back", &[Board], Act::Back),
    k("<leader>sf", "find", "find a row by name, fuzzily, folded ones too, or something the cursor's row does", &[Board], Act::Find),
    k("<leader>sg", "grep", "find rows by words anywhere in them, every Claude's whole transcript too", &[Board], Act::Grep),
    k("]", "", "the next section: main, a project, Claude's list, not sent", &[Board], Act::NextSection),
    k("[", "", "the section before", &[Board], Act::PrevSection),
    k("n", "", "the next row the last search matched", &[Board], Act::NextMatch),
    k("N", "", "the row before it the last search matched", &[Board], Act::PrevMatch),
];

/// A key press as the table writes it.
pub fn name(ev: &KeyEvent) -> String {
    let base = match ev.code {
        KeyCode::Char(' ') => "space".into(),
        // Some terminals send ctrl+\ as the ctrl+4 it shares a code with.
        KeyCode::Char('4') if ev.modifiers.contains(KeyModifiers::CONTROL) => "\\".into(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        _ => return String::new(),
    };
    if ev.modifiers.contains(KeyModifiers::CONTROL) {
        format!("ctrl-{base}")
    } else {
        base
    }
}

/// A key typed into `text`: a letter, space or backspace. Whether it
/// changed anything.
pub fn edit(text: &mut String, key: &str) -> bool {
    match key {
        "backspace" => text.pop().is_some(),
        "space" => {
            text.push(' ');
            true
        }
        c if c.chars().count() == 1 => {
            text.push_str(c);
            true
        }
        _ => false,
    }
}

fn applies(k: &Key, at: &[Place]) -> bool {
    k.on.iter().any(|p| at.contains(p))
}

/// The board's leader, which space types: a key under it is written
/// "<leader>mm", and the menu (next) shows what can follow.
pub const LEADER: &str = "<leader>";

/// The leader's groups, by what follows it, and the menu's word for each.
const GROUPS: &[(&str, &str)] = &[("<leader>c", "claude"), ("<leader>m", "MR"), ("<leader>l", "ticket"), ("<leader>s", "search")];

/// What can follow `typed` where the cursor is, for the menu: each next
/// key once, with a group's name or a key's word, and whether it opens a
/// group rather than doing something.
pub fn next(typed: &str, at: &[Place]) -> Vec<(String, &'static str, bool)> {
    let mut out: Vec<(String, &'static str, bool)> = vec![];
    let typed = presses(typed);
    for k in KEYS.iter().filter(|k| applies(k, at)) {
        let all = presses(k.key);
        if all.len() <= typed.len() || all[..typed.len()] != typed[..] {
            continue;
        }
        let step = all[typed.len()].to_string();
        if out.iter().any(|(s, ..)| *s == step) {
            continue;
        }
        let deeper = format!("{}{step}", typed.concat());
        let group = GROUPS.iter().find(|(g, _)| *g == deeper).filter(|_| all.len() > typed.len() + 1);
        out.push(match group {
            Some((_, name)) => (step, *name, true),
            None => (step, k.word, false),
        });
    }
    out
}

/// The presses a key is typed with: a named key ("enter", "ctrl-d") is one;
/// under the leader, the leader, then space or one character each.
fn presses(key: &str) -> Vec<&str> {
    let Some(mut rest) = key.strip_prefix(LEADER) else {
        return vec![key];
    };
    let mut out = vec![LEADER];
    while !rest.is_empty() {
        let n = if rest.starts_with("space") { "space".len() } else { rest.chars().next().map_or(1, char::len_utf8) };
        out.push(&rest[..n]);
        rest = &rest[n..];
    }
    out
}

/// A key as the screen shows it, the leader as ␣.
pub fn shown(key: &str) -> String {
    key.replace(LEADER, "␣").replace("space", "␣")
}

/// The key that does `act` in one of the places `at`, as the screen shows
/// it, so what the board says to press stays the key that does it.
pub fn of(act: Act, at: &[Place]) -> String {
    KEYS.iter().find(|k| k.act == act && applies(k, at)).map_or_else(String::new, |k| shown(k.key))
}

/// What a key does where the cursor is. Two rows can share a key in places
/// that are never both true (enter on an MR, enter on the fold); where they
/// could be, the first row in the table wins.
pub fn act(key: &str, at: &[Place]) -> Option<Act> {
    KEYS.iter()
        .find(|k| k.key == key && applies(k, at))
        .map(|k| k.act)
}

/// The keys the footer offers where the cursor is.
pub fn footer(at: &[Place]) -> impl Iterator<Item = &'static Key> + '_ {
    KEYS.iter()
        .filter(move |k| !k.word.is_empty() && applies(k, at))
}

/// The keys the help screen lists, given every place on a screen.
pub fn help(places: &[Place]) -> impl Iterator<Item = &'static Key> + '_ {
    KEYS.iter().filter(move |k| applies(k, places))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_opens_a_menu_of_what_can_follow_where_the_cursor_is() {
        let mine = [Place::Board, Place::Mr, Place::Mine];
        let top = next(LEADER, &mine);
        assert!(top.contains(&("m".into(), "MR", true)) && top.contains(&("c".into(), "claude", true)), "{top:?}");
        assert!(!top.iter().any(|(k, ..)| k == "l"), "no ticket, no ticket group: {top:?}");
        assert!(next("<leader>m", &mine).contains(&("m".into(), "merge", false)), "merge does something");
        assert_eq!(act("<leader>mm", &mine), Some(Act::Merge));
        assert_eq!(shown("<leader>mm"), "␣mm");
        assert!(!top.iter().any(|(k, ..)| k == "space"), "␣␣ does nothing: {top:?}");
        assert_eq!(act("s", &mine), Some(Act::Flash));
        assert_eq!(shown("<leader>space"), "␣␣");
        assert!(next("<leader>sp", &mine).is_empty(), "s then p isn't the start of space");
        assert!(next("e", &mine).is_empty(), "nor e the start of enter");
    }
}

//! A tour of an MR's change, which Claude writes from the diff, reading
//! the rest of the repository as it needs: what the change does, the
//! situations that now end differently, a walk through the code in the
//! order it runs, and what to raise with the author, each thing proven
//! before it is said. Each step of the walk is a line the change touched
//! and what the code does there, and the review shows it as a page read
//! from top to bottom, each step over its own code (ot.lua). It is a way
//! in, not coverage: the list still counts what you have viewed.
use crate::ask;
use crate::model::{self, Mr, Snapshot, Toured};
use crate::review::{File, Mark, Review};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, PartialEq)]
pub struct Tour {
    pub summary: String,
    pub cases: Vec<Case>,
    pub steps: Vec<Step>,
    /// Claude is still writing the walk.
    pub writing: bool,
    /// What to raise with the author, worst first; most changes have none.
    /// None while Claude is still checking.
    pub findings: Option<Vec<Finding>>,
}

/// Something to raise with the author, which Claude checked before saying.
#[derive(Debug, PartialEq)]
pub struct Finding {
    pub severity: Severity,
    pub kind: Kind,
    /// The section of the review rules it breaks ("3.7"); empty for none.
    pub section: String,
    /// Where, the lines that show it, its name and what it is.
    pub at: Step,
    /// The smallest fix or simpler design; none for a question.
    pub instead: String,
    /// What Claude ran or read that shows it.
    pub proof: String,
    /// The comment the reviewer would leave the author on it, in the
    /// reviewer's voice; empty in a tour told before it had one.
    pub comment: String,
}

/// Worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// It goes wrong for someone, in a case Claude can name.
    Bug,
    /// Complexity the change adds that it didn't need.
    Design,
    /// A choice only the author can explain.
    Question,
}

/// How much a finding matters, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    /// A reviewer would hold their approval for it.
    Blocking,
    NonBlocking,
    Nit,
}

/// A situation the change ends differently.
#[derive(Debug, PartialEq)]
pub struct Case {
    pub when: String,
    pub before: String,
    pub now: String,
}

#[derive(Debug, PartialEq)]
pub struct Step {
    pub file: usize,
    /// On the new side.
    pub line: u32,
    /// The lines of the new file Claude would have you read with it, first
    /// and last; 0 in a tour told before steps had them.
    pub from: u32,
    pub to: u32,
    /// A few words for what happens there; none in a tour told before
    /// steps had them.
    pub title: String,
    pub says: String,
}

impl Finding {
    /// Its kind, the section it breaks, how much it matters and its name,
    /// in one line; a question is for the MR's `author`.
    pub fn heading(&self, author: &str) -> String {
        let kind = match self.kind {
            Kind::Bug => "✗ Bug".to_string(),
            Kind::Design => "⚑ Design".to_string(),
            Kind::Question => format!("? Ask {author}"),
        };
        let section = if self.section.is_empty() { String::new() } else { format!("§{}", self.section) };
        let severity = match self.severity {
            Severity::Blocking => "blocking",
            Severity::NonBlocking => "non-blocking",
            Severity::Nit => "nit",
        };
        [kind.as_str(), &section, severity, &self.at.title].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ")
    }
}

/// What `mr`'s tour raised, whole and under its number, to paste to its
/// author or a Claude. Not led by !, which a Claude prompt takes as a shell
/// command.
pub fn to_raise(mr: &Mr, r: &Review, findings: &[Finding]) -> String {
    let mut out = vec![format!("MR !{} {}", mr.iid, mr.title)];
    for f in findings {
        out.extend([String::new(), f.heading(&mr.author), format!("{}:{}", r.files[f.at.file].path, f.at.line), f.at.says.clone()]);
        let more = [("→ ", &f.instead), ("checked  ", &f.proof), ("say  ", &f.comment)];
        out.extend(more.into_iter().filter(|(_, text)| !text.is_empty()).map(|(lead, text)| format!("{lead}{text}")));
    }
    out.join("\n")
}

/// What a Claude is asked of your own MRs' findings: every one is proven,
/// but few need a fix.
const TRIAGE: &str = "Triage these, don't just confirm them. Fix every blocking finding and every real bug. Fix a design finding or nit only if the fix removes code or is a few lines. For the rest, give me one line on why not. Answer the questions from code or data. Reread the whole diff, then push once.";

/// Each MR's `to_raise`, and whether the MR is yours, as one text: yours
/// first, then the ask to triage them, so it never covers someone else's.
pub fn paste(raised: Vec<(bool, String)>) -> String {
    let (mine, theirs): (Vec<_>, Vec<_>) = raised.into_iter().partition(|(mine, _)| *mine);
    let triage = (!mine.is_empty()).then(|| TRIAGE.to_string());
    mine.into_iter().map(|(_, text)| text).chain(triage).chain(theirs.into_iter().map(|(_, text)| text)).collect::<Vec<_>>().join("\n\n")
}

const WALK_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["summary","cases","steps"],"properties":{"summary":{"type":"string"},"cases":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["when","before","now"],"properties":{"when":{"type":"string"},"before":{"type":"string"},"now":{"type":"string"}}}},"steps":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["path","line","from","to","title","says"],"properties":{"path":{"type":"string"},"line":{"type":"integer"},"from":{"type":"integer"},"to":{"type":"integer"},"title":{"type":"string"},"says":{"type":"string"}}}}}}"#;

const CHECK_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["findings"],"properties":{"findings":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["severity","kind","section","path","line","from","to","title","says","instead","proof","comment"],"properties":{"severity":{"enum":["blocking","non-blocking","nit"]},"kind":{"enum":["bug","design","question"]},"section":{"type":"string"},"path":{"type":"string"},"line":{"type":"integer"},"from":{"type":"integer"},"to":{"type":"integer"},"title":{"type":"string"},"says":{"type":"string"},"instead":{"type":"string"},"proof":{"type":"string"},"comment":{"type":"string"}}}}}}"#;

/// Where in a tour's run Claude writes the walk, which reads only the diff
/// and so lands first, and where it checks what to raise, at the same time.
const WALK: &str = "walk";
const CHECK: &str = "check";

/// What Claude may use to check what it says: git's reading commands, run
/// in ot's own checkout against the change's commits, and the web for what
/// a vendor does. Nothing it runs writes.
const TOOLS: &str = "Bash,WebFetch,WebSearch";
const ALLOWED: &[&str] = &[
    "Bash(git show:*)",
    "Bash(git grep:*)",
    "Bash(git log:*)",
    "Bash(git diff:*)",
    "Bash(git blame:*)",
    "Bash(git ls-tree:*)",
    "Bash(grep:*)",
    "Bash(head:*)",
    "Bash(wc:*)",
    "Bash(sort:*)",
    "WebFetch",
    "WebSearch",
];

/// The unchanged lines Claude sees either side of a hunk, fewest last:
/// a change too big to read with the first is read with the next.
const CONTEXTS: [usize; 3] = [10, 3, 0];

/// More than Claude reads in one turn.
const MOST: usize = 400_000;

/// The MRs `mr` is stacked with, so Claude reads its change as one layer:
/// the one it is on, and the open ones on it.
#[derive(Clone, Debug, Default)]
pub struct Stack {
    pub under: Option<Mr>,
    pub over: Vec<Mr>,
}

impl Stack {
    pub fn of(snap: &Snapshot, was_on: &HashMap<u64, u64>, mr: &Mr) -> Stack {
        Stack { under: model::under(snap, was_on, mr).cloned(), over: model::over(snap, was_on, mr).into_iter().cloned().collect() }
    }

    fn all(&self) -> impl Iterator<Item = &Mr> {
        self.under.iter().chain(&self.over)
    }
}

/// The tour of `mr`'s change `r`, as Claude tells it from the title, the
/// `description`, the `stack` it is in and the diff, reading the
/// repository as it needs. While it writes, `told` hears the tour as far
/// as it has got. Its answer is kept in `run`, so a change is told once:
/// asked for again while Claude is still at it, by this ot or a later one,
/// this hears that same asking. What it raised is kept in `raised`, so the
/// tour of the MR's next head raises only what is still worth a round.
pub fn read(mr: &Mr, description: &str, stack: &Stack, r: &Review, run: &Path, raised: &Path, told: &mut dyn FnMut(&Tour)) -> Result<Tour, String> {
    let last = Raised::load(raised).filter(|last| last.head != mr.head && crate::git::have(&[&last.base, &last.head]));
    let said = match kept(run) {
        Some(said) => said,
        None => {
            let listings = CONTEXTS.map(|context| listing(r, context));
            if listings[0].is_empty() {
                return Err("nothing to tour: only tests, generated files or removed ones changed".into());
            }
            let Some(listing) = listings.into_iter().find(|l| l.len() <= MOST) else {
                return Err("too big a change for Claude to tour in one read, even as bare hunks".into());
            };
            let team_rules = review_rules();
            // So the check can read the stack's other changes; one it can't
            // fetch it just can't read.
            for m in stack.all().filter(|m| !crate::git::have(&[&m.base, &m.head])) {
                let _ = crate::git::fetch_mr(m.iid);
            }
            let (walk_run, check_run) = (run.join(WALK), run.join(CHECK));
            for dir in [&walk_run, &check_run] {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::thread::scope(|s| {
                let checked = s.spawn(|| ask::hearing("opus", Path::new("."), &check_run, TOOLS, ALLOWED, CHECK_SCHEMA, &prompt(mr, description, &stacked(stack, true), &listing, &checks(mr, team_rules.as_deref(), last.as_ref())), &mut |_| {}));
                let (mut written, mut steps) = (String::new(), 0);
                let walk = ask::hearing("opus", Path::new("."), &walk_run, "", &[], WALK_SCHEMA, &prompt(mr, description, &stacked(stack, false), &listing, WALKS), &mut |event| {
                    let Some(more) = event["event"]["delta"]["partial_json"].as_str() else {
                        return;
                    };
                    written.push_str(more);
                    let so_far = Tour { writing: true, ..tour(r, &whole(&written)) };
                    if so_far.steps.len() > steps {
                        steps = so_far.steps.len();
                        told(&so_far);
                    }
                });
                let mut said = walk.inspect_err(|_| ask::stop(&check_run))?;
                told(&tour(r, &said));
                said["findings"] = checked.join().map_err(|_| "Claude's check stopped".to_string())??["findings"].take();
                Ok::<Value, String>(said)
            })?
        }
    };
    let tour = tour(r, &said);
    if tour.steps.is_empty() {
        return Err("Claude's tour named no line of the change".into());
    }
    Raised::keep(raised, mr, last, &said["findings"])?;
    Ok(tour)
}

/// What an MR's tours have raised so far, as of the last head toured.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Raised {
    base: String,
    head: String,
    /// As the check said them, every round's.
    findings: Vec<Value>,
}

impl Raised {
    fn load(at: &Path) -> Option<Raised> {
        serde_json::from_slice(&std::fs::read(at).ok()?).ok()
    }

    /// Adds `findings` to those of the rounds before, `last`. A tour opened
    /// again adds nothing.
    fn keep(at: &Path, mr: &Mr, last: Option<Raised>, findings: &Value) -> Result<(), String> {
        if Raised::load(at).is_some_and(|kept| kept.head == mr.head) {
            return Ok(());
        }
        let mut all = last.map_or(Vec::new(), |last| last.findings);
        all.extend(findings.as_array().into_iter().flatten().cloned());
        let now = Raised { base: mr.base.clone(), head: mr.head.clone(), findings: all };
        crate::cache::write(at, &serde_json::to_vec(&now).map_err(|e| e.to_string())?)
    }
}

/// Whether Claude was asked for the tour kept in `run` and hasn't failed,
/// so a review opened on the change shows it.
pub fn told(run: &Path) -> bool {
    kept(run).is_some() || ask::asked(&run.join(WALK))
}

/// What the tour kept in `run` raises on the change `r`, worst first; none
/// until Claude has checked it.
pub fn findings(r: &Review, run: &Path) -> Option<Vec<Finding>> {
    tour(r, &kept(run).or_else(|| ask::said(&run.join(CHECK)))?).findings
}

/// Where `mr`'s tour stands among the `tours`: Claude at it, or told
/// whole and read once its mark is among the `viewed`. None when it failed
/// or nobody asked.
pub fn stand(tours: &Path, mr: &Mr, viewed: &HashSet<String>) -> Option<Toured> {
    let run = run(tours, mr);
    let (walk, check) = (run.join(WALK), run.join(CHECK));
    if kept(&run).is_some() || (ask::answered(&walk) && ask::answered(&check)) {
        Some(if viewed.contains(&mark(mr)) { Toured::Read } else { Toured::Unread })
    } else {
        (ask::answering(&walk) || ask::answering(&check)).then_some(Toured::Telling)
    }
}

/// What the review keeps among v's marks once its page has shown `mr`'s
/// tour whole: by base and head, as the run is, so a push is a new tour.
pub fn mark(mr: &Mr) -> String {
    format!("tour#{}-{}", mr.base, mr.head)
}

/// Where `mr`'s tour is told and kept among the `tours`: a run per base
/// and head, so a change that moves is told again.
pub fn run(tours: &Path, mr: &Mr) -> PathBuf {
    tours.join(format!("{}-{}", mr.base, mr.head))
}

/// Forgets `mr`'s tour among the `tours` and what its tours have `raised`,
/// stopping a Claude still telling it, so the next asking tells it fresh.
pub fn forget(tours: &Path, raised: &Path, mr: &Mr) {
    let _ = std::fs::remove_file(raised);
    let run = run(tours, mr);
    ask::stop(&run.join(WALK));
    ask::stop(&run.join(CHECK));
    let _ = std::fs::remove_dir_all(run);
}

/// Forgets the `tours` nobody will read again, as `snap` has the board:
/// their MR merged, closed or moved since, or you approved it. A Claude
/// still telling one is stopped.
pub fn sweep(tours: &Path, snap: &Snapshot) {
    let wanted: HashSet<PathBuf> = snap.mrs.iter().filter(|m| m.reach.is_none() && !m.approved_by.contains(&snap.me)).map(|m| run(tours, m)).collect();
    for told in std::fs::read_dir(tours).into_iter().flatten().flatten() {
        if !wanted.contains(&told.path()) {
            ask::stop(&told.path().join(WALK));
            ask::stop(&told.path().join(CHECK));
            let _ = std::fs::remove_dir_all(told.path());
        }
    }
}

/// What Claude said in `run` before ot kept its whole stream there,
/// unless it failed or was told before it checked what it raised (it had
/// no findings then).
fn kept(run: &Path) -> Option<Value> {
    let all: Value = serde_json::from_slice(&std::fs::read(run.join("claude.json")).ok()?).ok()?;
    (all["is_error"] != true && all["structured_output"]["findings"].is_array()).then(|| all["structured_output"].clone())
}

/// An answer still being `written`, as far as its last finished case or
/// step; null before the first.
fn whole(written: &str) -> Value {
    let end = written.rfind('}').map_or(0, |i| i + 1);
    serde_json::from_str(&format!("{}]}}", &written[..end])).unwrap_or(Value::Null)
}

/// The change as Claude reads it: each source file's hunks with the lines
/// round them, every line still there under its number in the new file.
/// A line that only moved reads as unchanged, as the review draws it.
fn listing(r: &Review, context: usize) -> String {
    let mut out = String::new();
    for f in r.files.iter().filter(|f| !f.aside() && f.readable && !f.gone() && !f.hunks.is_empty()) {
        out.push_str(&format!("\n== {}{}\n", f.path, if f.status == 'A' { " (a new file)" } else { "" }));
        let mut end = 0;
        for h in &f.hunks {
            let from = h.start.saturating_sub(context).max(end);
            if from > end {
                out.push_str("       …\n");
            }
            end = (h.end + context).min(f.lines.len()).max(end);
            for l in &f.lines[from..end] {
                match (l.mark, l.moved) {
                    (Mark::Del, true) => {}
                    (Mark::Del, false) => out.push_str(&format!("       - {}\n", l.text)),
                    (Mark::Add, false) => out.push_str(&format!("{:>6} + {}\n", l.new, l.text)),
                    _ => out.push_str(&format!("{:>6}   {}\n", l.new, l.text)),
                }
            }
        }
    }
    out
}

/// What the walk is asked: the tour's first three parts, from the diff
/// alone, so it lands quickly.
const WALKS: &str = "Write a reviewer's tour of a merge request.\n\n\
The reviewer reads your tour from top to bottom before they review, in their editor, and when they finish it they should understand the change: what the code now does, for whom it behaves differently, and what to raise with its author. Under each step of your walk they see the code around the line you name, so your words and the code are read together.\n\n\
You have only the change below, and nothing to run, so say only what it shows.\n\n\
The tour has three parts.\n\n\
`summary` is two or three sentences on what the change does and why, for someone who knows the product but hasn't seen this code.\n\n\
`cases` are the situations that now end differently. Each has `when`, the situation in plain words (\"A team has no follow-up messages set up\"), `before`, what happened then, and `now`, what happens. One short sentence each. List only real differences in what the code does or what someone sees, the ones a reviewer would want to know before reading any code, and never more than four: fold small ones of a kind into one. A change that only moves or renames things has none, and the list is empty.\n\n\
`steps` are the walk through the code, in the order it runs: where the changed code is entered first, a caller before what it calls, and something a step relies on (a type, a column, a setting) just before the step that uses it. A step says what the code does at its line when it runs: what comes in, what it decides, what it hands on. Say what the code does, not what was edited: \"Each branch is built here from the walked flow, and only its messages are kept\" and not \"the metadata field is removed\". Where a step is the place one of your cases is decided, say so. Say why when the description or the code tells you. Leave out anything to raise with the author: someone else checks for that.\n\n\
A step's `title` is what happens there in a few words, the way a chapter is named: \"The live config is fetched\", \"Only accounts with the scope ask for plans\". No file or function names in it.\n\n\
Write the way a teammate would talk someone through it at their desk: plain sentences, a plain word where a variable's name isn't needed, no praise and no judging. Two or three sentences a step. Put a name from the code in `backticks`.\n\n\
A step is for something the reviewer has to understand or decide. Imports, renames, formatting and lines that only moved get none, and several edits that do one thing are one step, on the line that shows it best. Fewer is better: two to five steps for a change under a hundred lines, never more than twelve.\n\n\
`path` is a file's path exactly as its == header has it. `line` is the number in front of a line marked +; where lines were only removed (marked -, no number), it is the first numbered line after them. A step anywhere else is thrown away. `from` and `to` are the first and last numbered lines the reviewer is shown under the step, `line` among them: everything your words point at has to be in them, so if you name a variable, show the line that sets it. Take what the step needs and no more, sixty lines at the very most. Name nothing in a step that those lines don't show.";

/// Where a team can keep its code review rules, in numbered sections; the check
/// judges findings against main's copy, so a tour never grades by an old one.
const RULES: &str = "origin/main:.agents/review-rules.md";

/// The team's review rules without any front matter, as main has
/// them; none in a repo that has no such file.
fn review_rules() -> Option<String> {
    let skill = crate::git::git_in(Path::new("."), &["show", RULES]).ok()?;
    Some(match skill.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")) {
        Some((_, rules)) => rules.trim().to_string(),
        None => skill,
    })
}

/// Real review comments the reviewer left, kept by hand, so `comment`
/// sounds like them; none when the file is missing.
const VOICE: &str = ".config/ot/review-voice.md";

fn voice() -> Option<String> {
    let said = std::fs::read_to_string(Path::new(&std::env::var_os("HOME")?).join(VOICE)).ok()?;
    Some(said.trim().to_string()).filter(|s| !s.is_empty())
}

/// What a first round raises.
const EVERY: &str = "Report every finding, not only the worst: there is no limit on how many, and none is fine when there are none. Don't drop one because others matter more; its `severity` says how much it matters instead: `blocking` a reviewer would hold their approval for, `non-blocking` they would want fixed but wouldn't hold it for, `nit` worth a sentence to the author. Keep one only if it is this change's doing (an older problem counts only if the change now leans on it). Drop pure style; a small thing a section names is a `nit`, not nothing.";

/// What a round after the `last` raises. Its author has fixed or answered
/// the earlier findings, and every fix has something smaller to say about
/// it, so only what would hold an approval is worth another round.
fn again(last: &Raised, mr: &Mr) -> String {
    let told: String = last
        .findings
        .iter()
        .map(|f| {
            let text = |of: &str| f[of].as_str().unwrap_or_default();
            format!("- {} {}, {}:{}: {} {}\n", text("severity"), text("kind"), text("path"), f["line"], text("title"), text("says"))
        })
        .collect();
    let (base, head) = (&mr.base, &mr.head);
    format!(
        "This change was checked before, at {was}, and its author has answered what was raised then, which is listed below. What they changed since is in `git diff {was} {head}`; after a rebase that also holds other people's work, so compare with the change itself, `git diff {was_base} {was}` then and `git diff {base} {head}` now.\n\n\
Report only two things. An earlier `bug` or `blocking` finding that is still true of the code now, under its earlier title, unless the description or the code says why it stays. And a new `bug`, or a new `blocking` finding a reviewer would hold their approval for, above all one the fixes since brought in. Everything else is settled: don't raise a `nit` or a `non-blocking` design finding or question, don't raise an earlier one again in other words, and don't object to a fix for doing what a finding asked. None is the normal answer. A finding's `severity` is `blocking` when a reviewer would hold their approval for it, and `non-blocking` for a lesser bug.\n\n\
Raised before:\n{told}",
        was = last.head,
        was_base = last.base,
    )
}

/// What the check is asked, while the walk is written: what to raise with
/// the author, each thing proven by reading the repository. After a `last`
/// round it raises only what is still wrong, so the rounds come to an end.
fn checks(mr: &Mr, team_rules: Option<&str>, last: Option<&Raised>) -> String {
    let (base, head) = (&mr.base, &mr.head);
    let voice = voice().map_or(String::new(), |said| format!("Here are comments the reviewer really left on other people's merge requests, in their own words. Write each `comment` so it could sit among them: the same length, openings, hedges, casing and asides. Copy how they sound, never what they say.\n\n{said}\n\n"));
    let go = if last.is_some() {
        "When a finding breaks one of its sections, put the section's number in `section` (\"3.7\")."
    } else {
        "Go through it section by section and report every place this change breaks one, however many there are, with the section's number in `section` (\"3.7\"). Each is a `bug`, `design` or `question` like any other, held to the same proof. Don't stop at the worst few, and don't fold breaks of different sections into one finding."
    };
    let team_rules = team_rules.map_or(String::new(), |rules| format!("The team's code review rules are below, word for word. {go}\n\n{rules}\n\n"));
    let bar = last.map_or_else(|| EVERY.to_string(), |last| again(last, mr));
    format!(
        "Check a merge request for what its reviewer should raise with the author. The reviewer reads what you find before the rest of their review, in their editor, over the code it is about.\n\n\
You can read the whole repository as the change leaves it and as it was before, so look things up instead of guessing. You are in a checkout of it, but its files are some other branch, so read through git: the change's code with `git show {head}:<path>`, a search of it with `git grep -n <pattern> {head} -- <paths>`, the code before the change with `{base}` in their place, and history with `git log`. Those, `git diff`, `git blame`, `git ls-tree`, `grep`, `head`, `wc` and `sort` are the commands you can run, each with the commit written out rather than kept in a variable. You can also read a library's or a vendor's documentation on the web. Nothing you run changes anything.\n\n\
Every command you run is a turn the reviewer waits through, several seconds however little it prints, so look up as much as you can in each one: run several commands in one call, separated by `;`, and read a whole file rather than a slice at a time. No loops or shell variables. Ten turns is plenty for most changes.\n\n\
`findings` are what the reviewer should raise with the author. They are the part the reviewer acts on, so each one has to be true, and you prove it before you write it: read what calls the changed code and what it calls, find the other places the same decision lives, read the type or schema a value passes through, look up what a vendor does. A suspicion that turns out fine is not a finding; leave it out and don't mention it. One you can't settle either way isn't one either, unless only the author can settle it, which makes it a question.\n\n\
A finding is one of three kinds.\n\n\
A `bug` is the code doing the wrong thing for someone, in a case you can name: the input or the state, what happens, and what should. You have read the code that does it and the path that gets there.\n\n\
A `design` finding is complexity this change adds that it didn't have to. Reducing complexity is what this reviewer cares about most, and they mean it as John Ousterhout defines it in A Philosophy of Software Design: complexity is anything in the structure of a system that makes it hard to understand and to modify. What counts is what the next reader meets, not what the author found easy to write, and code that is read and changed often counts for more than code that is rarely touched. It shows as three symptoms. Change amplification: a change that looks simple has to be made in many places. Cognitive load: how much someone must know to make a change safely, which fewer lines can make worse. Unknown unknowns, the worst of the three: nothing tells you which code a change must touch or what you have to know to make it, so you find out when it breaks. It has two causes. Dependencies: code that can't be understood or changed without also knowing other code. Obscurity: something important that isn't obvious, like a vague name, an undocumented rule, or two things that are inconsistent. And it comes in small pieces, each one easy to wave through, so judge this change's own piece. Prove one by showing the symptom in this repository: the other places that now change together, what someone must know and where nothing says it.\n\n\
The red flags Ousterhout lists are where to look: a shallow module, whose interface is no simpler than what it hides; information leakage, one decision showing up in two places that must now change together; a pass-through parameter, threaded through code that doesn't use it; special-case code mixed into general code; the same nontrivial code twice; two functions you can't understand apart; a name that is vague or was plainly hard to pick; code whose behavior you can't see quickly. Look for the shortcuts: a symptom patched where it showed up (an `if` for one case, a new flag or boolean parameter) instead of where it comes from; an option that pushes a decision onto callers; a one-use helper or a wrapper that hides nothing; a check for a case that can't happen; something the description never asked for. Look for what Rich Hickey calls complecting: state, time and control flow braided together, or a flag that changes what one function does. And look for one thing given two names, or a new name for something the code around it already calls something else.\n\n\
A `question` is a choice only the author can explain, which the description doesn't: a case the change now turns away, something a user will notice, a tradeoff it makes. Never what code does, which you can read, or what a vendor does, which you can look up.\n\n\
{team_rules}\
{bar}\n\n\
A finding has `section`, the number of the section of those rules it breaks, or empty when it breaks none. It has `path`, `line`, `from` and `to`, showing the lines that prove it. Its `title` names it in plain words (\"An export of zero rows still emails the customer\", \"A parameter passed through three layers\", \"Should an expired code be dropped without a word?\"). Its `says` is what goes wrong and for whom, what it costs the next person, or what you would ask, in one or two plain sentences, not a principle. Its `instead` is the smallest fix or simpler design in one sentence, which must take out more than it puts in: a fix that adds a layer or an option is not one. A question has none. Its `proof` is what you ran or read and what it showed, short enough to check by eye: a command and what came back (\"`git grep -n parseCooldown {head}` finds three callers, and only one checks for null\"), a file and line you read, or a doc's address and the sentence it says. Its `comment` is what the reviewer would paste on that line for the author, written as the reviewer, not as you: shorter than `says`, usually two sentences: the problem as they'd say it out loud to a teammate, leaving the mechanism to `says`, then the fix asked as a question or a hedged suggestion. No headers, bullets, labels, section numbers or sign-off.\n\n\
{voice}\
`path` is a file's path exactly as its == header has it. `line` is the number in front of a line marked +; where lines were only removed (marked -, no number), it is the first numbered line after them. A finding anywhere else is thrown away. `from` and `to` are the first and last numbered lines the reviewer is shown under it, `line` among them, sixty at the very most."
    )
}

fn prompt(mr: &Mr, description: &str, stacked: &str, listing: &str, asks: &str) -> String {
    let title = &mr.title;
    format!(
        "{asks}\n\n\
The merge request: {title}\n\n\
Its author's description:\n{description}\n\n\
{stacked}\
The change. Tests, generated files and removed files are left out. Each line still in the file has its number in the new file; + is a line the change added or rewrote, - one it took out, … lines not shown.\n{listing}"
    )
}

/// The stack `prompt` tells of, as a paragraph ending in a blank line;
/// nothing for an MR on its own. The `check`, which can run git, gets
/// each other MR's own change by its base and head.
fn stacked(stack: &Stack, check: bool) -> String {
    let named = |m: &Mr| {
        let diff = if check { format!(" (its own change: `git diff {} {}`)", m.base, m.head) } else { String::new() };
        format!("{} \"{}\"{diff}", model::bang(m.iid), m.title)
    };
    let mut out = String::new();
    if let Some(m) = &stack.under {
        out.push_str(&format!("It is stacked on {}, so its diff is only what it adds on top of that one. ", named(m)));
    }
    if !stack.over.is_empty() {
        let over: Vec<String> = stack.over.iter().map(named).collect();
        out.push_str(&format!("Stacked on it: {}. ", over.join(", ")));
    }
    if out.is_empty() {
        return out;
    }
    out.push_str(if check {
        "Code that only an MR stacked on it calls, or work one of them finishes, is the stack's design: read their changes before you count something as missing or unused. But a data model (a table, column, enum or stored shape) or an interface is judged in the MR that adds it, however much of its use comes later, because it is the hardest thing to change once it lands: raise what is wrong with it here.\n\n"
    } else {
        "Where this change lays groundwork that an MR stacked on it uses, or builds on what the one below adds, say so.\n\n"
    });
    out
}

/// What Claude `said`, with only the steps and findings that are on a line
/// the change touched, in its order; no findings while it hasn't said.
fn tour(r: &Review, said: &Value) -> Tour {
    let list = |of: &str| said[of].as_array().map(Vec::as_slice).unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_string();
    let number = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    let place = |s: &Value| {
        let file = r.files.iter().position(|f| Some(f.path.as_str()) == s["path"].as_str())?;
        let line = u32::try_from(s["line"].as_u64()?).ok()?;
        let says = text(&s["says"]);
        (!says.is_empty() && at(&r.files[file], line).is_some()).then_some(Step { file, line, from: number(&s["from"]), to: number(&s["to"]), title: text(&s["title"]), says })
    };
    // A tour told before findings had a severity kept only what would
    // hold an approval.
    let finding = |f: &Value| {
        Some(Finding {
            severity: serde_json::from_value(f["severity"].clone()).unwrap_or(Severity::Blocking),
            kind: serde_json::from_value(f["kind"].clone()).ok()?,
            section: text(&f["section"]),
            at: place(f)?,
            instead: text(&f["instead"]),
            proof: text(&f["proof"]),
            comment: text(&f["comment"]),
        })
    };
    let findings = said["findings"].as_array().map(|all| {
        let mut findings: Vec<Finding> = all.iter().filter_map(finding).collect();
        findings.sort_by_key(|f| (f.severity, f.kind));
        findings
    });
    Tour {
        summary: text(&said["summary"]),
        cases: list("cases").iter().map(|c| Case { when: text(&c["when"]), before: text(&c["before"]), now: text(&c["now"]) }).collect(),
        steps: list("steps").iter().filter_map(place).collect(),
        writing: false,
        findings,
    }
}

/// Where `line` of the new file is in `f.lines` and the hunk it is in, or
/// that removed lines hang on it from; none for a line the change left.
fn at(f: &File, line: u32) -> Option<(usize, &Range<usize>)> {
    let at = f.lines.iter().position(|l| l.mark != Mark::Del && l.new == line)?;
    Some((at, f.hunks.iter().find(|h| h.start <= at && at <= h.end)?))
}

/// The most lines a step is read over.
const MOST_SHOWN: usize = 80;

/// How far from what a step shows a name it uses may be and still be
/// brought into view.
const NEAR: usize = 40;

/// The lines of `f` step `s` is read over: the ones Claude asked for, or
/// without them its hunk and two lines either side, kept close round its
/// line. Then widened to the nearest line with each name its words put in
/// backticks, when that is near, so what you read about is on the screen.
pub fn excerpt(f: &File, s: &Step) -> Range<usize> {
    let Some((at, hunk)) = at(f, s.line) else {
        return 0..0;
    };
    let place = |n: u32| f.lines.iter().position(|l| l.mark != Mark::Del && l.new == n);
    let mut shown = match (place(s.from), place(s.to)) {
        (Some(from), Some(to)) if from <= at && at <= to && to - from < MOST_SHOWN => {
            // With the lines taken out just above its first.
            let from = (0..from).rev().take_while(|i| f.lines[*i].mark == Mark::Del).last().unwrap_or(from);
            from..to + 1
        }
        _ => hunk.start.saturating_sub(2).max(at.saturating_sub(6))..(hunk.end + 2).min(at + 10).min(f.lines.len()),
    };
    let named = s.says.split('`').skip(1).step_by(2).filter(|n| n.len() > 2);
    for name in named {
        let has = |i: usize| f.lines[i].text.contains(name) && !(f.lines[i].mark == Mark::Del && f.lines[i].moved);
        if shown.clone().any(has) {
            continue;
        }
        let away = |i: usize| if i < shown.start { shown.start - i } else { i + 1 - shown.end };
        if let Some(i) = (0..f.lines.len()).filter(|i| has(*i)).min_by_key(|i| away(*i)) {
            let wider = shown.start.min(i)..shown.end.max(i + 1);
            if away(i) <= NEAR && wider.len() <= MOST_SHOWN {
                shown = wider;
            }
        }
    }
    shown
}

/// How many changed lines of the step's hunk `excerpt` leaves out, to say
/// so under it.
pub fn beyond(f: &File, s: &Step) -> usize {
    let (Some((_, hunk)), shown) = (at(f, s.line), excerpt(f, s)) else {
        return 0;
    };
    hunk.clone().filter(|i| !shown.contains(i) && f.lines[*i].mark != Mark::Same && !f.lines[*i].moved).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{fixture, review};
    use serde_json::json;

    #[test]
    fn claude_reads_the_source_hunks_by_their_new_line_numbers() {
        let listing = listing(&review(&fixture::sides()), CONTEXTS[0]);
        insta::assert_snapshot!(listing);
    }

    #[test]
    fn a_step_off_the_change_is_dropped() {
        let r = review(&fixture::sides());
        let f = r.files.iter().position(|f| f.path == "src/sum.ts").unwrap();
        let added = r.files[f].lines.iter().find(|l| l.mark == Mark::Add && !l.moved).unwrap().new;
        let same = r.files[f].lines.iter().enumerate().find(|(i, l)| l.mark == Mark::Same && !r.files[f].hunks.iter().any(|h| h.start <= *i && *i <= h.end)).unwrap().1.new;
        let said = json!({ "summary": "It sums.", "cases": [], "steps": [
            { "path": "src/sum.ts", "line": added, "title": "Counting", "says": " It counts now. " },
            { "path": "src/sum.ts", "line": same, "says": "Nothing changed here." },
            { "path": "src/nowhere.ts", "line": 1, "says": "No such file." },
            { "path": "src/sum.ts", "line": 9999, "says": "No such line." },
        ], "findings": [
            { "kind": "question", "path": "src/sum.ts", "line": added, "title": "Empty?", "says": "Should no items say 0?", "proof": "" },
            { "kind": "design", "path": "src/sum.ts", "line": added, "title": "Two names", "says": "It is total here and sum there.", "instead": "Call it total.", "proof": "`git grep -n sum` finds both." },
            { "kind": "bug", "path": "src/sum.ts", "line": same, "title": "Old", "says": "This was here before.", "proof": "" },
            { "kind": "nit", "path": "src/sum.ts", "line": added, "title": "Style", "says": "Spaces.", "proof": "" },
        ] });
        let toured = tour(&r, &said);
        // Worst first, whatever order Claude gave them in.
        assert_eq!(toured.findings.iter().flatten().map(|f| (f.kind, f.at.title.as_str())).collect::<Vec<_>>(), [(Kind::Design, "Two names"), (Kind::Question, "Empty?")]);
        assert_eq!(toured.steps, [Step { file: f, line: added, from: 0, to: 0, title: "Counting".into(), says: "It counts now.".into() }]);
    }

    #[test]
    fn findings_paste_under_their_mrs_with_the_ask_to_triage_after_your_own() {
        let r = review(&fixture::sides());
        let run = std::env::temp_dir().join(format!("ot-test-findings-{}", std::process::id()));
        std::fs::create_dir_all(run.join(CHECK)).unwrap();
        assert!(findings(&r, &run).is_none(), "Claude hasn't checked it");
        let line = r.files.iter().find(|f| f.path == "src/sum.ts").unwrap().lines.iter().find(|l| l.mark == Mark::Add && !l.moved).unwrap().new;
        let said = json!({ "type": "result", "structured_output": { "findings": [
            { "severity": "nit", "kind": "question", "section": "", "path": "src/sum.ts", "line": line, "title": "Empty?", "says": "Should no items say 0?", "instead": "", "proof": "", "comment": "" },
            { "severity": "blocking", "kind": "design", "section": "3.2", "path": "src/sum.ts", "line": line, "title": "Two names", "says": "It is total here and sum there.", "instead": "Call it total.", "proof": "git grep finds both.", "comment": "call both total?" },
        ] } });
        std::fs::write(run.join(CHECK).join("claude.jsonl"), format!("{said}\n")).unwrap();
        let found = findings(&r, &run).unwrap();
        std::fs::remove_dir_all(&run).unwrap();
        let mr = Mr { iid: 7, title: "Count items".into(), author: "alex".into(), ..Mr::default() };
        let text = to_raise(&mr, &r, &found);
        assert_eq!(
            text,
            format!("MR !7 Count items\n\n⚑ Design · §3.2 · blocking · Two names\nsrc/sum.ts:{line}\nIt is total here and sum there.\n→ Call it total.\nchecked  git grep finds both.\nsay  call both total?\n\n? Ask alex · nit · Empty?\nsrc/sum.ts:{line}\nShould no items say 0?")
        );
        assert_eq!(paste(vec![(false, "theirs".into()), (true, "one".into()), (true, "two".into())]), format!("one\n\ntwo\n\n{TRIAGE}\n\ntheirs"));
        assert_eq!(paste(vec![(false, "theirs".into())]), "theirs");
    }

    #[test]
    fn a_later_round_knows_what_was_raised_and_raises_only_what_holds_approval() {
        let at = std::env::temp_dir().join(format!("ot-test-raised-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&at);
        let mr = |head: &str| Mr { base: "base".into(), head: head.into(), ..Mr::default() };
        let found = |title: &str| json!([{ "severity": "nit", "kind": "design", "path": "src/sum.ts", "line": 4, "title": title, "says": "It is." }]);
        Raised::keep(&at, &mr("one"), None, &found("Two names")).unwrap();
        // The same tour opened again adds nothing.
        Raised::keep(&at, &mr("one"), None, &found("Two names")).unwrap();
        Raised::keep(&at, &mr("two"), Raised::load(&at), &found("Old case")).unwrap();
        let last = Raised::load(&at).unwrap();
        assert_eq!((last.head.as_str(), last.findings.len()), ("two", 2));
        let first = checks(&mr("three"), Some("RULES"), None);
        assert!(first.contains("Report every finding") && first.contains("report every place"));
        let later = checks(&mr("three"), Some("RULES"), Some(&last));
        assert!(later.contains("Two names") && later.contains("Old case") && later.contains("git diff two three") && later.contains("RULES"));
        assert!(!later.contains("Report every finding") && !later.contains("report every place"));
        std::fs::remove_file(&at).unwrap();
    }

    #[test]
    fn a_step_shows_the_lines_claude_asked_for_and_any_name_it_uses_nearby() {
        let r = review(&fixture::sides());
        let f = &r.files[r.files.iter().position(|f| f.path == "src/sum.ts").unwrap()];
        let shown = |s: &Step| f.lines[excerpt(f, s)].iter().filter(|l| l.mark != Mark::Del).map(|l| l.new).collect::<Vec<_>>();
        let step = |from, to, says: &str| Step { file: 0, line: 8, from, to, title: String::new(), says: says.into() };
        assert_eq!(shown(&step(7, 9, "It reports.")), [7, 8, 9]);
        // `reduce` is on line 4, which the step didn't ask for.
        assert_eq!(shown(&step(7, 9, "It calls what uses `reduce`.")), [4, 5, 6, 7, 8, 9]);
        // Lines that don't hold the step's own give way to its hunk.
        assert_eq!(shown(&step(1, 2, "It reports.")), shown(&step(0, 0, "It reports.")));
    }

    #[test]
    fn a_tour_still_being_written_reads_to_its_last_whole_step() {
        let r = review(&fixture::sides());
        let written = r#"{"summary":"It sums.","cases":[{"when":"No items","before":"0","now":"0"}],"steps":[{"path":"src/sum.ts","line":4,"says":"One call now."},{"path":"src/sum.ts","line":8,"says":"The rep"#;
        let so_far = tour(&r, &whole(written));
        assert_eq!((so_far.summary.as_str(), so_far.cases.len(), so_far.steps.len()), ("It sums.", 1, 1));
        assert_eq!(whole(r#"{"summary":"It su"#), Value::Null);
    }

    #[test]
    fn a_tour_is_told_once_claude_is_at_it_or_has_answered() {
        let run = std::env::temp_dir().join(format!("ot-test-told-{}", std::process::id()));
        std::fs::create_dir_all(&run).unwrap();
        assert!(!told(&run));
        // Claude at the walk, or cut off, which reading the tour asks again.
        std::fs::create_dir_all(run.join(WALK)).unwrap();
        let stream = run.join(WALK).join("claude.jsonl");
        std::fs::write(&stream, "{\"type\":\"stream_event\"}\n").unwrap();
        assert!(told(&run));
        std::fs::write(&stream, "{\"type\":\"stream_event\"}\n{\"type\":\"result\",\"is_error\":true}\n").unwrap();
        assert!(!told(&run));
        std::fs::write(&stream, "{\"type\":\"stream_event\"}\n{\"type\":\"result\",\"structured_output\":{}}\n").unwrap();
        assert!(told(&run));
        std::fs::remove_file(&stream).unwrap();
        // As ot kept it before it kept the stream.
        std::fs::write(run.join("claude.json"), r#"{"is_error":true}"#).unwrap();
        assert!(!told(&run));
        // Told before Claude checked what it raised, so told again.
        std::fs::write(run.join("claude.json"), r#"{"structured_output":{"steps":[],"flags":[]}}"#).unwrap();
        assert!(!told(&run));
        std::fs::write(run.join("claude.json"), r#"{"structured_output":{"steps":[],"findings":[]}}"#).unwrap();
        assert!(told(&run));
        std::fs::remove_dir_all(&run).unwrap();
    }

    #[test]
    fn a_tour_goes_once_nobody_will_read_it() {
        use crate::model::Reach;
        let tours = std::env::temp_dir().join(format!("ot-test-sweep-{}", std::process::id()));
        let mr = |iid, head: &str, approved_by: &[&str], reach| Mr { iid, base: "b".into(), head: head.into(), approved_by: approved_by.iter().map(|s| s.to_string()).collect(), reach, ..Mr::default() };
        let snap = Snapshot {
            me: "me".into(),
            mrs: vec![mr(1, "open", &[], None), mr(2, "mine-approved", &["me"], None), mr(3, "theirs-approved", &["you"], None), mr(4, "merged", &[], Some(Reach::Merged))],
            ..Snapshot::default()
        };
        // An earlier head of !1, and an MR gone from the board.
        for head in ["open", "pushed-over", "mine-approved", "theirs-approved", "merged", "closed"] {
            std::fs::create_dir_all(tours.join(format!("b-{head}"))).unwrap();
        }
        sweep(&tours, &snap);
        let mut left: Vec<String> = std::fs::read_dir(&tours).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["b-open", "b-theirs-approved"]);
        std::fs::remove_dir_all(&tours).unwrap();
    }
}

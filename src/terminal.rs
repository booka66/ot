//! The Claude Code agents running in Rex terminals, here and on the hosts
//! Rex reaches (`rex hosts`), each with the branch its checkout is on, so the
//! board can say when one is at work on an MR. Claude reports its own state
//! to Rex (working, blocked, done), which is what this reads. And what you
//! ask of one: to see it, something typed to it, its stop key, its end.
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    /// Where Rex has it: its block ("block:01a2…") here, "crew/block:01a2…"
    /// on the crew host.
    pub address: String,
    pub name: String,
    pub status: Status,
    /// What it says it is on, in its own words; empty when it says nothing.
    pub said: String,
    /// Unix seconds of when it came to that status.
    pub at: i64,
    /// Its process, on its own machine.
    pub pid: Option<u32>,
    /// The branch its checkout is on; empty while that is unknown.
    pub branch: String,
    /// The branch or ticket ot started it for (start), whatever its checkout
    /// is on; empty for one ot didn't start.
    pub on: String,
    /// It runs in a checkout Claudes share whatever they work on, ot's own
    /// here or crew's ~/project, so its branch says nothing of its work.
    pub shared: bool,
    /// What its screen says keeps it from going on: an API retry it waits
    /// out, or the API error it stopped on; empty when nothing does.
    pub trouble: String,
    /// Its tab has no name of its own, only Claude's title or a placeholder,
    /// so it goes by Claude's title.
    pub titled: bool,
}

impl Agent {
    /// What ot started it for, else its checkout's branch unless that is ot's own.
    pub fn works_on(&self) -> Option<&str> {
        let on = if !self.on.is_empty() { &self.on } else if !self.shared { &self.branch } else { return None };
        Some(on.as_str()).filter(|b| !b.is_empty())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// On a turn.
    Working,
    /// Stopped mid-turn on a person: a permission, a question, an error.
    Blocked,
    /// Done with its turn, or not given one yet.
    Stopped,
}

/// How long a branch read stays good. Agents rarely switch branch, and a
/// read on another machine costs a round trip.
const BRANCHES_FOR: Duration = Duration::from_secs(30);

/// How often a machine's agents are read with Rex saying nothing, for what
/// it doesn't say: a checkout changing branch, a host coming up.
const QUIET_FOR: Duration = Duration::from_secs(60);

/// The least time between two reads, while agents say what they are on
/// one after another.
const APART: Duration = Duration::from_secs(1);

/// How long until a machine's `rex events` is started again after it ends:
/// soon here, as when Rex restarts; slower for a host, which may be a VM
/// that is down.
const AGAIN_HERE: Duration = Duration::from_secs(5);
const AGAIN_THERE: Duration = Duration::from_secs(30);

/// Hands `tell` the agents for as long as ot runs: now, and whenever they
/// change, as Rex says one came, went or changed its status. Each machine
/// is read on its own, so a slow host never holds up this machine's agents.
pub fn watch(mut tell: impl FnMut(Vec<Agent>, Vec<String>) + Send + 'static) {
    let (wake, woken) = mpsc::channel::<String>();
    let mut machines: Vec<String> = vec![String::new()];
    machines.extend(hosts().into_iter().map(|(label, _)| label));
    for m in machines.clone() {
        let wake = wake.clone();
        std::thread::spawn(move || loop {
            follow(&m, &wake);
            std::thread::sleep(if m.is_empty() { AGAIN_HERE } else { AGAIN_THERE });
        });
    }
    std::thread::spawn(move || {
        let mut reader = Reader::default();
        let mut found: HashMap<String, Option<Vec<Agent>>> = HashMap::new();
        let mut stale: HashSet<String> = machines.iter().cloned().collect();
        let mut last = (vec![], vec![]);
        loop {
            // This machine first, so its agents never wait on a host's round trip.
            for m in machines.iter().filter(|m| stale.remove(*m)) {
                found.insert(m.clone(), reader.read(m));
                let now = everything(&machines, &found);
                if now != last {
                    last = now.clone();
                    tell(now.0, now.1);
                }
            }
            match woken.recv_timeout(QUIET_FOR) {
                Ok(m) => {
                    stale.insert(m);
                }
                Err(_) => stale.extend(machines.iter().cloned()),
            }
            // A burst of changes is read once.
            std::thread::sleep(APART);
            stale.extend(woken.try_iter());
        }
    });
}

/// Every machine's agents together, and the hosts that didn't answer.
fn everything(machines: &[String], found: &HashMap<String, Option<Vec<Agent>>>) -> (Vec<Agent>, Vec<String>) {
    let agents = machines.iter().filter_map(|m| found.get(m)?.clone()).flatten().collect();
    let unreached = machines.iter().filter(|m| !m.is_empty() && found.get(*m).is_some_and(Option::is_none)).cloned().collect();
    (agents, unreached)
}

/// Follows `rex events` on `machine` until it ends, waking the reader with
/// the machine's name at each change.
fn follow(machine: &str, wake: &Sender<String>) {
    let child = rex(machine).args(["events", "--all", "--json"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return };
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    for line in lines.map_while(Result::ok) {
        if serde_json::from_str(&line).is_ok_and(|ev| changes(&ev)) && wake.send(machine.to_string()).is_err() {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    // It may have ended as the app let its tunnel go: the retry looks again.
    forget(machine);
}

/// Whether a line of `rex events` changes what ot shows of an agent: a
/// session or terminal came or went, or a program's status changed. Clients
/// coming and going don't, reads of ot's own among them.
fn changes(ev: &Value) -> bool {
    match ev["type"].as_str() {
        Some("session_created" | "session_destroyed") => true,
        Some("session_event") => {
            let event = &ev["payload"]["event"];
            match event["type"].as_str() {
                Some("block_closed") => true,
                Some("block_event") => matches!(event["payload"]["name"].as_str(), Some("program_status_changed" | "child_exited")),
                _ => false,
            }
        }
        _ => false,
    }
}

/// The machine an agent at `address` runs on, as Rex labels the host:
/// "crew" for "crew/block:01a2…"; empty for here.
pub fn machine(address: &str) -> &str {
    address.split_once('/').map_or("", |(m, _)| m)
}

/// The block an agent at `address` is, on its machine.
fn block(address: &str) -> &str {
    address.split_once('/').map_or(address, |(_, b)| b)
}

/// The hosts Rex knows, by label, each with the ssh host it reaches it at
/// ("ws-a3f1.example" for crew) when it does so over ssh.
fn hosts() -> Vec<(String, Option<String>)> {
    let Ok(out) = rex("").args(["hosts", "--json"]).output() else {
        return vec![];
    };
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let list = v["hosts"].as_array().cloned().unwrap_or_default();
    let all: Vec<(String, Option<String>)> = list
        .iter()
        .filter_map(|h| {
            let label = h["host"]["label"].as_str()?.to_string();
            let ssh = h["host"]["endpoints"].as_array()?.iter().find_map(|e| e.as_str()?.strip_prefix("ssh://")).map(String::from);
            Some((label, ssh))
        })
        .collect();
    // The Rex app adds a host under its ssh name when it connects to one already added
    // under a label ("ws-a3f1.example" beside "crew"): the label wins, or each Claude there shows twice.
    let named = |l: &str, ssh: &Option<String>| ssh.as_deref() != Some(l);
    all.iter()
        .filter(|(l, ssh)| named(l, ssh) || !all.iter().any(|(m, other)| m != l && other == ssh && named(m, other)))
        .cloned()
        .collect()
}

/// The ssh host Rex reaches `machine` at ("ws-a3f1.example" for crew); None for
/// here and for a host it reaches some other way.
pub fn ssh_target(machine: &str) -> Option<String> {
    if machine.is_empty() {
        return None;
    }
    hosts().into_iter().find(|(label, _)| label == machine)?.1
}

/// A new Claude for start: its name (`claude -n`, which Claude shows as its
/// terminal's title), the branch or ticket it is for whatever its checkout is
/// on (its tab's label in the ot session), its folder, what it is told out of sight (appended to
/// its system prompt), and the short question you ask it first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Start {
    pub name: Option<String>,
    pub on: Option<String>,
    pub cwd: std::path::PathBuf,
    /// The machine it runs on, as Rex labels the host; here for none.
    pub machine: Option<String>,
    pub system: Option<String>,
    pub prompt: Option<String>,
}

/// The session ot's Claudes run in on each machine, one tab each.
const SESSION: &str = "ot";

/// Claude in a new tab of the ot session on its machine, as `s` says; the tab
/// goes when Claude exits.
pub fn start(s: &Start) -> Result<Agent, String> {
    let machine = s.machine.as_deref().unwrap_or("");
    let cwd = s.cwd.to_string_lossy().to_string();
    let tab = s.name.clone().unwrap_or_else(|| placeholder(0));
    let mut claude = vec!["--".to_string(), "claude".into()];
    // A placeholder stays off Claude, which then titles itself, and tabname
    // names the tab from that.
    claude.extend(s.name.iter().filter(|n| !is_placeholder(n)).flat_map(|n| ["-n".to_string(), n.clone()]));
    claude.extend(s.system.iter().flat_map(|p| ["--append-system-prompt".to_string(), p.clone()]));
    claude.extend(s.prompt.iter().cloned());
    let session = call(machine, &["ls", "--json"])?["sessions"]
        .as_array()
        .and_then(|l| l.iter().find(|x| x["label"] == SESSION)?["session_id"].as_str().map(String::from));
    let made = match &session {
        Some(id) => {
            let mut args = vec!["window", "new", &tab, "-s", id, "-c", &cwd, "--focus=false", "--json"];
            args.extend(claude.iter().map(String::as_str));
            call(machine, &args)?
        }
        None => {
            let mut args = vec!["new", SESSION, "--window", &tab, "-c", &cwd, "--json"];
            args.extend(claude.iter().map(String::as_str));
            call(machine, &args)?
        }
    };
    let block = [&made["block_ids"][0], &made["initial_windows"][0]["block_ids"][0]]
        .into_iter()
        .find_map(|b| b.as_str())
        .ok_or("Rex started no terminal")?
        .to_string();
    let address = if machine.is_empty() { block } else { format!("{machine}/{block}") };
    if let Some(on) = &s.on {
        tie(&address, on)?;
    }
    Ok(Agent {
        name: s.name.clone().unwrap_or_else(|| address.clone()),
        address,
        status: Status::Working,
        said: String::new(),
        at: 0,
        pid: None,
        branch: String::new(),
        on: s.on.clone().unwrap_or_default(),
        shared: false,
        trouble: String::new(),
        titled: false,
    })
}

/// Shows the agent's tab in the Rex app, in place of ot's, which Rex's own
/// keys bring back. A host's agent shows only while the app is connected to
/// that host, as Rex has no way to connect it from here.
pub fn show(address: &str) -> Result<(), String> {
    let known = PLACES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(address).cloned();
    if let Some([app, session, window]) = known {
        let args = serde_json::json!({ "session_id": session, "window_id": window });
        if perform(machine(address), &app, "session.select", args).is_ok() {
            return Ok(());
        }
    }
    let once = || {
        let argv = show_argv(address)?;
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]);
        run(c).map(|_| ())
    };
    // A kept place goes stale when the tab moves or the app reconnects: then it asks Rex.
    once().or_else(|_| {
        PLACES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).remove(address);
        forget(machine(address));
        once()
    })
}

/// Has the Rex app's client `app` on `machine` do `action` with `args`, over
/// a connection to that Rex server ot keeps open: one round trip. The CLI
/// opens one each call and asks four questions first, six round trips in
/// all, 700ms to crew against 150ms here.
fn perform(machine: &str, app: &str, action: &str, args: Value) -> Result<(), String> {
    let payload = serde_json::json!({ "client_id": app, "action": action, "args": args, "origin": "cli", "timeout_ms": 10000 });
    let mut links = LINKS.lock().unwrap_or_else(|e| e.into_inner());
    let links = links.get_or_insert_with(HashMap::new);
    // A kept connection the server closed while idle fails its first call: then a new one.
    for _ in 0..2 {
        let link = match links.remove(machine) {
            Some(l) => l,
            None => Link::open(&socket(machine).ok_or("no socket for that Rex server")?)?,
        };
        let mut link = link;
        match link.call("client.perform", payload.clone()) {
            Ok(_) => {
                links.insert(machine.to_string(), link);
                return Ok(());
            }
            Err(e) if e.starts_with("rex said") => return Err(e),
            Err(_) => {}
        }
    }
    Err("Rex's connection kept failing".into())
}

/// The Rex servers ot is connected to, by machine ("" for here).
static LINKS: Mutex<Option<HashMap<String, Link>>> = Mutex::new(None);

/// The Unix socket Rex on `machine` listens at: here, Rex's own; a host's,
/// the app's tunnel to it. None for a host Rex reaches only by its label.
fn socket(machine: &str) -> Option<std::path::PathBuf> {
    let url = if machine.is_empty() {
        std::env::var("REX_SERVER").ok().filter(|s| s.starts_with("unix://")).unwrap_or_else(|| {
            format!("unix://{}/Library/Application Support/rex/server.sock", std::env::var("HOME").unwrap_or_default())
        })
    } else {
        server(machine)
    };
    Some(url.strip_prefix("unix://")?.replace("%20", " ").into())
}

/// One connection to a Rex server's control API: a WebSocket on its Unix
/// socket, greeted once, then a JSON request and its response per call.
struct Link {
    ws: tungstenite::WebSocket<std::os::unix::net::UnixStream>,
    next: u64,
}

impl Link {
    fn open(socket: &std::path::Path) -> Result<Link, String> {
        use tungstenite::client::IntoClientRequest;
        let stream = std::os::unix::net::UnixStream::connect(socket).map_err(|e| format!("rex socket: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut req = "ws://rex/api/control".into_client_request().map_err(|e| e.to_string())?;
        req.headers_mut().insert("Sec-WebSocket-Protocol", "rex.control.v1".parse().unwrap());
        let (ws, _) = tungstenite::client::client(req, stream).map_err(|e| format!("rex handshake: {e}"))?;
        let mut link = Link { ws, next: 0 };
        let hello = serde_json::json!({ "type": "hello", "client": { "kind": "cli", "platform": "macos", "name": "ot", "version": env!("CARGO_PKG_VERSION") }, "api_revision": 31 });
        link.send(&hello)?;
        let welcome = link.read()?;
        if welcome["type"] != "welcome" {
            return Err(format!("rex didn't welcome ot: {welcome}"));
        }
        Ok(link)
    }

    /// `method`'s answer, or what Rex said was wrong ("rex said …").
    fn call(&mut self, method: &str, payload: Value) -> Result<Value, String> {
        self.next += 1;
        let id = format!("ot-{}", self.next);
        self.send(&serde_json::json!({ "type": "request", "id": id, "method": method, "payload": payload }))?;
        loop {
            let m = self.read()?;
            if m["id"] != id.as_str() {
                continue;
            }
            if let Some(e) = m.get("error").filter(|e| !e.is_null()) {
                return Err(format!("rex said {e}"));
            }
            return Ok(m["payload"].clone());
        }
    }

    fn send(&mut self, v: &Value) -> Result<(), String> {
        self.ws.send(tungstenite::Message::text(v.to_string())).map_err(|e| format!("rex: {e}"))
    }

    fn read(&mut self) -> Result<Value, String> {
        loop {
            match self.ws.read().map_err(|e| format!("rex: {e}"))? {
                tungstenite::Message::Text(t) => return serde_json::from_str(&t).map_err(|e| format!("rex: {e}")),
                tungstenite::Message::Close(_) => return Err("rex closed the connection".into()),
                _ => {}
            }
        }
    }
}

/// Names the agent's Rex tab `name`, which ot and Rex's sidebar both go by;
/// an empty name hands it back to Claude's own title.
pub fn rename(address: &str, name: &str) -> Result<(), String> {
    let known = PLACES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(address).cloned();
    let [_, session, window] = known.ok_or("ot hasn't found its tab yet")?;
    call_raw(machine(address), &["window", "rename", "-s", &session, &window, name.trim()]).map(|_| ())
}

/// Ties the agent at `address` to the row of `on` (an MR's branch, a
/// ticket's key or a project's page), which LIST reads back as its label.
pub fn tie(address: &str, on: &str) -> Result<(), String> {
    let b = block(address);
    call_raw(machine(address), &["block", "rename", "-s", b, b, on]).map(|_| ())
}

/// The command `show` runs for the agent at `address`, for nvim to run
/// itself: the tab and the app stay put while you review.
pub fn show_argv(address: &str) -> Result<Vec<String>, String> {
    let machine = machine(address);
    let known = PLACES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(address).cloned();
    if let Some(select) = known {
        return Ok(select_argv(machine, &select));
    }
    let at = call(machine, &["block", "inspect", "-s", block(address), block(address), "--json"])?;
    let (Some(session), Some(window)) = (at["session_id"].as_str(), at["block"]["window_id"].as_str()) else {
        return Err("Rex doesn't say where that Claude's tab is".into());
    };
    let clients = call(machine, &["client", "ls", "--json"])?;
    let app = clients["clients"].as_array().and_then(|l| l.iter().find(|c| c["info"]["kind"] == "app")?["client_id"].as_str().map(String::from));
    let Some(app) = app else {
        return Err(if machine.is_empty() { "the Rex app isn't open".into() } else { format!("the Rex app isn't connected to {machine}; connect to it there first") });
    };
    Ok(select_argv(machine, &[app, session.to_string(), window.to_string()]))
}

/// By address, the Rex app's client, the session and the tab each agent was
/// last read in (LIST), so showing it is one call, not three.
static PLACES: Mutex<Option<HashMap<String, [String; 3]>>> = Mutex::new(None);

/// The command that has the Rex app `[app, session, window]` on `machine` show that tab.
fn select_argv(machine: &str, [app, session, window]: &[String; 3]) -> Vec<String> {
    let mut argv = vec!["rex".to_string()];
    if !machine.is_empty() {
        argv.extend(["-S".to_string(), server(machine)]);
    }
    argv.extend(["-C".to_string(), app.clone(), "do".into(), "session.select".into(), format!("session_id={session}"), format!("window_id={window}")]);
    argv
}

/// What ot tells Rex of itself, as Claude tells it its own state (OSC 7501):
/// Rex's sidebar, banner, sound and dock badge show it as Rex is set to, and
/// its banner leads to ot's tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    /// Each row that came to wait on you while ot was out of sight.
    Waiting(Vec<String>),
    /// What ot is doing, as a rebase or a merge.
    Working(Vec<String>),
    Quiet,
}

pub fn report(r: &Report) {
    let (state, lines) = match r {
        Report::Waiting(news) => ("blocked:app=ot:kind=question", news),
        Report::Working(doing) => ("working:app=ot", doing),
        Report::Quiet => ("clear", &vec![]),
    };
    // Rex takes one line of at most MSG_MAX bytes: what doesn't fit is left for the board.
    let mut msg = String::new();
    for n in lines {
        let next = if msg.is_empty() { n.clone() } else { format!("{msg} · {n}") };
        if next.len() > MSG_MAX {
            break;
        }
        msg = next;
    }
    let msg = if msg.is_empty() { String::new() } else { format!(":msg={}", base64(msg.as_bytes())) };
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]7501;state={state}{msg}\x1b\\");
    let _ = out.flush();
}

/// The most bytes of message Rex keeps in a status (Claude Code's own cap).
const MSG_MAX: usize = 2048;

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// Types `text` to the agent as one paste, so its lines stay one message,
/// and presses enter; or Rex's reason it didn't.
pub fn send(address: &str, text: &str) -> Result<(), String> {
    let (machine, block) = (machine(address), block(address));
    call_raw(machine, &["send", "-s", block, "-b", block, &format!("\x1b[200~{text}\x1b[201~")])?;
    call_raw(machine, &["send-key", "-s", block, "-b", block, "enter"]).map(|_| ())
}

/// Closes the agent's terminal, which ends its program.
pub fn end(address: &str) -> Result<(), String> {
    call_raw(machine(address), &["block", "close", "-s", block(address), block(address)]).map(|_| ())
}

/// How long `interrupt` watches for the agent to stop.
const STOPS_IN: Duration = Duration::from_secs(10);

/// Presses the agent's stop key and watches it ten seconds: whether it
/// stopped.
pub fn interrupt(address: &str) -> Result<bool, String> {
    let (machine, block) = (machine(address), block(address));
    call_raw(machine, &["send-key", "-s", block, "-b", block, "escape"])?;
    let since = Instant::now();
    loop {
        // A terminal that is gone stopped too.
        let Ok(st) = call(machine, &["block", "call", "-s", block, "-b", block, "program_status"]) else {
            return Ok(true);
        };
        if st["records"][0]["state"] != "working" {
            return Ok(true);
        }
        if since.elapsed() >= STOPS_IN {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// `rex` on `machine`: the host Rex labels so, or here for "". Every block
/// command also passes `-s BLOCK`: in a Rex pane, as ot runs, Rex otherwise
/// looks for the block in that pane's session only.
fn rex(machine: &str) -> Command {
    let mut c = Command::new("rex");
    if !machine.is_empty() {
        // Once the app's tunnel dies, autostart would put an empty server at its socket for the app to find.
        c.args(["-S", &server(machine), "--autostart=false"]);
    }
    c
}

/// Where to reach Rex on host `machine`: the tunnel the Rex app holds to it
/// when it's connected there, else its label. Through the label every call
/// opens its own ssh tunnel, about 4s to crew; the app's answers in 0.3s.
fn server(machine: &str) -> String {
    let known = SERVERS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(machine).cloned();
    match known {
        Some((Some(tunnel), _)) => return tunnel,
        Some((None, at)) if at.elapsed() < LOOK_AGAIN => return machine.to_string(),
        _ => {}
    }
    let tunnel = app_tunnel(machine);
    SERVERS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(machine.to_string(), (tunnel.clone(), Instant::now()));
    tunnel.unwrap_or_else(|| machine.to_string())
}

/// How long ot reaches a host by its label before it looks for the app's tunnel again.
const LOOK_AGAIN: Duration = Duration::from_secs(60);

/// How Rex starts its error when nothing listens at the address, as when the app let a tunnel go.
const GONE: &str = "no Rex server is running";

/// Each host's tunnel, or that it had none when ot last looked.
static SERVERS: Mutex<Option<HashMap<String, (Option<String>, Instant)>>> = Mutex::new(None);

/// Forgets `machine`'s tunnel once a call through it failed, as the app may
/// have let it go: whether there was one, so the call is worth one more try.
fn forget(machine: &str) -> bool {
    let mut servers = SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    servers.as_mut().and_then(|m| m.remove(machine)).is_some_and(|(tunnel, _)| tunnel.is_some())
}

/// The Rex app's tunnel to `machine`'s server: one of the sockets in Rex's
/// ssh folder, named for no host, so the one serving the same sessions.
fn app_tunnel(machine: &str) -> Option<String> {
    let ids = |server: &str, wait: &str| -> HashSet<String> {
        let Ok(out) = Command::new("rex").args(["-S", server, "--autostart=false", "--timeout", wait, "ls", "--json"]).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
            return HashSet::new();
        };
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        v["sessions"].as_array().into_iter().flatten().filter_map(|s| s["session_id"].as_str().map(String::from)).collect()
    };
    let dir = std::path::Path::new(&std::env::var("HOME").ok()?).join("Library/Application Support/rex/ssh");
    let sockets: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "sock") && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("askpass")))
        .map(|p| format!("unix://{}", p.display()))
        .collect();
    if sockets.is_empty() {
        return None;
    }
    let theirs = ids(machine, "15s");
    sockets.into_iter().find(|s| !ids(s, "2s").is_disjoint(&theirs) && !theirs.is_empty())
}

/// What `c` printed, or Rex's reason it failed.
fn run(mut c: Command) -> Result<Vec<u8>, String> {
    let out = c.stdin(Stdio::null()).output().map_err(|e| format!("rex: {e}"))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(said.lines().find_map(|l| l.strip_prefix("Error: ")).unwrap_or(said.trim()).to_string())
}

/// What Rex on `machine` prints for `args`, or its reason it couldn't.
fn call_raw(machine: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let once = || {
        let mut c = rex(machine);
        c.args(args);
        run(c)
    };
    once().or_else(|e| if e.starts_with(GONE) && forget(machine) { once() } else { Err(e) })
}

/// What Rex on `machine` answers `args` with, as JSON.
fn call(machine: &str, args: &[&str]) -> Result<Value, String> {
    serde_json::from_slice(&call_raw(machine, args)?).map_err(|e| format!("rex: {e}"))
}

/// Lists the Claude Code terminals in every session on a Rex server in one
/// call, as each block's methods are only a call away inside it; with each
/// one's tab name, and its label, which start and tie set (UNLABELED).
const LIST: &str = r#"
local out = {}
local app = ""
for _, c in ipairs((rex.call("client.list") or {}).clients or {}) do
  if app == "" and c.info and c.info.kind == "app" then app = c.client_id end
end
for _, s in ipairs((rex.call("session.list") or {}).sessions or {}) do
  rex.call("session.attach", {session_id = s.session_id})
  local tabs = {}
  for _, w in ipairs((rex.call("session.view", {session_id = s.session_id}) or {}).windows or {}) do
    tabs[w.window_id] = w.label
  end
  for _, b in ipairs((rex.call("session.list_blocks", {session_id = s.session_id}) or {}).blocks or {}) do
    if b.creator_name == "com.superlogical.terminal" then
      local function m(name)
        return rex.call("block.method", {session_id = s.session_id, block_id = b.block_id, method = name}) or {}
      end
      for _, r in ipairs(m("program_status").records or {}) do
        if (r.effective_app or r.app) == "claude-code" then
          local p = m("process").foreground or {}
          table.insert(out, {block = b.block_id, label = b.label or "", title = m("title").title or "", tab = tabs[b.window_id] or "",
            state = r.state or "", msg = r.msg or "", at = r.updated_at or "", pid = p.pid, cwd = p.cwd or "",
            session = s.session_id, window = b.window_id or "", app = app})
          break
        end
      end
    end
  end
end
return out
"#;

/// Reads the agents, keeping each checkout's branch for BRANCHES_FOR and
/// what each stopped one's screen said.
#[derive(Default)]
struct Reader {
    /// By address, a stopped agent's status and since when, then what its
    /// screen said: read once, as it doesn't change until the status does.
    stopped: HashMap<String, ((String, String), Screen)>,
    /// By address, a working agent's trouble and when its screen was read
    /// for it, read again RETRIES_FOR later.
    retries: HashMap<String, (Instant, String)>,
    /// By machine ("" here) and checkout, the branch last found there.
    branches: HashMap<(String, String), String>,
    /// The checkouts read since `read`, which BRANCHES_FOR later are read
    /// again.
    fresh: HashSet<(String, String)>,
    read: Option<Instant>,
}

/// What a stopped agent's screen says (`screen`): whether its turn ended on
/// a question to you, and the API error it stopped on (api_error_of).
#[derive(Clone, Default)]
struct Screen {
    asks: bool,
    trouble: String,
}

impl Reader {
    /// The Claude Code agents on `machine` now; None when Rex there didn't
    /// answer, as a host that is down doesn't.
    fn read(&mut self, machine: &str) -> Option<Vec<Agent>> {
        let listed = call(machine, &["do", "-e", LIST, "--json"]).ok()?;
        if self.read.is_none_or(|t| t.elapsed() >= BRANCHES_FOR) {
            self.fresh.clear();
            self.read = Some(Instant::now());
        }
        let text = |t: &Value, k: &str| t[k].as_str().unwrap_or_default().to_string();
        let real = |p: &str| std::fs::canonicalize(p).ok();
        let here = std::env::current_dir().ok().and_then(|d| std::fs::canonicalize(d).ok());
        // Only this machine's: another's stay cached for its own read.
        let (mut stopped, others) = std::mem::take(&mut self.stopped).into_iter().partition::<HashMap<_, _>, _>(|(a, _)| self::machine(a) == machine);
        self.stopped = others;
        let list = listed.as_array().cloned().unwrap_or_default();
        let agents = list
            .iter()
            .map(|t| {
                let block = text(t, "block");
                let address = if machine.is_empty() { block } else { format!("{machine}/{block}") };
                let select = ["app", "session", "window"].map(|k| text(t, k));
                if !select.iter().any(String::is_empty) {
                    PLACES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(address.clone(), select);
                }
                let cwd = text(t, "cwd");
                let checkout = (machine.to_string(), cwd.clone());
                if self.fresh.insert(checkout.clone()) {
                    // Mid-rebase a checkout is on no branch for a moment;
                    // read then, it keeps the one it was on.
                    let now = branch(machine, &cwd);
                    if !now.is_empty() {
                        self.branches.insert(checkout.clone(), now);
                    }
                }
                let branch = self.branches.get(&checkout).cloned().unwrap_or_default();
                let word = text(t, "state");
                let status = match word.as_str() {
                    "working" => Status::Working,
                    "blocked" | "error" => Status::Blocked,
                    _ => Status::Stopped,
                };
                let since = text(t, "at");
                let at = since.parse::<jiff::Timestamp>().map_or_else(|_| jiff::Timestamp::now().as_second(), |t| t.as_second());
                let key = (word, since);
                let screen = match stopped.remove(&address).filter(|(was, _)| status == Status::Stopped && *was == key) {
                    Some((_, s)) => s,
                    None if status == Status::Stopped => {
                        let s = screen(&address);
                        Screen { asks: ends_on_question(&s), trouble: api_error_of(&s) }
                    }
                    None => Screen::default(),
                };
                if status == Status::Stopped {
                    self.stopped.insert(address.clone(), (key, screen.clone()));
                }
                let trouble = match status {
                    Status::Working => self.retrying(&address),
                    _ => screen.trouble,
                };
                // A turn that ended on a question waits on you as a prompt does.
                let status = if status == Status::Stopped && screen.asks { Status::Blocked } else { status };
                let (tab, title) = (text(t, "tab"), text(t, "title"));
                // Rex on a Mac labels a tab with its terminal's title.
                let titled = claudes(&title) && (tab == title || is_placeholder(&tab) || !named(&tab, &text(t, "window")));
                let name = name_of(&tab, &text(t, "window"), &title, &cwd);
                Agent {
                    name,
                    status,
                    said: text(t, "msg"),
                    at,
                    pid: t["pid"].as_u64().map(|p| p as u32),
                    branch,
                    on: Some(text(t, "label")).filter(|l| l != UNLABELED).unwrap_or_default(),
                    shared: (machine.is_empty() && here.is_some() && real(&cwd) == here)
                        || (machine == crate::swarm::CREW && std::path::Path::new(&cwd).file_name().is_some_and(|f| f == crate::swarm::CREW_CHECKOUT)),
                    trouble,
                    titled,
                    address,
                }
            })
            .collect();
        Some(agents)
    }
}

/// What Rex's sidebar calls a Claude, so it goes by one name in both: its
/// tab's name if someone gave it one, else what Claude titles its terminal
/// (its `claude -n` name, or what it's on once past its first screens), else
/// the program and its folder.
fn name_of(tab: &str, window: &str, title: &str, cwd: &str) -> String {
    // A placeholder only holds the tab until tabname names it from the title.
    if named(tab, window) && !(is_placeholder(tab) && claudes(title)) {
        return tab.to_string();
    }
    if claudes(title) {
        return title.to_string();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let at = match cwd.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => cwd.to_string(),
    };
    format!("claude {at}")
}

/// A tab name that only holds a Claude's place until tabname names it from
/// Claude's title: "claude", or "claude-2" for the `n`th on crew, whose
/// keeper resumes only Claudes in named tabs.
pub fn placeholder(n: usize) -> String {
    if n == 0 { "claude".into() } else { format!("claude-{n}") }
}

fn is_placeholder(tab: &str) -> bool {
    tab == "claude" || tab.strip_prefix("claude-").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether someone named the tab; Rex names one nobody did "Window " and
/// the end of its ID.
fn named(tab: &str, window: &str) -> bool {
    !tab.is_empty() && !window.strip_prefix("window:").is_some_and(|id| tab == format!("Window {}", &id[id.len().saturating_sub(8)..]))
}

/// Whether `title` is one Claude gave its terminal, past its first screens.
fn claudes(title: &str) -> bool {
    !title.is_empty() && title != "Claude Code"
}

/// Whether Rex reaches `machine` now; a stopped VM it doesn't. A host's
/// answer takes a round trip over ssh, seconds on crew.
pub fn reaches(machine: &str) -> bool {
    call_raw(machine, &["do", "-e", "return 1"]).is_ok()
}

/// The agents on every machine now, read once, as after a machine comes up
/// and before `watch` says so.
pub fn agents() -> Vec<Agent> {
    let mut reader = Reader::default();
    let mut machines = vec![String::new()];
    machines.extend(hosts().into_iter().map(|(label, _)| label));
    machines.iter().filter_map(|m| reader.read(m)).flatten().collect()
}

/// How long a working agent's screen is trusted to say it isn't retrying.
const RETRIES_FOR: Duration = Duration::from_secs(30);

impl Reader {
    /// The API retry a working agent waits out, from its screen read at
    /// most every RETRIES_FOR; empty when it waits on none.
    fn retrying(&mut self, address: &str) -> String {
        if let Some((_, trouble)) = self.retries.get(address).filter(|(read, _)| read.elapsed() < RETRIES_FOR) {
            return trouble.clone();
        }
        let trouble = retry_of(&screen(address));
        self.retries.insert(address.to_string(), (Instant::now(), trouble.clone()));
        trouble
    }
}

/// The line Claude Code shows while it waits to try the API again, from
/// the spinner's row ("✻ Waiting for API response · will retry in 2m 27s ·
/// check your network"), after the spinner; empty when there is none.
fn retry_of(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let tail = &lines[lines.len().saturating_sub(15)..];
    let waiting = tail.iter().rev().filter_map(|l| l.split_once(' ')).find(|(mark, rest)| {
        mark.chars().count() == 1 && !mark.chars().all(char::is_alphanumeric) && rest.starts_with("Waiting for API response")
    });
    waiting.map_or(String::new(), |(_, rest)| rest.to_string())
}

/// The API error a stopped agent's last word was, as Claude Code wrote it
/// ("API Error: Connection lost mid-response…"); empty when it was not.
fn api_error_of(screen: &str) -> String {
    let last = screen.lines().map(str::trim).filter(|l| l.starts_with(['●', '⏺'])).last();
    let said = last.map(|l| l.trim_start_matches(['●', '⏺']).trim()).unwrap_or_default();
    if said.starts_with("API Error:") { said.to_string() } else { String::new() }
}

/// The agent's screen as text, scrollback included, its wrapped lines
/// joined; empty when Rex can't read it.
fn screen(address: &str) -> String {
    let read = call_raw(machine(address), &["capture", "-s", block(address), "-b", block(address), "--trim", "--unwrap"]).unwrap_or_default();
    String::from_utf8_lossy(&read).into_owned()
}

/// Whether the turn closed last on the screen ended on a question: in
/// Claude's last word, from its last ● (⏺ before Claude Code 2.1) down to
/// the turn's close, never above the prompt that started the turn.
fn ends_on_question(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().collect();
    let Some(end) = lines.iter().rposition(|l| l.trim_start().starts_with('✻')) else {
        return false;
    };
    let at = |marks: &[char]| lines[..end].iter().rposition(|l| l.trim_start().starts_with(marks));
    let start = at(&['●', '⏺']).max(at(&['❯'])).unwrap_or(0);
    crate::claude::questions(&lines[start..end].join("\n"))
}

/// The label Rex gives a terminal nobody labeled. In the ot session a
/// terminal's label is the branch or ticket its Claude is for: start labels
/// it so, and LIST reads labels there only.
const UNLABELED: &str = "shell";

/// How long a host gets to answer a branch read.
const SSH_FOR: &str = "ConnectTimeout=10";

/// The branch checked out at `cwd` on `machine` ("" for here); empty when
/// git can't say.
fn branch(machine: &str, cwd: &str) -> String {
    let git = ["git", "-C", cwd, "branch", "--show-current"];
    let mut c = if machine.is_empty() {
        Command::new(git[0])
    } else {
        let Some(target) = ssh_target(machine) else {
            return String::new();
        };
        let mut c = Command::new("ssh");
        c.args(["-o", "BatchMode=yes", "-o", SSH_FOR, &target, git[0]]);
        c
    };
    c.args(&git[1..])
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Runs `script` under bash on `machine` over ssh, with `args`, for at most
/// `secs`; the host's own `timeout` ends it there. False when it couldn't
/// run or failed.
pub fn bash_on(machine: &str, script: &str, args: &[&str], secs: u32) -> bool {
    let Some(target) = ssh_target(machine) else {
        return false;
    };
    let mut c = Command::new("ssh");
    c.args(["-o", "BatchMode=yes", "-o", SSH_FOR, &target, "timeout", &secs.to_string(), "bash", "-s", "--"]).args(args);
    let Ok(mut child) = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let _ = child.stdin.take().map(|mut i| i.write_all(script.as_bytes()));
    child.wait().is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_turn_ends_on_a_question_when_claudes_last_line_above_its_close_asks_one() {
        let screen = |last: &str| format!("⏺ Bash(git push)\n⏺ The ticket is updated.\n  {last}\n\n✻ Baked for 1m 38s · done 6:26 AM\n────\n❯ \n────\n  ~/project  main");
        assert!(ends_on_question(&screen("Should !12_345 wait for the check, or ship now?")));
        assert!(ends_on_question(&screen("Should it wait? I'd hold it until the check lands.")), "mid-message too");
        assert!(!ends_on_question(&screen("Nothing else needs you.")));
        assert!(!ends_on_question("⏺ Want it?\n✻ Baked · done\n⏺ Pushed.\n✻ Baked · done"), "only the last turn's word counts");
        assert!(!ends_on_question("⏺ Ship it?\n✻ Baked · done\n❯ yes\n● Bash(git push)\n● Shipped.\n✻ Baked · done"), "● marks a message too");
        assert!(!ends_on_question("❯ \n  ~/project  main"), "no turn closed on the screen");
    }

    #[test]
    fn rex_reads_the_message_as_base64() {
        assert_eq!(base64(b"Merge !12_345?"), "TWVyZ2UgITEyXzM0NT8=");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn a_screen_says_when_the_api_holds_claude_up() {
        let retrying = "● Bash(cargo test)\n\n✻ Waiting for API response · will retry in 2m 27s · check your network\n\n❯ \n  ~/project  main";
        assert_eq!(retry_of(retrying), "Waiting for API response · will retry in 2m 27s · check your network");
        let told = "● It shows Waiting for API response · will retry in 2m when that happens.\n  Waiting for API response is the spinner's text.\n✻ Baked · done\n❯ ";
        assert_eq!(retry_of(told), "", "a message naming it isn't it");
        let broke = "● Bash(cargo test)\n  ⎿ ok\n● API Error: Connection lost mid-response. The response above may be incomplete.\n\n❯ ";
        assert_eq!(api_error_of(broke), "API Error: Connection lost mid-response. The response above may be incomplete.");
        assert_eq!(api_error_of("● API Error: Connection lost mid-response.\n❯ go on\n● Picked it back up.\n❯ "), "", "only its last word counts");
    }

    #[test]
    fn a_claude_goes_by_the_name_rex_gives_it() {
        let home = std::env::var("HOME").unwrap();
        let w = "window:01a24979-a0f6-7501-a87c-1214ae4e38e7";
        assert_eq!(name_of("OT", w, "Claude Code", "/x"), "OT", "a tab you named");
        assert_eq!(name_of("Window ae4e38e7", w, "Big one request", "/x"), "Big one request", "a tab nobody named goes by Claude's title");
        assert_eq!(name_of("Window ae4e38e7", w, "Claude Code", &format!("{home}/project")), "claude ~/project");
        assert_eq!(name_of("", w, "", "/srv/project"), "claude /srv/project");
    }

    #[test]
    fn a_change_is_a_terminal_coming_going_or_a_program_saying_its_status() {
        let block = |name: &str| json!({"type": "session_event", "payload": {"session_id": "session:1", "event": {"type": "block_event", "payload": {"block_id": "block:1", "name": name, "payload": {}}}}});
        let session = |kind: &str| json!({"type": "session_event", "payload": {"session_id": "session:1", "event": {"type": kind, "payload": {}}}});
        assert!(changes(&block("program_status_changed")));
        assert!(changes(&block("child_exited")));
        assert!(changes(&session("block_closed")));
        assert!(changes(&json!({"type": "session_created", "payload": {}})));
        assert!(!changes(&block("size_changed")));
        assert!(!changes(&session("client_connected")), "a read attaching to a session isn't one, or each read would wake the next");
        assert!(!changes(&json!({"type": "client_joined", "payload": {}})));
    }
}

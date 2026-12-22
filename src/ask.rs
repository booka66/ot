//! One turn of Claude Code that ot runs for an answer in a shape it names:
//! a rebase's conflicts settled (rebase.rs), which of a stack can go out
//! in one deploy (judge.rs), a change's tour (tour.rs), all on Opus; or
//! where an agent's work stands (brief.rs), on Haiku. With only the tools
//! it is given, no MCP or slash commands, and never stopping to ask
//! permission.
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{BufRead as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Claude's `model` in `dir`, also reading `run`, fed `prompt`: its
/// answer, as `schema` has it, or why it gave none. Everything it said is
/// kept in `run`.
pub fn claude(model: &str, dir: &Path, run: &Path, tools: &str, schema: &str, prompt: &str) -> Result<Value, String> {
    let err = File::create(run.join("claude.err")).map_err(|e| e.to_string())?;
    let run_dir = run.to_string_lossy().into_owned();
    let mut child = Command::new("claude")
        .args(["-p", "--model", model, "--tools", tools, "--add-dir", &run_dir])
        .args(["--strict-mcp-config", "--disable-slash-commands", "--permission-prompts", "none"])
        .args(["--permission-mode", "acceptEdits", "--output-format", "json", "--json-schema", schema])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(err)
        .spawn()
        .map_err(|e| format!("Claude isn't here: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let text = prompt.to_string();
    let feed = std::thread::spawn(move || stdin.write_all(text.as_bytes()));
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = feed.join();
    let _ = std::fs::write(run.join("claude.json"), &out.stdout);
    answer(serde_json::from_slice(&out.stdout).map_err(|_| "Claude stopped without an answer".to_string())?)
}

/// Where a turn `hearing` runs keeps its stream, in its run.
const STREAM: &str = "claude.jsonl";

/// A turn that only looks, and outlives ot: Claude writes its stream to
/// claude.jsonl in `run`, holding a lock on it while it works, so asking
/// in `run` again, from this ot or a later one, hears that turn rather
/// than asking twice, and a turn that answered while ot was closed is read
/// back. `heard` is handed each event from the first (Claude Code's
/// stream-json lines: its thinking as it grows, its answer as it is
/// written), for a caller that shows the wait. Of its `tools`, what
/// `allowed` names runs ("Bash(git show:*)") and the rest is refused,
/// edits too, since what it reads may be written by anyone.
pub fn hearing(model: &str, dir: &Path, run: &Path, tools: &str, allowed: &[&str], schema: &str, prompt: &str, heard: &mut dyn FnMut(&Value)) -> Result<Value, String> {
    let path = run.join(STREAM);
    // The lock is on a file, and a new stream replaces the file at `path`.
    let current = |f: &File| f.metadata().ok().map(|m| m.ino()) == std::fs::metadata(&path).ok().map(|m| m.ino());
    loop {
        let stream = OpenOptions::new().create(true).append(true).open(&path).map_err(|e| e.to_string())?;
        let child = if stream.try_lock().is_ok() && current(&stream) {
            if let Some(all) = result(&path).filter(|all| all["is_error"] != true) {
                return answer(all);
            }
            // A new file, so whoever still reads the old one reads it whole;
            // Claude holds its lock from here.
            let new = run.join("claude.jsonl.new");
            let _ = std::fs::remove_file(&new);
            let out = OpenOptions::new().create_new(true).append(true).open(&new).map_err(|e| e.to_string())?;
            out.lock().map_err(|e| e.to_string())?;
            std::fs::write(run.join("prompt"), prompt).map_err(|e| e.to_string())?;
            let run_dir = run.to_string_lossy().into_owned();
            let child = Command::new("claude")
                .args(["-p", "--model", model, "--tools", tools, "--add-dir", &run_dir])
                .args(allowed.iter().flat_map(|a| ["--allowedTools", a]))
                .args(["--strict-mcp-config", "--disable-slash-commands", "--permission-prompts", "none"])
                .args(["--permission-mode", "dontAsk", "--json-schema", schema])
                .args(["--output-format", "stream-json", "--verbose", "--include-partial-messages"])
                .current_dir(dir)
                // Its own process group, so quitting ot or closing its
                // terminal leaves it to finish, and `stop` ends its tools
                // with it.
                .process_group(0)
                .stdin(File::open(run.join("prompt")).map_err(|e| e.to_string())?)
                .stdout(out)
                .stderr(File::create(run.join("claude.err")).map_err(|e| e.to_string())?)
                .spawn()
                .map_err(|e| format!("Claude isn't here: {e}"))?;
            std::fs::write(run.join(PID), child.id().to_string()).map_err(|e| e.to_string())?;
            std::fs::rename(&new, &path).map_err(|e| e.to_string())?;
            Some(child)
        } else {
            None
        };
        drop(stream);
        let all = follow(&path, heard);
        if let Some(mut child) = child {
            let _ = child.wait();
            return all.map_or(Err("Claude stopped without an answer".into()), answer);
        }
        if let Some(all) = all {
            return answer(all);
        }
        // Whoever wrote what was heard stopped without a word: ask.
    }
}

/// Where a turn `hearing` started keeps its process id, which is also its
/// group's.
const PID: &str = "pid";

/// Stops the turn answering in `run`, tools and all, if one still is:
/// for when nobody will read what it says.
pub fn stop(run: &Path) {
    // Only while Claude holds its stream's lock is the id kept its own; an
    // ended turn's may be anyone's by now.
    if !answering(run) {
        return;
    }
    if let Ok(pid) = std::fs::read_to_string(run.join(PID)) {
        let _ = Command::new("kill").args(["-s", "TERM", "--", &format!("-{}", pid.trim())]).status();
    }
}

/// Whether Claude has been asked in `run` and hasn't failed: it is
/// answering there, it answered, or it was cut off, which `hearing` asks
/// again.
pub fn asked(run: &Path) -> bool {
    let path = run.join(STREAM);
    path.exists() && result(&path).is_none_or(|all| all["is_error"] != true)
}

/// Whether Claude is answering in `run` now: it holds its stream's lock
/// while it works, and a turn cut off holds none.
pub fn answering(run: &Path) -> bool {
    File::open(run.join(STREAM)).is_ok_and(|stream| stream.try_lock_shared().is_err())
}

/// Whether Claude has answered in `run`, and not with a failure.
pub fn answered(run: &Path) -> bool {
    result(&run.join(STREAM)).is_some_and(|all| all["is_error"] != true)
}

/// What Claude answered in `run`, if it has and not with a failure.
pub fn said(run: &Path) -> Option<Value> {
    answer(result(&run.join(STREAM))?).ok()
}

/// A turn's last word: its answer, as its schema has it, or why it gave none.
fn answer(all: Value) -> Result<Value, String> {
    if all["is_error"] == true {
        return Err(all["result"].as_str().unwrap_or("Claude stopped without an answer").to_string());
    }
    Ok(all["structured_output"].clone())
}

/// The last word of the stream at `path`, which is its last line.
fn result(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    let all: Value = serde_json::from_str(text.lines().last()?).ok()?;
    (all["type"] == "result").then_some(all)
}

/// The stream at `path` as it is written: each event to `heard`, then its
/// last word, or none when its writer stopped without one.
fn follow(path: &Path, heard: &mut dyn FnMut(&Value)) -> Option<Value> {
    let file = File::open(path).ok()?;
    let mut lines = std::io::BufReader::new(&file);
    let mut line = String::new();
    loop {
        // Asked before reading, so all it wrote is there to read.
        let gone = file.try_lock_shared().is_ok();
        if gone {
            let _ = file.unlock();
        }
        while lines.read_line(&mut line).is_ok_and(|n| n > 0) && line.ends_with('\n') {
            match serde_json::from_str::<Value>(&line) {
                Ok(v) if v["type"] == "result" => return Some(v),
                Ok(v) => heard(&v),
                Err(_) => {}
            }
            line.clear();
        }
        if gone {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_nobody_will_read_is_stopped_with_its_tools_and_an_ended_ones_id_is_left_alone() {
        let run = std::env::temp_dir().join(format!("ot-test-stop-{}", std::process::id()));
        std::fs::create_dir_all(&run).unwrap();
        // As `hearing` leaves a turn while Claude works, a tool running.
        let out = File::create(run.join(STREAM)).unwrap();
        out.lock().unwrap();
        let mut claude = Command::new("sh").args(["-c", "sleep 30 & echo; wait"]).process_group(0).stdout(out).spawn().unwrap();
        std::fs::write(run.join(PID), claude.id().to_string()).unwrap();
        while std::fs::metadata(run.join(STREAM)).unwrap().len() == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        stop(&run);
        // The stream is let go once all that wrote it has stopped.
        let stream = File::open(run.join(STREAM)).unwrap();
        let let_go = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            stream.try_lock_shared().is_ok_and(|()| stream.unlock().is_ok())
        });
        assert!(let_go, "the turn or its tool is still at work");
        claude.wait().unwrap();
        // Ended, its id may be another's now.
        let mut other = Command::new("sleep").arg("30").process_group(0).spawn().unwrap();
        std::fs::write(run.join(PID), other.id().to_string()).unwrap();
        stop(&run);
        std::thread::sleep(Duration::from_millis(100));
        assert!(other.try_wait().unwrap().is_none(), "an ended turn's id was stopped");
        other.kill().unwrap();
        std::fs::remove_dir_all(&run).unwrap();
    }
}

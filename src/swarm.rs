//! The ticket swarm's plans in ~/ot-slots/.swarm: which agents it started
//! for which Linear project, so the board can list a lead under its project.
use serde::Deserialize;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Swarm {
    /// Linear's id for the project: "P-AP-494".
    pub project: String,
    pub title: String,
    /// Its page in Linear, as a ticket's project_url has it.
    pub url: String,
    pub chains: Vec<Chain>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Chain {
    /// Its agent's name in Rex, after its bottom ticket: "ap-1055".
    pub agent: String,
    /// The machine it runs on, as Rex labels the host; empty for here.
    pub machine: String,
    /// Its clone, on that machine.
    pub worktree: String,
    pub tickets: Vec<ChainTicket>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ChainTicket {
    /// Linear's id: "AP-1041".
    pub id: String,
}

/// The name in Rex of the agent whose chain has the ticket `id`.
pub fn builder<'a>(swarms: &'a [Swarm], id: &str) -> Option<&'a str> {
    swarms.iter().flat_map(|s| &s.chains).find(|c| c.tickets.iter().any(|t| t.id == id)).map(|c| c.agent.as_str())
}

impl Swarm {
    /// Whether it started the agent named `name`: a chain's, or its lead.
    pub fn started(&self, name: &str) -> bool {
        self.chains.iter().any(|c| c.agent == name) || self.led_by(name)
    }

    /// Whether `name` is its lead's, which is named after the project
    /// ("lead-p-ap-494").
    pub fn led_by(&self, name: &str) -> bool {
        name.to_lowercase().ends_with(&format!("-{}", self.project.to_lowercase()))
    }
}

/// Every plan, by project; a file that isn't one is passed over.
pub fn read() -> Vec<Swarm> {
    let dir = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("ot-slots/.swarm");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut swarms: Vec<Swarm> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| serde_json::from_slice(&std::fs::read(p).ok()?).ok())
        .collect();
    swarms.sort_by(|a, b| a.project.cmp(&b.project));
    swarms
}

/// The machine `wake` starts, as Rex labels the host.
pub const CREW: &str = "crew";

/// Crew's checkout, from its home: ␣cr's Claudes share it whatever they work
/// on, so its branch says nothing of theirs. The real folder, not a
/// link to it, since Rex reports a process's cwd with links resolved.
pub const CREW_CHECKOUT: &str = "project";

/// Starts the VM the swarm runs on and resumes its agents (`crew up`); a failure stays on the screen until you press enter.
pub fn wake() -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", r#""$0" up || { printf '\ncrew up failed; enter goes back to ot. '; read _; exit 1; }"#]).arg(crew());
    c
}

/// Your script that starts it: `crew up [names]`.
fn crew() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/ot/crew")
}

/// A Claude crew ran when it went down, as its keeper last recorded it
/// (synced home every 15 minutes), which `wake_only` brings back.
#[derive(Clone, Debug, PartialEq)]
pub struct Lost {
    pub name: String,
    /// The branch ot seats it on, if it was tied to a row.
    pub on: Option<String>,
}

/// The Claudes crew's keeper last recorded, by name.
pub fn lost() -> Vec<Lost> {
    let at = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("ot-slots/.swarm/.crew/agents.json");
    std::fs::read(at).map_or(vec![], |b| recorded(&b))
}

fn recorded(json: &[u8]) -> Vec<Lost> {
    let Ok(serde_json::Value::Object(agents)) = serde_json::from_slice(json) else {
        return vec![];
    };
    let mut lost: Vec<Lost> = agents
        .into_iter()
        .map(|(name, a)| Lost { name, on: a["labels"]["ot.on"].as_str().map(String::from) })
        .collect();
    lost.sort_by(|a, b| a.name.cmp(&b.name));
    lost
}

/// `wake` with only `names` back, unseen and outliving ot; crew forgets the
/// rest. Blocks until crew up ends, then says why it failed.
pub fn wake_only(names: &[String]) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    // A pipe dies with ot, and crew up's next echo into one killed it halfway.
    let log = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Logs/crew-up.log");
    let out = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let status = Command::new(crew())
        .arg("up")
        .args(names)
        .stdin(Stdio::null())
        .stdout(out.try_clone().map_err(|e| e.to_string())?)
        .stderr(out)
        // Its own group, so the ctrl-c or hangup that ends ot doesn't reach it.
        .process_group(0)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        return Ok(());
    }
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    Err(said.lines().filter(|l| l.starts_with("crew")).last().unwrap_or("crew up failed").to_string())
}

/// Every checkout on crew brought up to origin's `main`, as git::forward does
/// here, since nothing on the VM moves it; a VM that is down is left down.
pub fn forward(main: &str) {
    // ssh fails at once on a VM that is down; crew's `timeout` ends a slow fetch after a minute.
    crate::terminal::bash_on(CREW, FORWARD, &[main], 60);
}

/// forward's script, `main` as $1: fast-forward only, never under changes.
/// One GitLab fetch into ~/project, which each clone in ~/ot-slots fetches from.
const FORWARD: &str = r#"
m=$1
git -C ~/project fetch -q --no-tags --no-write-fetch-head origin "+refs/heads/$m:refs/remotes/origin/$m" || exit
for d in ~/project ~/ot-slots/*/; do
  [ -d "$d/.git" ] || continue
  [ "$d" = ~/project ] || git -C "$d" fetch -q --no-tags --no-write-fetch-head ~/project "+refs/remotes/origin/$m:refs/remotes/origin/$m" || continue
  if [ "$(git -C "$d" branch --show-current)" = "$m" ]; then
    [ -z "$(git -C "$d" status --porcelain --untracked-files=no)" ] && git -C "$d" merge -q --ff-only "origin/$m"
  else
    git -C "$d" fetch -q --no-write-fetch-head . "origin/$m:$m"
  fi
done
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn sh(dir: &Path, cmd: &str) {
        let out = Command::new("sh").arg("-c").arg(cmd).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "{cmd}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn every_checkout_on_crew_follows_origins_main() {
        let home = std::env::temp_dir().join(format!("ot-test-crew-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("ot-slots")).unwrap();
        let g = "git -c user.name=t -c user.email=t@t -c commit.gpgsign=false";
        sh(&home, &format!("git init -q --bare origin && git clone -q origin project 2>/dev/null && cd project && git switch -q -c main && {g} commit -q --allow-empty -m one && git push -q origin main"));
        // Cloned from ~/project, as crew's slot does.
        sh(&home, "git clone -q project ot-slots/away && git -C ot-slots/away switch -q -c work");
        sh(&home, "git clone -q project ot-slots/dirty && echo x > ot-slots/dirty/f && git -C ot-slots/dirty add f");
        sh(&home, &format!("git clone -q -b main origin other && cd other && {g} commit -q --allow-empty -m two && git push -q origin main"));

        Command::new("bash").args(["-c", FORWARD, "forward", "main"]).env("HOME", &home).status().unwrap();
        let main = |repo: &str| {
            let out = Command::new("git").args(["-C", repo, "log", "-1", "--format=%s", "main"]).current_dir(&home).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let got = [main("project"), main("ot-slots/away"), main("ot-slots/dirty")];
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(got, ["two", "two", "one"], "~/project, a clone on a branch, a clone on main with a change");
    }
}

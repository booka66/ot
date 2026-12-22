//! A Claude's Rex tab that nobody named goes by the one or two lowercase
//! words Haiku makes of Claude's own title, here and on every host, so
//! ot and Rex's sidebar list short names. Each title is read once a run,
//! off the caller's thread, one read at a time. A name another Claude has
//! gets a number, as crew-keeper resumes one agent a name after a restart.
use crate::{ask, terminal};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The tabs and titles already handed to Haiku this run.
static ASKED: Mutex<Option<HashSet<(String, String)>>> = Mutex::new(None);
static READING: Mutex<()> = Mutex::new(());
/// The name given each tab this run, by address: a look at the tabs from
/// before a rename still has the old one.
static GIVEN: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["name"],"properties":{"name":{"type":"string"}}}"#;

/// Names the tab of each of `agents` that goes by Claude's title, keeping
/// Haiku's runs in `run`.
pub fn name(agents: &[terminal::Agent], run: &Path) {
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    let asked = asked.get_or_insert_with(HashSet::new);
    for a in agents.iter().filter(|a| a.titled && asked.insert((a.address.clone(), a.name.clone()))) {
        let (address, title, run) = (a.address.clone(), a.name.clone(), run.to_path_buf());
        let others: Vec<String> = agents.iter().filter(|o| o.address != a.address && !o.titled).map(|o| o.name.clone()).collect();
        std::thread::spawn(move || {
            // A title already one word, like the `ap-4` a swarm's Claude was
            // started with, is the name as it is.
            let short = if title.contains(char::is_whitespace) {
                // Held until its name is in GIVEN, so the next read is told it.
                let _one = READING.lock().unwrap_or_else(|e| e.into_inner());
                let mut taken = others;
                if let Some(given) = GIVEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    taken.extend(given.iter().filter(|(at, _)| **at != address).map(|(_, g)| g.clone()));
                }
                let Ok(words) = shorten(&title, &taken, &run) else { return };
                let free = unused(&words, |n| taken.iter().any(|t| t == n));
                GIVEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(address.clone(), free.clone());
                free
            } else {
                title
            };
            let _ = terminal::rename(&address, &short);
        });
    }
}

/// `name`, or with the first number from 2 up that makes it a name not `taken`.
fn unused(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut free = name.to_string();
    let mut n = 2;
    while taken(&free) {
        free = format!("{name}{n}");
        n += 1;
    }
    free
}

fn shorten(title: &str, taken: &[String], run: &PathBuf) -> Result<String, String> {
    std::fs::create_dir_all(run).map_err(|e| e.to_string())?;
    let prompt = format!(
        "Name a terminal tab for the work this title describes, in one or two lowercase words, so its owner can tell at a glance which of their many tabs it is.\n\n\
Take the words from the title that say what is particular to this work. One word is best when it alone brings the work to mind. Add a second when the first is vague by itself (long, shared, missing, writer), so the two together name the thing. The owner's tabs are nearly all about the same few products and areas, so a word for one of those (ot, rex, claude, agent, server, client, queue, draft) is never the name alone, only the second word beside a particular one. Leave out words for the kind of work (fix, test, status, bug, event). A customer's or an outside vendor's name is a good one when the title has it. Keep it short. Use real words or names, never run together or cut short.\n\n\
\"Ot tour loads the wrong rules\" is tour. \"Session expiry reminder test\" is expiry. \"Missing orders in export\" is missing orders. \"Acme sync paused\" is acme.\n\n\
Other tabs have these names, so use none of them: {}\n\n\
Title: {title}\n",
        taken.join(", ")
    );
    let said = ask::claude("haiku", run, run, "", SCHEMA, &prompt)?;
    tidy(said["name"].as_str().unwrap_or_default()).ok_or_else(|| "Haiku gave no name".into())
}

/// `said` as a tab name: its first two words, in lowercase.
fn tidy(said: &str) -> Option<String> {
    let said = said.to_lowercase();
    let words: Vec<&str> = said
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .take(2)
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_at_most_two_words() {
        assert_eq!(tidy("Opt-out flag\n").as_deref(), Some("opt out"));
        assert_eq!(tidy("50/50 rollout").as_deref(), Some("50/50 rollout"));
        assert_eq!(tidy("\"acme\"").as_deref(), Some("acme"));
        assert_eq!(tidy(" - "), None);
    }

    #[test]
    fn a_name_another_claude_has_gets_the_next_free_number() {
        let tabs = ["parsers", "parsers2"];
        assert_eq!(unused("lexer", |n| tabs.contains(&n)), "lexer");
        assert_eq!(unused("parsers", |n| tabs.contains(&n)), "parsers3");
    }
}

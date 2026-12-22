//! Claude on a remote machine reads a pasted image with xclip and the machine has no clipboard, so while
//! attached the Mac's clipboard image is kept at REMOTE there, for an `xclip` there that prints it.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

const WATCH: &str = include_str!("clipboard.js");
const REMOTE: &str = "~/.cache/ot/clipboard.png";

/// The Mac's clipboard image, kept on an ssh host until dropped.
pub struct Mirror(Child);

impl Drop for Mirror {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts keeping the clipboard image on `target`, or None if osascript
/// won't start.
pub fn mirror(target: String) -> Option<Mirror> {
    let local = std::env::temp_dir().join(format!("ot-clipboard-{}.png", std::process::id()));
    let mut watch = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", WATCH])
        .arg(&local)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let said = BufReader::new(watch.stderr.take()?);
    std::thread::spawn(move || {
        // JXA's console.log writes to stderr. The loop ends when the watcher is killed.
        for line in said.lines().map_while(Result::ok) {
            let (script, input) = match line.as_str() {
                "image" => (
                    format!("mkdir -p ~/.cache/ot && cat > {REMOTE}.part && mv {REMOTE}.part {REMOTE}"),
                    std::fs::File::open(&local).map_or(Stdio::null(), Stdio::from),
                ),
                "none" => (format!("rm -f {REMOTE}"), Stdio::null()),
                _ => continue,
            };
            // One shared connection: the first is slow, later ones are quick.
            let _ = Command::new("ssh")
                .args(["-o", "BatchMode=yes", "-o", "ControlMaster=auto", "-o", "ControlPath=/tmp/ot-clip-%C"])
                .args(["-o", "ControlPersist=600", &target, &script])
                .stdin(input)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    });
    Some(Mirror(watch))
}

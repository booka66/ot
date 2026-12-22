# ot

Your GitLab merge requests as a board in the terminal, and a review of one in nvim that you read by the functions and types it changed instead of file by file.

The board groups your MRs into stacks and says the one thing each needs next: rebase it, ask for review, answer threads, merge it. It keeps itself current without you refreshing. It can rebase a whole stack here and land it one MR at a time, and it asks before it merges or pushes anything of yours. If you use Claude Code, your sessions show on the MR or ticket they're working on.

## Install

```
cargo install --git https://github.com/booka66/ot
```

Run `ot` in a checkout whose `origin` is a GitLab project. It uses `GITLAB_TOKEN` if set, or else the token `glab auth login` saved. Press `?` anywhere for the keys, or space for a menu of what can follow.

## What it uses

- git, and nvim for reviews. ot brings its own nvim plugin, and your config and LSP load as usual.
- The `claude` CLI for the parts Claude does: settling rebase conflicts, deciding which MRs in a stack can ship in one deploy, the tour of a change (`space m t`), short names for its Rex tabs, and a line on where a stopped agent left things.
- Optionally [Rex](https://www.superlogical.com/rex/docs), to show the Claudes running in its tabs, here and on the hosts it reaches, and to start, name, move and jump to them from the board.
- Optionally ffmpeg for video thumbnails in descriptions, and cliamp with yt-dlp for the music screen.

Built and used on macOS. Notifications are macOS only, and Linux is untested.

## Settings

All in git config, so set them globally or per repo.

```
git config --add ot.prefix you/        taken off your branch names; repeat for more
git config ot.staleJob stale-check     the CI job that fails an old base
git config ot.staleDays 4              how old that job lets a base get
git config ot.approvalJob needs-review the CI job that fails until an MR is approved, so it
                                       reads as waiting on review, not as a broken pipeline
git config ot.deployJob deploy-prod    the job that deploys to production; landing waits on it
git config ot.lintCommand 'make lint'  run on what Claude settled in a rebase, with
                                       GIT_BASE_REF and OT_CHANGED_FILES set
git config ot.slackToken xoxb-…        a Slack token with users:read.email, so cc completes emails
git config ot.linearKey lin_api_…      a Linear personal API key, so your tickets show with your MRs
git config ot.linearSince 2026-11-01   only tickets in projects made since then
git config --add ot.agent bot-user     an agent that opens MRs for you; they get a section
git config --add ot.alsoProject a/b    another project whose MRs show too; repeat for more
```

Two files change how Claude tours a change, and neither is needed. `.agents/review-rules.md` on the repo's main holds your team's review rules in numbered sections, and the tour checks the change against them. `~/.config/ot/review-voice.md` holds review comments you've written, so the ones it drafts sound like you.

## Claudes on a remote machine

`space c r` starts a Claude on a remote machine instead of here. ot expects:

- a Rex host labeled `crew`, with your repo at `~/project` and any more clones under `~/ot-slots/`
- an executable at `~/.config/ot/crew` on your own machine. `crew up` starts the remote one, and `crew up name…` starts it with only those Claudes resumed.

Without them, everything else works the same.

## Also here

`zen/` is a small Firefox and Zen extension that switches to the tab already showing a page when a link is opened from outside the browser, so opening one from the board doesn't stack up MR tabs.

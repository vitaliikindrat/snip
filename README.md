# snip

A personal activity timer for Linux. One binary that is both a CLI and a
terminal UI, with no background process, plus a small optional server that
only moves data between your devices.

snip answers one question: what am I doing right now, and how much of it have
I done? You name an activity ("kubernetes in action book", "guitar"), start
it, and stop it.

```
$ snip start kube --create
started: kube
$ snip status
running: kube 42:10 (today 1h 12m)
$ snip            # the TUI
```

A running timer is a row with a start time and no end time. Nothing runs
while the TUI is closed, so snip costs nothing when you are not looking at it.

## Install

With Nix:

```sh
nix run github:vitaliikindrat/snip            # try it
nix profile install github:vitaliikindrat/snip
```

As a flake input, with the home-manager module:

```nix
{
  inputs.snip.url = "github:vitaliikindrat/snip";
  # in a home-manager configuration:
  imports = [ inputs.snip.homeManagerModules.default ];
  programs.snip = {
    enable = true;
    settings.server = {
      url = "https://snip.example.org";
      token_file = "~/.config/snip/token";
    };
  };
}
```

With cargo: `cargo install --git https://github.com/vitaliikindrat/snip snip`.

Shell completions, entry names included: `snip completions fish|bash|zsh`
(the Nix package installs them).

## The timer

| State | In the data | Meaning |
|---|---|---|
| idle | no open interval, no current entry | nothing is selected |
| running | one interval with no end | time is accumulating |
| paused | no open interval, current entry set | resume is one key |

| Command | Does |
|---|---|
| `snip start <entry> [--at T] [--create] [--pomodoro]` | start, closing whatever was running |
| `snip void [--at T] [--pomodoro]` | start a bare timer, on nothing in particular |
| `snip pause` / `resume` / `toggle` | stop counting but keep the entry current; and back |
| `snip stop [--at T \| --after D]` | stop and clear the current entry, optionally backdated |
| `snip status` | state, elapsed, today's totals, goal progress, pomodoro |

`<entry>` is a slug, an unambiguous prefix, or a fuzzy match on the name.
Times are `14:30`, `yesterday 22:00`, `2026-11-27T22:00` or a relative `-40m`;
durations are `40m`, `1h30m`, `90s`.

The void is a built-in entry called `void`: its time counts and shows up like
any other, and can be handed to a real entry afterwards with
`snip entry merge void <entry>` or `snip log edit <id> --entry <entry>`.

A timer left running longer than `stale_after` (4 hours) is reported as stale.
The TUI asks what to do with it; from the shell, `snip stop --at 23:10` or
`snip stop --after 1h30m` fixes it. With `stale_action = "cap"` the next
mutating command closes it at `start + stale_after` and marks it `capped`.

## Everything else

| Command | Does |
|---|---|
| `snip entry add <name> [--tag t]... [--notes-dir P]` | create an entry |
| `snip entry list [--tag t] [--archived]` | entries with today, week and total |
| `snip entry edit <entry> [--name N] [--tag +t] [--tag -t] [--notes-dir P]` | rename, retag, relink |
| `snip entry archive` / `unarchive` / `rm` / `merge <from> <into>` | lifecycle |
| `snip log [--entry E] [--tag t] [--since T] [--until T] [--sessions]` | intervals (the last 7 days by default) or sessions |
| `snip log add <entry> --start T (--end T \| --for D)` | add a manual interval |
| `snip log edit <id> [--start T] [--end T] [--entry E]` / `log rm <id>` | fix or delete one |
| `snip stats [--entry E \| --tag t] [--range 7d\|30d\|90d\|1y\|all]` | totals, streaks, per-day buckets, goal |
| `snip goal set <entry\|#tag> <duration> [--weekly]` / `goal list` / `goal rm` | time targets |
| `snip note [entry] [--date D] [--print] [--path]` / `note list [entry]` | the day's note for an entry |
| `snip pomodoro on\|off\|break\|skip` | a phase clock over the same timer |
| `snip sync` | sync now |
| `snip export [--file F]` / `snip import --file F [--merge\|--replace]` | backup and restore |
| `snip config path\|show` | locate or print the resolved config |

Sessions are derived, not stored: a session is a run of intervals on one
entry with gaps shorter than `session_gap` (30 minutes). A logical day starts
at `day_start` (04:00), so a late night belongs to the day it started in.

Pomodoro only suggests: when a work phase is due the timer keeps running and
`status` shows the overrun until you confirm with `snip pomodoro break`, which
pauses the timer for the break. Break time is not recorded.

A note is a plain file, one per entry per day, at
`<notes dir>/<YYYY-MM-DD>.md`: the entry's `--notes-dir` if it has one (a
repo, say), otherwise `~/.local/share/snip/notes/<slug>/`. snip opens it in
your editor and deletes it again if you leave it untouched.

## Scripting and bars

Every command takes `--json` and prints one object, versioned with `"v": 1`.
Durations are integer seconds, timestamps RFC 3339. Errors go to stderr as
`{"error": {"code": "...", "message": "..."}}`.

Exit codes: `0` success, `1` user error, `2` nothing to do, `3` sync failure.

`snip status` reads the database, never touches the network and returns in a
few milliseconds, so a bar can poll it every second or two:

```json
{
  "v": 1,
  "state": "running",
  "entry": { "id": "0193...", "slug": "kubernetes-in-action-book", "name": "kubernetes in action book", "tags": ["learning"] },
  "interval_started_at": "2026-11-28T10:02:11+02:00",
  "interval_seconds": 2540,
  "session_seconds": 4310,
  "entry_today_seconds": 4310,
  "today_seconds": 6110,
  "stale": false,
  "goal": { "period": "day", "target_seconds": 3600, "done_seconds": 4310, "met": true },
  "pomodoro": { "phase": "work", "remaining_seconds": -140, "due": true, "completed": 2, "length_seconds": 1500 },
  "last_sync_at": "2026-11-28T10:02:12+02:00",
  "last_sync_error": null
}
```

## The TUI

`snip` with no arguments. It is modal, in the Helix style.

| Key | Action |
|---|---|
| `j` `k`, `g g` `g e` | move; top and end |
| `g t` `g h` `g s` | Home, History, Stats |
| `enter` | start the selected entry |
| `V` | start the void: a bare timer on nothing in particular |
| `p` / `s` | pause or resume / stop |
| `a` | add an entry (`name #tag`), or in History a manual interval (`entry, start, end-or-length`) |
| `r` `t` `G` `A` `d` | rename, tags, goal (`1h`, `5h weekly`, empty clears), archive, delete |
| `e` | History: edit the interval (entry, start, end; `tab` moves between fields) |
| `v` | History: intervals or sessions |
| `u` | undo the last change made in this session |
| `n` / `N` | open today's note / list the entry's notes |
| `/` | filter by name; `#tag` filters by tag |
| `z` | zen mode: a big clock and nothing else (`p`, `b`, `n`, `esc`) |
| `b` | accept a suggested pomodoro break, or get back to work after one |
| `h` `l` `tab` `1`-`5` `enter` | Stats: move over days, cycle scope, pick the range, open the day in History |
| `space` | menu: `s` sync, `p` pomodoro, `a` show archived, `?` help |
| `:` | `:q`, `:sync`, `:export <file>`, `:import <file>` |
| `q` | quit; a running timer keeps running |

## Config

`~/.config/snip/config.toml`; snip runs without one. All keys and defaults:

```toml
output = "text"            # or "json"
editor = ""                # empty: $VISUAL, $EDITOR, vi

day_start = "04:00"
week_start = "monday"
session_gap = "30m"
streak_min = "5m"

stale_after = "4h"
stale_action = "warn"      # or "cap"

[notes]
extension = "md"
template = "# {entry} — {date}\n\n"   # also {tags}

[notes.dirs]               # per-device overrides of an entry's notes dir, by slug
# kubernetes-in-action-book = "/mnt/work/kia/notes"

[pomodoro]
work = "25m"
break = "5m"
long_break = "15m"
long_break_every = 4
notify = true              # notify-send when a phase is due, while the TUI is open

[server]                   # omit the section to stay local-only
# url = "https://snip.example.org"
# token_file = "~/.config/snip/token"

[keys]                     # remap TUI bindings: action = "key"
# zen = "Z"

[theme]                    # override the palette: role = "colour"
# accent = "#e5a84b"
```

Unknown keys are an error with the line number.

`[keys]` actions: `down` `up` `left` `right` `goto` `start` `pause` `stop`
`add` `rename` `tags` `goal` `archive` `delete` `edit` `undo` `note` `notes`
`filter` `zen` `break` `sessions` `void` `scope` `leader` `command` `back` `quit`.
A key is one character or `enter`, `space`, `esc`, `tab`, `backtab`,
`backspace`, `up`, `down`, `left`, `right`.

`[theme]` roles: `accent` `running` `due` `paused` `dim` `stale` `error` `text`
`border` `border_dim` `selection` `tag` `good` `info` `badge` and `heat0` to
`heat4`; a colour is an ANSI name, `#rrggbb` or an index. The defaults are a
truecolor palette; the background is always the terminal's own.

| Path | Holds |
|---|---|
| `$XDG_CONFIG_HOME/snip/config.toml` | config (`SNIP_CONFIG` overrides) |
| `$XDG_DATA_HOME/snip/snip.db` | the SQLite database (`SNIP_DB` overrides) |
| `$XDG_DATA_HOME/snip/notes/<slug>/` | default notes directories |
| `$XDG_STATE_HOME/snip/` | sync lock, last sync error |

## Sync

`snip-server` is a relay: it stores the newest version of each record and
hands devices what they have not seen. It has no timer logic, no accounts and
no UI. Entries, intervals, goals and the current timer state sync; notes and
config do not.

Conflicts are resolved per record, last write wins, by a hybrid logical clock,
so a device with a slow clock does not lose its fresh writes. What that can
leave behind is repaired the same way on every device:

| Situation | Rule |
|---|---|
| the timer was started on two devices | the later start wins; the earlier interval is closed at that moment |
| an interval's entry was deleted | the interval is deleted too |
| two devices tracked offline at the same time | both intervals are kept and flagged in History |
| two entries got the same name | both are kept, one gets a `-2` slug; `snip entry merge` combines them |

After a mutating command snip leaves a short-lived `snip sync --quiet` child
behind and exits; the TUI syncs on open, on quit and every five minutes.
`status` never syncs. Failures are quiet and show up as `last_sync_error`.

The relay's data is disposable. A relay that comes back empty is noticed by
its clients, which send everything again on their next sync.

Run the server:

```sh
docker build -t snip-server .
docker run -e SNIP_TOKEN="$(openssl rand -hex 32)" -p 7647:7647 -v snip-data:/data snip-server
```

| Variable | Default | |
|---|---|---|
| `SNIP_TOKEN` or `SNIP_TOKEN_FILE` | required | the bearer token every device presents |
| `SNIP_LISTEN` | `0.0.0.0:7647` | |
| `SNIP_DATA` | `/data` | holds one SQLite file |

It speaks plain HTTP: put a reverse proxy or ingress with TLS in front.
`deploy/` has a compose file and a Kubernetes manifest; the flake has
`nixosModules.default` (`services.snip-server`) and `snip-server-image`.
Backup is copying the SQLite file, or `snip export` on any synced device.

## Development

```sh
nix develop            # or any recent Rust toolchain
cargo test --workspace
```

Three crates: `snip-core` holds the data model, storage and every rule, and
takes the current time as a parameter, so the timer, streak and day-boundary
rules are tested against a fake clock; `snip` is the CLI and TUI; `snip-server`
is the relay. `SNIP_UPDATE_GOLDEN=1` and `SNIP_UPDATE_SNAPSHOTS=1` rewrite the
golden JSON files and TUI screens.

Not in snip, on purpose: projects, clients, billing, teams, idle detection,
window tracking, and any daemon.

MIT licensed.

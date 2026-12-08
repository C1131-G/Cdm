# core-api, store and scheduler (M2)

Every front end (the `cdm` CLI today, the desktop app and the Android bridge later) drives the
engine through `core-api` and nothing else.

## Contract (`crates/core-api/src/api.rs`)

- `Request { version, command }`. A request whose `version` differs from `API_VERSION` (1) is
  refused with `ApiError::VersionMismatch`.
- Commands: `add`, `pause`, `resume` (optionally with a fresh URL), `cancel` (optionally deleting
  partial files), `set_limits` (one task, or global when no id), `set_priority`, `move_to`,
  `set_max_concurrent`, `set_schedule`, `set_after_queue`, `query`.
- Queries (`tasks`, `task`, `history`, `segments`) are the only way to read a snapshot.
- Changes arrive on the **event stream** only. `Event { seq, at, kind }` where `seq` rises by one per
  event, so a consumer can detect gaps. Kinds: `added`, `state_changed`, `progress`, `named`,
  `completed`, `removed`, `settings_changed`, `queue_empty`, `log`.
- Everything is serde JSON with a `type` tag, so the same contract works for the native host and
  the Android bridge.
- `core-api` depends on no UI crate. A test reads its manifest and fails if one appears.

## Store (`crates/core-store`)

SQLite (bundled) with WAL. Tables: `tasks`, `segments`, `history`, `settings`, `host_rules`.
Schema version lives in `PRAGMA user_version`; each migration and its version bump commit in one
transaction, and a database from a newer build is refused.

Segment sets are replaced in one transaction, so a crash mid-write leaves the previous set.

### Secrets (threat T21)

Cookies, auth headers and token-bearing URLs are **not persisted at all** (the "or not at all"
option, chosen over DPAPI so the store has no OS-specific crypto and no `unsafe`).

- URLs go through `redact_url` before storage; user info and values of keys such as `token`, `sig`,
  `key`, `auth` become `***`, and the task is flagged `url_redacted`.
- After a restart a redacted task cannot resume by itself. The engine pauses it with the note "link
  needs refreshing" and waits for `resume` with a new URL.
- History and CSV export use the redacted URL. Cells starting with `=`, `+`, `-`, `@` are prefixed
  with `'` so a spreadsheet does not run them as formulas.
- `AddRequest` hides its URL, cookie and header values in `Debug`.

## Scheduler (`crates/core-api/src/scheduler.rs`)

Pure logic: `plan(now)` returns which tasks to start and stop. Time comes from a `Clock`;
tests use `FakeClock`.

- Order: priority (high first), then queue position. `move_to` reorders.
- `max_concurrent` limits running tasks; lowering it stops the least important runners.
- Forced tasks ignore both the limit and the window.
- Windows are wall-clock spans in an IANA zone (bundled tz database via `jiff`). A window may cross
  midnight; the day mask names the day it starts on.
- Daylight saving: on spring-forward "01:00 to 03:00" lasts one real hour and a window starting in
  the skipped hour opens at the jump. On fall-back the repeated hour is inside a window both times,
  because windows follow the wall clock.
- Changing the system clock needs no special case: `plan` looks only at the time it is given.
- After-queue action (`quit`, `sleep`, `shutdown`) fires once, when the queue empties after at
  least one success. The engine emits a `queue_empty` event, then performs `sleep` and `shutdown`
  itself through the `PowerActions` trait (`SystemPower` uses `rundll32 powrprof.dll,SetSuspendState`
  and `shutdown /s /t 30`, which the user can cancel with `shutdown /a`). The default is `NoPower`,
  so tests and libraries never power anything off. `quit` is left to the host, which sees the event.
  `cdm get --after sleep|shutdown|quit` uses this.

## Decisions

- `chrono`/`chrono-tz` were replaced by `jiff` (both are flagged unmaintained by RustSec).
- `rusqlite` 0.41, because earlier bundled SQLite versions carry RUSTSEC-2026-0459.

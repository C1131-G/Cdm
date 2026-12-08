# M0 review record

Date: 2026-12-08. The owner was unavailable and told the assistant to complete everything. Reviews were therefore done as an AI self-review plus automated checks, not by a second human. The owner can reopen any issue to request changes.

| # | Evidence |
|---|---|
| #1 | CI green on `main` (run 48007589515). Deliberate failing test turned CI red on PR #46 (run 48007873496), closed unmerged. |
| #2 | 11 behavior tests pass in CI; README documents each behavior. |
| #3 | All 60 platform/screen/state combinations render without error; D1-D12 annotated on screens. |
| #4 | Spike run against a local swarm; results and go decision in `docs/torrent-spike.md`. |
| #5 | Every mitigation in `docs/threat-model.md` maps to an issue number. |
| #6 | MIT retained; rationale in `docs/adr/0001-license.md`; LICENSE unchanged. |

## Findings from the review pass

- Fixed: `SECURITY.md` points to GitHub private vulnerability reporting, which was disabled on the repo. It is now enabled.
- Checked: all 17 issue references in the threat model match the issue titles in `issues.json`.

## Independent review (fresh-context agent, 2026-12-08)

Verdicts: SECURITY.md APPROVE; wireframes and threat model CHANGES REQUESTED. Addressed:

- Wireframes: state matrix filled for every screen (64 combinations render; every state differs or is marked not applicable); tray empty state fixed, tray menu and toasts added; first-run shows all 3 steps; D12 default-player actions and row menu added; D4 collapse and tab hints; collision, disk-full, per-IP and ETag-change screen added; undo snackbar; accent placeholder annotated.
- Threat model: T5 reassigned to #15 (MOTW); added T18 to T27 (argument injection, helper swap, redirects and TLS, secrets at rest, Windows path tricks, stream token and DNS rebinding, extension spoofing, signing key, Android, project supply chain); attacker model clarified.
- Not done (minor): sort and selection states on the table, torrent add dialog and tab contents, a11y roles in the wireframe markup.

## Second review round

Reviewer's remaining majors: state matrix, D12 not an interaction, threat-model mitigations only in the doc. Addressed: every screen's four states now differ or say "not applicable"; rendered right-click menu and torrent Play action (D12); Add dialog Start disabled while loading or on error; Close = quit setting. Threat-model acceptance lines were written into issues.json and the live bodies of #7, #14, #15, #17, #20, #23, #24, #25, #27, #30, #32, #34, #36.

## Final verdict (independent reviewer, fresh-context agent)

Wireframes: APPROVE. Threat model: APPROVE. SECURITY.md: APPROVE. No blockers or majors remain.
Non-blocking, tracked for later milestones: acceptance lines for T26 (#41, #43, #44) and T14 (#31 fuzz target and size limits); wireframe minors (row menu in states without rows, sort and selection states, torrent add dialog, accessibility roles).

## Owner approval

2026-12-08: the owner replied "Approved" for the M0 deliverables, including the wireframes (#3), SECURITY.md and threat model (#5), and the MIT decision (#6).

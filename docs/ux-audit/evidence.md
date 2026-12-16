# Evidence and reproduction

[Findings](README.md) · [Surface map](surfaces.md) · [Offline viewer](../../target/ux-audit/index.html)

See [the resolution report](resolution.md) for measurements and verification after the fixes. The original measurements below are preserved to make the comparisons reproducible. The viewer shows the current checkout.

## Baseline measurements

The local checkout was Hooklistener 1.14.0 at `b0bab09` on macOS, Apple Silicon, Rust 1.92.0. No user account, service data or live tunnel was needed. The test application uses synthetic state, localhost and reserved example domains. The findings are observations about the checked client. Server-side validation, plan eligibility, hosted actions, real clipboard writes and Windows terminal behavior were outside the exercise.

**Render cost.** The Rust harness used a persistent Ratatui TestBackend at 80×24, a release build, four warmup iterations and 60 timed samples per case. Times include drawing and backend diffing. The Down cases also include the real key handler. They exclude terminal emulator I/O, network time and the 100 ms input poll. The second decimal place can change between runs.

| Workload | Median | p95 |
| --- | ---: | ---: |
| Tunnel, 500 normal rows | 0.051 ms | 0.055 ms |
| Tunnel, 500 × 60,689-byte mixed-language previews, unfiltered | 0.050 ms | 0.051 ms |
| Same previews, no match for `status:404` | 60.489 ms | 61.659 ms |
| Listen, 500 normal rows | 0.182 ms | 0.203 ms |
| Body, 157 bytes, unchanged | 0.034 ms | 0.037 ms |
| Body, 157 bytes, Down + draw | 0.038 ms | 0.040 ms |
| Body, 60,689 bytes, unchanged | 2.304 ms | 2.375 ms |
| Body, 60,689 bytes, Down + draw | 3.369 ms | 3.488 ms |
| Body, 233,026 bytes, unchanged | 8.715 ms | 8.980 ms |
| Body, 233,026 bytes, Down + draw | 12.399 ms | 13.717 ms |

A separate batch of ten pushes under the same missing status filter took 617.6 ms, excluding draw. The filter fixture is deliberately heavy but within the 64 KiB preview limit. It represents a backlog of batch webhooks. It is not a typical traffic estimate. The before/after comparison with the same bodies isolates the cost of the filter. Listener row construction is measurable but much lower priority.

**Suggested acceptance tests.** On this machine, aim for a p95 below 8 ms for a field filter or cached detail scroll, 50 ms from key to visible feedback during bursts, and 50 ms from a queued arrival to presentation in an otherwise idle session. Treat these as proposed targets. The current unfiltered list is already fast. Protect it against regressions. Independently assert zero wrong-request actions and that End reveals the last rendered line at every supported size.

## Baseline interaction evidence

| Check | Input and observation |
| --- | --- |
| Arrival race, #1 | A synthetic request was scheduled 15 ms after startup. With no key, NEWEST first painted 202 ms after the first row in all three trials. In three alternate trials `p` was sent 146–147 ms after the first row while NEWEST was absent from terminal output. The app pinned NEWEST every time. No replay was dispatched. |
| Canceled destination, #2–3, #7–8 | The listener detail editor was given a private loopback URL and canceled with Esc. After `r`, the stub received `POST /orders?tenant=northwind`. A 333,390-byte JSON batch became 262,159 bytes, including the 15-byte display marker. During a 750 ms hold the PTY emitted no Forwarding frame and the process remained alive after q. Returning 503 produced `SUCCESS - 503 (752ms)`. |
| Keyboard modifiers, #4 | A complete, eligible synthetic tunnel input was attached. After `d` and Ctrl+R, the replay queue contained that input and the reconnect flag was false. The test consumed the queued request without sending it. |
| Scope and handoff, #5–6 | Fresh home, no credentials. Check both flag orders under CLI checks. The dry-run receipt fixture used an original POST, a PATCH override, northwind and an example URL. Its next action was `hooklistener endpoint forward-request ep-1 req-1 https://example.test/receive`. The string was inspected only. |
| Wait rounding, #9 | A loopback HTTP stub honored the integer timeout and returned 204. Both 500 ms requests and both 1 s requests sent 0. Inbox 1 s exited 5 in 9 ms. Endpoint 1 s exited 1 in 10 ms. At 2 s the server saw 1 s for inbox and 2 s for endpoint. The exact rounding depends on clock resolution and scheduling. |
| Closed reader, #10 | A pipe was created, the reader closed and the writer passed to the actual process. Success and runtime-error JSON both panicked with 101. Bash completions exited cleanly. The updated viewer shows the repaired pipe behavior. |
| Live detail, #11–13 | A pending request aged 60 seconds received an injected completion event carrying 201 and 42 ms. After `run_app`, the row contained 201, the selected response still had no status and the row clock read 60,000 ms. The synthetic time gap isolates the two clocks. It does not claim a typical 60-second queue delay. |
| Filter lifecycle, #15–18 | A 202 body containing `previous status:404` matched `status:404`. A three-row pending filter with the last row selected retained index 2 after shrinking to two rows. `d` stayed in Tunnel. Esc after a committed listener filter set the quit flag. |
| Storage, #29 and #44 | Both lists were checked at 0, 1, 50, 51, 99, 100, 500, 501 and 1,284 arrivals. A pin on request one was gone at 501. Listener End left the selected index at zero. |

## How to inspect

Open the generated [index.html](../../target/ux-audit/index.html) in a modern browser. It contains all data locally, including 822 TUI captures, 330 command output samples, 80 help pages and 29 process probes. The controls swap recordings instantly. They do not execute commands.

| View | What to compare |
| --- | --- |
| **Live TUI → Response · End** | Worst case at 80×24, then 60×18 and 120×36. Compare the last visible line with the total. |
| **Info → Find ID** | Compare the match counter to the visible fields. Use the View selector for each snapshot. |
| **Forward → After cancel → Forward result** | Contrast the draft, replay affordance and outcome label. These are individual state fixtures. The result uses a separate valid target. |
| **Stored body → Text wrap** | At 80×24 the oversized capture is labeled Preview. The text fixture keeps the emoji together at the right boundary. |
| **Expanded → Demo data** | Start at 120×36. The invoice response and the earlier status codes appear together. Switch to 92×24 for an inline preview of the same request. |
| **Expanded → 1,284 events** | Compare the visible history and total events at several widths. |
| **Command output → endpoint list, inbox list, monitor list** | Compare 40, 80 and 240 columns. These are raw command lines before a terminal wraps them again. |
| **Command help → hooklistener tunnel** | Compare the scope guidance with the two organization placements in CLI checks. |

The screen sizes are 40×12, 60×18, 80×24, 92×24, 120×36 and 240×60. The 92- and 120-column cases exercise the transition to a split inspector. The largest size represents a wide viewport. Separate 1×1, 8×3 and 20×6 smoke tests exercised both lists and tab navigation. Chromium captured demo and worst case at each review size, including a 320 px viewport and a 2560 px viewport. Light, dark, monochrome and 200% text checks used a simulated browser palette. Browser glyph shaping can differ from a terminal. The Rust cell buffers are authoritative for clipping and row boundaries.

The 21-row mix includes long URLs and email addresses, Unicode scripts, diacritics, emoji, short and absent names, status variants, repeated ID prefixes, missing bodies and metadata, time offsets and large counters. A shared UUID prefix models collision-prone identifiers. The mix is constructed for testing, not sampled from customers. Empty selection-dependent views return to the underlying list. Stored body and Text wrap use focused payloads. Paged output uses the first 50 results. The 50/51 pagination test uses supplied metadata and does not exercise the server.

## Rebuild locally

Run from the repository root with the locked Rust dependencies already cached and Python 3 installed.

```sh
python3 docs/ux-audit/build.py
cargo test --locked --offline --bin hooklistener -- ui::tests:: app::tests:: tests::help_snapshot tests::command_output
```

The first command copies the Rust sources and fixtures into `target/ux-audit/`, compiles [the fixture module](fixtures.rs) inside the existing UI test module, and exposes two private table printers in that copy. It also builds the checkout’s normal debug CLI for help and process checks. Production files and snapshots remain unchanged. The build checks 11 critical worst-case views and whole IDs in three command tables at all six sizes. It verifies that the invoice error is visible at every size and checks the split inspector with long fields at the two widest sizes. The second command selects the app, UI, help and command output tests. Run `cargo test --locked --offline --all-targets --all-features` for the full suite, including isolated local HTTP servers. Add `--release` to run the optimized suite.

For Unix PTY and local HTTP evidence, run the three probes after the build. The first uses a pseudo-terminal to check early and late pin actions, a frozen menu target and help latency under load. The other two bind ephemeral loopback ports. The terminal probe checks split navigation, terminal restoration, paste and manual delivery. The wait probe responds to synthetic polls. The tests use isolated home directories.

```sh
python3 docs/ux-audit/arrival_probe.py
python3 docs/ux-audit/terminal_probe.py
python3 docs/ux-audit/wait_probe.py
```

The disposable output directory contains `behavior.log`, `performance.log`, `frames.json`, `captures.json` and the self-contained `index.html`. The latter can be copied elsewhere. Rebuild after a clean checkout or `cargo clean`. The viewer template alone contains no captures.

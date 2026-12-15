# Verification of the 50 CLI and TUI fixes

15 December 2026 · [Original findings](README.md) · [Surface map](surfaces.md) · [Offline viewer](../../target/ux-audit/index.html) · [Rebuild instructions](evidence.md#rebuild-locally)

**Delivery safety came first.** A canceled draft cannot become a replay target. A partial body cannot be forwarded manually. The selected request remains the target in an open Actions menu even as newer traffic arrives. The tests below use synthetic captures and isolated local servers.

**All 727 tests passed in both debug and release builds** across 688 unit tests and 39 integration tests. The release runs include all 21 saved-case and 33 tunnel V3 contracts. Formatting and Clippy passed with warnings denied. The 33 release workflow checks passed with Bash 5.3, and the 18 saved-case verification checks passed.

The offline viewer contains 822 terminal frames, 330 command outputs, 80 help pages and 29 CLI probes, including the no-argument task guide. Its build checks the text of critical views at all six sizes, including the last response line, the matching ID, disabled actions and failed deliveries.

## Performance

Release measurements on Apple Silicon with Rust 1.92.0. The rendering benchmark uses a persistent Ratatui test terminal, four warmups and 60 samples. The split inspector uses 120×32. The other cases use 80×24. Times include drawing and backend diffing. They exclude terminal emulator I/O. Pushing ten requests is a separate single batch without drawing.

| Workload | Baseline p95 at `b0bab09` | After p95 |
| --- | ---: | ---: |
| Tunnel with 500 ordinary rows | 0.055 ms | 0.035 ms |
| Tunnel with 500 large bodies, unfiltered | 0.051 ms | 0.034 ms |
| Same bodies with `status:404` missing | 61.659 ms | 0.021 ms |
| Listen with 500 rows | 0.203 ms | 0.036 ms |
| 60,689-byte body, Down and draw | 3.488 ms | 0.028 ms |
| 233,026-byte body, unchanged | 8.980 ms | 0.024 ms |
| 233,026-byte body, Down and draw | 13.717 ms | 0.037 ms |
| Split inspector, 500 rows, 157-byte response, move and draw | — | 0.056 ms |
| Split inspector, 500 rows, 60,689-byte response, move and draw | — | 0.058 ms |

Ten large arrivals under the active filter took **1.21 ms**, down from 617.6 ms in the [baseline](evidence.md#baseline-measurements). With a fresh query on each iteration, status, free-text and body misses took 0.037, 0.811 and 0.769 ms at p95 across 500 × 60,689 bytes. Moving between hits in the large detail took 0.030 ms at p95. Alternating widths, which requires reflow, took 3.498 ms. The filter index trades retained bytes for lower query latency.

A Unix pseudo-terminal test scheduled an arrival 15 ms after startup. The row first appeared about 20 ms after the original frame. Three trials each of pre-arrival pin, post-paint pin and open-menu pin chose the intended ID. With a producer offering 2,000 large arrivals, help appeared 4.3–4.5 ms after the key in three trials. Those trials quit while arrivals were still in progress. Timings depend on the machine and workload.

## Split inspection

The [120×32 snapshot](../../src/snapshots/hooklistener__ui__tests__tunnel_split_inspector_120x32_snapshot.snap) shows two failed invoice deliveries and an earlier success. The [terminal probe](terminal_probe.py) moves to the success with `]]`, opens full details and returns to the same response. All eight terminal scenarios check that the terminal settings, alternate screen and bracketed paste mode are restored. Rust tests also cover the 120×20 threshold, compact layouts, monochrome rendering, response updates, eviction and large Unicode previews. A 40×12 preview keeps the invoice error visible even when only one body line fits. The highlighter keeps fields after escaped Windows path separators on separate lines.

## Delivery and selection

[App state](../../src/app.rs) · [Event loop](../../src/tui.rs) · [Listener API](../../src/api.rs) · [Command integration tests](../../tests/support/ux.rs)

| # | Behavior now | Verification |
| --- | --- | --- |
| 1 | Handle queued input against the painted list. Hold the menu’s ID. An expired target requires reselection. | [Arrival probe](arrival_probe.py) plus menu eviction test |
| 2 | Represent complete, preview and unavailable bodies separately. Refuse partial sends and cURL. JSON includes `body_state`. | 333,390-byte fixture, multibyte boundary test and HTTP dispatch test |
| 3 | Keep draft, attempted and confirmed URLs separate. Bind reuse to the request ID. | [Terminal probe](terminal_probe.py) and confirmed A, canceled B, different request test |
| 4 | Resolve modifiers before action characters. Ctrl+R reconnects and cannot replay. | Replayable input in list, menu, detail, find, filter and help |
| 5 | Honor leaf, parent, environment and saved organization in that order. Reject activation flags on unrelated lifecycle actions. | Nine contract requests checked at a local stub, with writes stopped before dispatch |
| 6 | Keep destination, scope and optional method in shell text and argv. Poll and list actions also preserve scope. | Parse generated argv through Clap, including a URL with an apostrophe and ampersand |

## Outcomes and responsiveness

[History and filters](../../src/history.rs) · [Shared waits](../../src/commands.rs) · [Receipts](../../src/receipts.rs) · [Output](../../src/render.rs)

| # | Behavior now | Verification |
| --- | --- | --- |
| 7 | Separate 2xx, redirect, HTTP error and failed transport. | Local 503 with `busy` body and status-class receipt tests |
| 8 | Run one manual send asynchronously and keep accepting input. | A single 68-byte POST, visible progress, duplicate keys ignored, quit in 11 ms while the response was held |
| 9 | One zero-timeout check. Round positive server polls up to whole seconds and bound them by a monotonic deadline. | [Wait probe](wait_probe.py) saw 0, 1, 1, 2 seconds for 0, 500 ms, 1 s, 2 s in both commands |
| 10 | Stop on a closed pipe while preserving an existing command failure. | Success and error output, completion script, closed-reader process tests |
| 11 | Refresh open detail and find on completion by ID. Label an evicted snapshot. | A pending response became 201 and a previously missing match became visible |
| 12 | Display Failed and the reason when a delivery ends without an HTTP code. | Failed detail and `status:failed` filter |
| 13 | Use handler duration for the row, details and average. | A 60-second-old capture reported 42 ms for the row and average |
| 14 | Keep the UTC capture time stable. Calculate pending time independently of handler duration. | Timestamp preserved on live refresh, aged rows in fixtures |
| 15 | Match known fields directly. Keep raw ID and explicit body search. | A 202 with `previous status:404` in the body fails the status filter |
| 16 | Update the changed record only. Limit a drain to 32 events or 4 ms before input. | Arrival and release measurements above |
| 17 | Keep selection by ID when completions or pins change the visible set. | Three pending records reduced to two, then open details |
| 18 | Esc cancels edits, then clears an applied filter before exiting. | Listener and tunnel filter sequences, paused selection restoration |
| 19 | Export an absolute destination, query, method, eligible headers and complete body. | Local DELETE with non-ASCII bytes and sorted encoded query, cURL assertions |

## Reading and navigation

[Document layout](../../src/detail.rs) · [Live rows](../../src/ui/history.rs) · [Keyboard controls](../../src/ui/controls.rs) · [UI regression tests](../../src/ui.rs)

| # | Behavior now | Verification |
| --- | --- | --- |
| 20 | Measure wrapped rows and visible capacity together. End stays at the bottom on resize and when a pending response arrives. | All four tabs at 40×12 through 120×36 with and without the update notice |
| 21 | Scroll Info and reveal the selected hit. Put the ID first. | Find ID in a long URL fixture, full UUID visible at 40×12 |
| 22 | Put status, headers and body in one scrollable response. | Response · End includes the final validation line even at 40×12 |
| 23 | Validate the same target policy in the editor and on send. Explain deferred DNS checks. | Query string blocked before send, valid loopback command tested |
| 24 | Keep the input suffix and caret visible. Treat bracketed paste as one edit. | Long URL and filter captures, pasted newline and shortcuts in a PTY |
| 25 | Retain host and port when possible. Label reported source and show full values in Info. | IPv6, long base path and relay header fixtures |
| 26 | Resolve compact ID collisions, retain distinguishing path endings and search by ID. | Shared UUID prefixes, `/created`, `/deleted`, raw and `id:` searches |
| 27 | Sort all response headers and scroll the result with a preview label and row range. | Seven headers and a long 503 body, first and last views |
| 28 | Show disabled actions as Off and keep URL and ID copy actions distinct. | Missing selection, unavailable replay and NUL bytes in cURL export at compact and standard sizes |
| 29 | Default to newest in Listen. Pause on navigation or inspection. End resumes following. | Paging, arrival, filter cancel and 1,284 event fixture |
| 30 | Stack command records below readable column widths. | Inbox list at 40 columns |
| 31 | Preserve whole IDs and provide `org list --ids` and `endpoint list --ids`. | Six width tests and raw subprocess output |
| 32 | Measure and edit whole grapheme clusters. Highlight all of a matched cluster. | Joined emoji, combining marks, CJK, text wrapping and backspace tests |
| 33 | Count actual visible requests and allocate full-width preview space. | Expanded rows with 500 retained requests |

## Scripts, guidance and resilience

[CLI parsing](../../src/cli.rs) · [Credentials](../../src/credentials.rs) · [Login](../../src/commands/login.rs) · [Fixture captures](fixtures.rs)

| # | Behavior now | Verification |
| --- | --- | --- |
| 34 | Bare `--json` and parsing errors emit `usage_error` on stdout and exit 2. | Fresh home, explicit help, invalid flags and both global flag positions |
| 35 | Join listener outcomes to each request by ID. Show code, duration and failure reason. | Four out-of-order results covering 201, 302, 503 and transport failure, plus delivery before and after snapshot eviction |
| 36 | Save replacement credentials only after authorization succeeds. | Existing config retained on refusal, expiration and interruption. Successful replacement checked separately. |
| 37 | Explain one document, JSON Lines, raw IDs, codes, links, scripts and interactive-only modes. | 80 help pages, five completion generators and output-mode errors |
| 38 | Reject port zero and out-of-range ports during parsing. Suggest close command names. | `stauts` suggests `status`. Zero exits 2 for both port spellings. |
| 39 | Give distinct recovery guidance for missing, expired and failed refresh credentials. | Fresh and expired private homes plus token refresh tests |
| 40 | Separate authentication labels from socket connection state. | Reconnecting and guest views |
| 41 | Derive footer actions from focus. `?` opens scrollable help. | Editor, active search, details, export, terminal size and monochrome views |
| 42 | Label the monitor interval Every and allocate URL width dynamically. | Two regional tails at 40, 80 and 240 columns |
| 43 | Use singular counts and a dash for blank human labels. Preserve raw fields in JSON. | One-request and missing metadata captures |
| 44 | Limit both histories by count and byte budget. Pins remain temporary. | FIFO eviction, byte-accounting and pin feedback tests |
| 45 | Count skipped events cumulatively and show the gap until acknowledged. | Two gaps separated by acknowledgment, independent of expiring feedback |
| 46 | Cache formatted and wrapped detail. Redraw for visible changes. Update only the previous and current hit when cycling. | Release timings, document reuse and logo visibility tests |
| 47 | Print one waiting line on redirected login. Require interactive `--copy` for clipboard writes. | Captured login output without cursor movement or a copy claim |
| 48 | Create app state before terminal setup. One guard restores input, paste mode, screen and cursor. | Early return plus six other PTY scenarios restored terminal state once each |
| 49 | Report effective scope, its source and the saved default. | Saved org A plus environment B across list, use, clear and config |
| 50 | Bound visible text by terminal cells. Keep full data for inspection and copying. | Long search input, repeated patterns, huge bodies and narrow controls |

## Boundaries

The release harness uses synthetic data. The PTY and local HTTP checks exercise macOS on Apple Silicon. They do not cover the Windows console, a hosted service, a real user login, external webhook delivery or the system clipboard. [The user guide](../../README.md#automation) describes the receipt changes and continued timeout exit codes.

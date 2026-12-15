# Hooklistener surface map

Updated after the 15 December 2026 review. [Findings](README.md) · [Local comparison viewer](../../target/ux-audit/index.html)

## Command paths

The viewer includes the verbatim help for the root and every visible command below. Paths omit the leading `hooklistener`. Brackets in the table identify aliases. The [resolution report](resolution.md) lists the changes by finding number.

| Entry | Visible paths | What the developer needs next |
| --- | --- | --- |
| `hooklistener` | Task guide or `--help` | Start a guest or signed-in tunnel, forward an endpoint or inspect its requests. |
| `listen <slug>` | Direct TUI or JSON stream | Get a slug from `endpoint list`. The target defaults to localhost on port 3000. Use a request ID for hosted inspection. |
| `tunnel [port]` | prepare, start, list, status, events, capture, attempt, stop, detach | Start is implicit. Use session IDs from list and capture or attempt IDs from events. Exact local replay requires opting in at startup. |
| `endpoint` | create, list, show, delete, list-requests [requests], show-request [request], wait, delete-request, forward-request, list-forwards [forwards], show-forward [forward] | Management takes IDs. `list --ids` prints one per line. Listen takes the slug. Forwarding queues work and returns a forward ID. |
| `inbox` | create, list, list-emails [emails], show-email [email], wait | An inbox can be addressed by ID, slug or email. Plus addressing also sets a recipient filter. Wait can emit just the code or link. |
| `static-tunnel` | list, create, delete | Connect with the slug. Check assigned URL, offline behavior and queued count before reconnecting. |
| `anon` | create, show, list-events [events], show-event [event], tunnel, claim | Endpoint event access requires the viewer token. A guest tunnel has its own route ID, expiry and claim workflow. |
| `cases` | list, save, show, update, replay, run, suites list/show, runs list/show/wait | Save from endpoint and request IDs. Use a case ID for replay, an endpoint ID for run, and a run ID to resume waiting. |
| `share` | create, list, show, revoke | Create and list take a request ID. Show and revoke take a share token. |
| `monitor` | create, list, show, update, delete, checks | Inspect the monitor by ID and compare expected status with observed checks. |
| Account | login, logout, org list/use/clear, config show/set | Use `org list --ids` for IDs and `config show` for the active source. `login --copy` opts in to clipboard use. |
| Maintenance | diagnostics, clean-logs, completions, update | Output directory, retained log count, shell or release. |

Global flags are `--json`, `--color`, `--yes`, `--log-level`, `--log-dir` and `--log-stdout`. Organization scope is command-specific. Tunnel subcommands prefer the leaf `--org`, then parent `--org`, then `HOOKLISTENER_ORG`, then the saved ID. Help and parsing come from [cli.rs](../../src/cli.rs) and the command modules. The viewer’s **CLI checks** panel separates stdout, stderr and process exit status.

## Live navigation

| Entry | Action | Result |
| --- | --- | --- |
| Any live view outside an editor | `?`, `q` | Open scrollable help or quit. `Ctrl+C` exits even inside an editor. |
| Listen | ↑ ↓ or j k, Home End, PgUp PgDn, /, Enter | Move, filter, inspect Info, Headers and Body. Navigation and inspection pause following. End follows the newest retained row. |
| Tunnel and guest tunnel | ↑ ↓ or j k, Home End, PgUp PgDn, /, Enter, d | Home follows the newest row. Enter opens the split inspector at 120×20 or an inline preview on smaller screens. D opens full details. |
| Split inspector | ↑ ↓ or j k, ← →, d, Esc | Change rows while retaining the active tab, change tabs, read the full capture or close the preview. Tab still switches to pins. |
| Tunnel list, inspector and details | [ or ] | Compare newer or older visible requests with the same method and path. The query string may change. |
| Tunnel actions | a, p, Tab, c, u, i, r, Ctrl+R, g when eligible | Open menu, pin, switch pinned view, copy base URL, request URL or ID, replay, reconnect or copy a claim command. `!` acknowledges a history gap. |
| List filters | /, Enter, Esc | Apply a query, cancel edits or clear an applied filter. Try `id:`, `method:`, `path:`, `status:`, `header:`, `from:`, `body:` or `error:`. Tunnel adds `pin` and `pinned:false`. |
| Details | Tab, Shift+Tab, ← →, /, n N, Esc, b | Switch tabs, find in the active tab, cycle matches, clear or return. Scroll keys apply to all tabs and forward results. |
| Listener detail | f, e, r | Edit the destination, export cURL or JSON, or replay to this request’s confirmed destination. |
| Tunnel detail | r, Ctrl+R | Replay a complete saved input or reconnect. The detail itself contains previews. |
| Editors | Backspace, Enter, Esc | Remove one grapheme, apply or cancel. Bracketed paste inserts a single line. Action shortcuts inside pasted text never dispatch. |

## Rendered fields and limits

Widths are terminal cells. Payload limits are UTF-8 bytes unless marked as wire bytes. A display budget never alters the value used for delivery or copying. The client imposes no extra text-length restriction on paths, labels, filters or target URLs. The service’s database schema is outside this checkout.

| Field | Source in `src/` | Data and presentation |
| --- | --- | --- |
| Viewport and feedback | `ui.rs`, `ui/controls.rs`, `tui.rs` | 40×12 minimum for actions. One or two cells of horizontal margin. An update adds a footer row. Feedback expires after two or three seconds. A gap count stays visible until acknowledged. |
| Connection, uptime, authentication | `ui/live.rs`, `ui/controls.rs` | Connection state, optional error and monotonic uptime. Tunnel type or guest countdown appears in the header. Detail footers include authentication state when space permits. |
| Listen endpoint, public URL and destination | `ui/live.rs`, `detail.rs` | Strings shorten in the middle. Targets reserve the host and port. Info contains the full destination, URL and received time. |
| Guest countdown and claim | `app.rs`, `commands/anon.rs` | Route UUID, name eligibility and UTC expiry. TTL 60–1800 seconds, default 900. Expired claims are unavailable. |
| Assigned route and offline behavior | `ui/live.rs`, `tui.rs` | Assigned, static or ephemeral mode. Optional offline policy, buffered count and replay settings share a row with feedback. |
| Waiting, empty, filtered and pinned | `ui/live.rs`, `logo.rs` | Test command if it fits, otherwise a copy shortcut. The visible logo animates for the first two seconds. |
| Histories, pins and totals | `app.rs`, `history.rs` | Up to 500 records or 128 MiB of retained data per history, including normalized bodies, captured metadata and any exact replay input. This measures content bytes, excluding allocator overhead, the open detail and transport queues. Lifetime counters are separate. |
| Rows and matching | `ui/history.rs`, `history.rs` | Nine cells for pin and ID, seven for method, seven for status. Path gets remaining width. Duration, UTC and reported source appear at table widths 56, 72 and 106. A split view retains UTC and moves source and sometimes ID into the inspector. Exact IDs and field filters work on retained data. |
| Activity and outcomes | `tui.rs`, `app.rs`, `models.rs` | Elapsed time for pending requests, UTC capture time for rows and Info, handler milliseconds for results. HTTP codes and transport failures are distinct. Outcomes join by ID. |
| Expansion and actions | `ui/history.rs`, `ui/inspector.rs`, `ui/controls.rs` | The inline preview uses up to seven rows and 2 KiB per body. The split inspector formats 256–4,096 bytes per body depending on space and considers up to 64 headers. The menu names the selection, shows unavailable actions first with Off, and holds its target until closed. |
| Info, headers, response and results | `detail.rs`, `ui/inspector.rs` | One scrollable document per tab or result. Labels use up to 18 cells in Info, 28 in Headers. Values may stack. Headers are sorted. Response and forward bodies share the remaining scrollable document. |
| Listener body | `app.rs`, `models.rs` | Full, Preview or Unavailable. A capture above 256 KiB keeps a UTF-8 prefix. Only complete bodies can be sent manually or exported as cURL. JSON includes `body_state`. |
| Tunnel body | `tunnel/limits.rs`, `tunnel/replay.rs` | Decoded preview up to 64 KiB. Exact replay requires a completed exchange and separate saved input of up to 64 KiB of wire body, 32 KiB of metadata and 128 headers. |
| Editors and detail find | `app.rs`, `text.rs`, `detail.rs` | One line with a visible caret and grapheme-aware backspace. Exact matches take priority, with fuzzy fallback per field or logical line. The selected match is underlined. |
| Manual forwarding and export | `target_policy.rs`, `api.rs`, `ui/controls.rs` | Static URL checks while typing and address resolution on send. One send at a time. JSON and cURL copy to the clipboard or fall back to a new local file. |

### Command output fixtures

Command tables reserve ID space first. When columns no longer fit, endpoint and monitor lists use grouped records. Other lists stack fields. Use JSON for complete field values when the table includes an ellipsis.

| Fields in the viewer | Source in src/ | Type | Limit | Optional |
| --- | --- | --- | --- | --- |
| Organization marker, ID and name | api.rs, commands/org.rs | Strings and selected ID comparison | None found | Selected ID |
| Endpoint ID, slug, status, webhook URL and name | api.rs, commands/endpoint.rs | Strings | None found | No |
| Request ID, method, URL, remote | api.rs, commands/endpoint.rs | Strings | Page size defaults to 50, positive u32. No text limit found | All except ID default empty |
| Inbox ID, address, count, name | api.rs, commands/inbox.rs | Strings, u64 | No text limit found. ID protected from wrapping | Count |
| Email ID, sender, recipients, subject, received time, code(s), link and attachment names | api.rs, commands/inbox.rs | Strings, arrays, JSON | No text or count limit found. Email list page size 1–100 | All except ID may be absent or empty |
| Tunnel organization, session ID, status, route slug, mode and updated time | api.rs, commands/tunnel.rs | Strings | List limit 1–100, default 50. No text limit found | Route |
| Static tunnel ID, slug, name, policy, queued count, used and limit | api.rs, commands/static_tunnel.rs | Strings, u64, i64 | Negative quota displays unlimited. No text limit found | Name, policy, count |
| Anonymous event ID, method, received time | api.rs, commands/anon.rs | Strings | Positive page size, default 50. No text limit found | Method defaults empty, time optional |
| Case ID, name, method, path | api/cases.rs, commands/cases.rs | Strings | Adaptive table or stacked layout | Method and path |
| Share ID, token, includes forwards, views, protected, expiration | api.rs, commands/share.rs | Strings, booleans, u64 | No length limit found | Flags and count default, expiry optional |
| Monitor ID, status, method, interval, URL, name and disabled suffix | api.rs, commands/monitor.rs | Strings, u32, bool | URL uses available cells and preserves the path ending | Status, interval, default method and flags |
| Page, pages, page size, total, status, labels, next action, empty hints | api.rs, render.rs | u64s, enum, strings | COLUMNS, TTY width or 80. Field labels padded to 14. IDs stay whole | Pagination and actions vary by command |
| Help text, usage, option defaults, aliases, examples and possible values | cli.rs, commands/*.rs | Clap metadata | Help captured on a pipe. Application table width is independent | Per command |
| Config path, token source and validity, organization, errors and process status | commands/config.rs, errors.rs | Path, flags, ID, error envelope, exit integer | None found for variable text | Organization, hint, details, causes |

The fixture set targets visible output and interaction boundaries. It does not simulate remote account provisioning, permission plans, billing, production webhook delivery or every nested API receipt. Native terminal bidi and font behavior vary. RTL text is fixture content. The CLI has no RTL layout mode, touch controls, avatars or media panels.

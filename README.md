# Hooklistener CLI

[![CI](https://github.com/hooklistener/hooklistener-cli/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/hooklistener/hooklistener-cli/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/hooklistener/hooklistener-cli?sort=semver)](https://github.com/hooklistener/hooklistener-cli/releases)
[![crates.io](https://img.shields.io/crates/v/hooklistener-cli.svg)](https://crates.io/crates/hooklistener-cli)
[![npm](https://img.shields.io/npm/v/hooklistener.svg)](https://www.npmjs.com/package/hooklistener)

Inspect webhooks, replay failures, and expose localhost from your terminal.

Hooklistener CLI combines live terminal views with scriptable commands for forwarding webhook traffic, managing captures, sharing requests, and monitoring endpoints.

## Installation

| Method | Command |
| --- | --- |
| Homebrew (macOS or Linux) | `brew install hooklistener/tap/hooklistener` |
| npm | `npm install -g hooklistener` |
| Cargo | `cargo install hooklistener-cli` |

Prebuilt binaries are available on the [Releases page](https://github.com/hooklistener/hooklistener-cli/releases). You can also use the install scripts for [macOS or Linux](https://raw.githubusercontent.com/hooklistener/hooklistener-cli/main/scripts/install.sh) and [Windows PowerShell](https://raw.githubusercontent.com/hooklistener/hooklistener-cli/main/scripts/install.ps1).

The Linux x86_64 prebuilt binary requires glibc 2.35 or newer (for example,
Ubuntu 22.04 or Debian 12). On an older distribution, build from source with
`cargo install hooklistener-cli`.

Every prebuilt-binary installer and the self-updater require the archive to
match its exact entry in the release's `SHA256SUMS.txt`. The release workflow
also creates a GitHub SLSA provenance attestation that binds each archive
digest to the release workflow, exact source commit, and tag. To authenticate a
download independently of the co-hosted checksum file, install the GitHub CLI
and verify all four constraints:

```bash
gh attestation verify hooklistener-x86_64-unknown-linux-gnu.tar.gz \
  --repo hooklistener/hooklistener-cli \
  --signer-workflow hooklistener/hooklistener-cli/.github/workflows/release.yml \
  --source-digest <full-release-commit-sha> \
  --source-ref refs/tags/v1.8.0
```

Verify the installation:

```bash
hooklistener --version
```

## Quick start

Run `hooklistener` without arguments for common tasks and copyable examples. Use `hooklistener --help` for every command and `hooklistener tunnel --help` for tunnel options.

For a 15-minute guest URL, run `hooklistener anon tunnel 3000`. To start a signed-in tunnel, run the following commands.

```bash
hooklistener login
hooklistener org list
hooklistener org use <organization-id>
hooklistener tunnel 3000
```

To copy the device code automatically in an interactive terminal, use `hooklistener login --copy`. A canceled or failed `login --force` keeps the saved login.

Wait for the connected state, then use the returned HTTPS URL as your callback. The sender receives your local handler's response. Add `--check` to test a TCP connection before starting, or use `--target https://localhost:8443/webhooks` for a trusted HTTPS server and base path.

In the assigned URL pilot, a confirmed member's first tunnel gets one reusable address for the whole organization, including on free plans. Run `hooklistener tunnel 3000 --ephemeral` for a temporary address. If you already have a generated guest URL you want to keep, claim it before that first signed-in start.

To debug a failed callback, start with `hooklistener tunnel 3000 --capture-replay`. Select a completed request and press `r`. The CLI shows the original and new status, the retry duration and whether the response body changed. This can repeat side effects. Signature timestamps can expire. Only complete inputs with bodies up to 64 KiB and [bounded metadata](docs/tunnel-authenticated-beta.md#manual-local-replay) are eligible. Inputs stay in interactive memory. The default live v3 stream only stores metadata on the service.

If the provider already sends events to a Hooklistener debug endpoint, forward those events to your local app instead:

```bash
hooklistener listen stripe-sandbox \
  --target http://localhost:3000/webhooks/stripe
```

Listener targets are loopback-only by default. Hooklistener resolves and pins the target address,
does not follow redirects, ignores proxy environment variables, and rejects target URLs containing
credentials, query strings, fragments, or encoded path separators. When the target has a path, such
as `/webhooks/stripe`, forwarded requests must stay under it: a request path that could leave it,
including through encoded separators such as `%2f` or `%5c`, is rejected without contacting your
app. Use `--allow-non-loopback` only for an explicitly trusted
remote target. HTTPS certificate verification can be disabled only with the visible
`--insecure-tls` opt-in.

### Try it without logging in

Expose localhost directly with a bounded 15-minute anonymous route:

```bash
hooklistener anon tunnel --port 3000 --name stable-demo
```

Press `g` in the tunnel view to copy the claim command. The CLI stores the claim token privately. Before the countdown ends, sign in on the same machine and run the copied command in an organization with an available static slot. Claiming discards guest history. Reconnect using the same name.

```bash
hooklistener login
hooklistener anon claim "$ROUTE_ID"
hooklistener tunnel 3000 --slug stable-demo
```

Use `--save-claim` when scripting a guest tunnel. Legacy guest bootstrap JSON without the flag contains credentials. See [guest handoff](docs/tunnel-anonymous-routes.md) for private stdin input and expiry.

To create a capture-only temporary endpoint instead:

```bash
hooklistener anon create --ttl 1h
```

Duration flags accept a bare number of seconds (`--ttl 3600`) or a unit suffix (`500ms`, `30s`, `10m`, `1h`, `7d`). The result includes the endpoint URL, endpoint ID, and viewer token needed to inspect captured events.

## Choose the right workflow

| Goal | Command | Use it when |
| --- | --- | --- |
| Forward an existing Hooklistener endpoint | `hooklistener listen` | Events already arrive at Hooklistener and should be forwarded to your local app |
| Expose a local server | `hooklistener tunnel` | A provider needs a public URL that points directly to localhost |
| Expose localhost without signing in | `hooklistener anon tunnel` | You need a bounded temporary relay and can accept reduced limits |
| Inspect and replay captured requests | `hooklistener endpoint` | You need stored payloads, headers, and forwarding history |
| Read emails your app sends | `hooklistener inbox` | A test or agent needs the code or link from a signup, sign-in, or reset email |
| Run saved endpoint cases | `hooklistener cases` | You want to replay a repeatable test suite against a URL or saved target |
| Create a temporary endpoint | `hooklistener anon` | You need a short-lived capture URL without an account |
| Share a captured request | `hooklistener share` | A teammate needs access to a payload and its forwarding history |
| Check an HTTP endpoint | `hooklistener monitor` | You need recurring uptime checks and failure visibility |

### Keep a callback URL across restarts

Run `hooklistener static-tunnel list` to check for an assigned URL. In participating organizations, the same `hooklistener tunnel 3000` command reconnects it after a restart. You can change the local port. An assigned URL rejects offline requests and uses no paid slots. Outside the pilot an unnamed start gets a temporary URL.

A custom name or offline queue requires an available paid static slot. New reservations reject requests while offline by default. To accept offline requests, explicitly enable buffering when reserving the name.

```bash
hooklistener static-tunnel create invoice-demo --offline-behavior buffer
hooklistener static-tunnel list
hooklistener tunnel 3000 --slug invoice-demo
```

The sender gets HTTP 202 after successful storage, which may stop provider retries. Your local app runs later. For synchronous handshakes leave buffering off. Add `--no-replay-buffered` to leave the queue untouched on reconnect. Connect again without it to drain the queue.

Tunnel requests are forwarded concurrently, so a slow local response does not block later
requests. If the WebSocket disconnects, in-flight work is cancelled and never replayed; static
tunnels reacquire their slug on reconnect, while requests already dispatched to localhost are
reported by the service as having an unknown outcome.

Machine-readable `tunnel --json` and `listen --json` events redact credential-like header
values and query parameter values, including authorization, cookies, API keys, tokens, secrets,
passwords, signatures, sessions, and OAuth `code` parameters. Parameter names, order, and other
values stay visible, and names are matched case-insensitively after percent-decoding. Your local
server still receives the original, unredacted request. Debug logs omit the access-token query
parameter from WebSocket endpoints.

### Operate tunnel lifecycle state

Tunnel sessions, captures, delivery attempts, and events are cloud-authoritative. They remain inspectable and stoppable after the CLI process that started them exits:

```bash
hooklistener tunnel prepare --port 3000
hooklistener tunnel start --port 3000
hooklistener tunnel list
hooklistener tunnel status <session-id>
hooklistener tunnel events --cursor <cursor> --follow
hooklistener tunnel capture <capture-id>
hooklistener tunnel attempt <attempt-id>
hooklistener tunnel detach <session-id> --reason "switching machines"
hooklistener tunnel stop <session-id> --reason "deployment complete"
```

`hooklistener tunnel 3000`, `hooklistener tunnel --port 3000` and `hooklistener tunnel start --port 3000` select the same target. Use a URL or a host and port across the whole command. Every lifecycle command negotiates the authenticated contract before activation.

`tunnel` and `listen` exchange the account credential for a single-use ticket scoped to the mode, route, organization and pinned target. Guest routes use a separate public bootstrap with a 1 MiB request body limit, per-route request limits, short expiry and no authenticated capture access. See the [authenticated guide](docs/tunnel-authenticated-beta.md) and [guest guide](docs/tunnel-anonymous-routes.md).

## Work with captured requests

Select an organization once for account-backed commands:

```bash
hooklistener org list
hooklistener org use <organization-id>
```

Create an endpoint, inspect its traffic, and replay a request:

```bash
hooklistener endpoint create "Billing Webhooks" --slug billing-webhooks
hooklistener endpoint list-requests <endpoint-id>
hooklistener endpoint show-request <endpoint-id> <request-id>
hooklistener endpoint forward-request \
  <endpoint-id> <request-id> http://localhost:3000/webhooks
```

Save a captured request with response assertions, then run it against an active local listener:

```bash
# Keep this running in another terminal; use the endpoint's slug here.
hooklistener listen <endpoint-slug> --target http://localhost:3000/webhooks

hooklistener cases save <endpoint-id> <request-id> \
  --name "Payment accepted" --expect-status 200 --expect-json '{"accepted":true}'
hooklistener cases run <endpoint-id> --target cli --wait --timeout 60s
```

`--target cli` delivers through active CLI listeners for that endpoint. A URL passed
with `--target` is delivered **by the service**, not by this CLI
process. Use `--target cli` for localhost. Multiple active listeners may receive
replays; stop other listeners if you need a single local delivery.

### Manage saved cases and inspect results

```bash
hooklistener cases list <endpoint-id>
hooklistener cases show <case-id> --json
hooklistener cases update <case-id> --expect-status 202
hooklistener cases replay <case-id> --target cli --method POST --body '{"test":true}'

hooklistener cases suites list <endpoint-id>
hooklistener cases suites show <suite-id>
hooklistener cases run <endpoint-id> --suite <suite-id> --target cli --wait

hooklistener cases runs list <endpoint-id> --suite <suite-id> --page 1 --page-size 20
hooklistener cases runs show <run-id> --json
hooklistener cases runs wait <run-id> --timeout 60s --json
```

Save and update accept `--name`, `--notes`, `--default-target-url`, `--method`,
`--headers` (a JSON object of string values), `--body`, `--expect-status`, and
`--expect-json` (a nonempty JSON object). Updates preserve omitted fields and
merge supplied assertions with the current configuration; `--clear-assertions`
explicitly removes all assertions. Assertion updates use read-then-write, not an
atomic server merge: avoid simultaneous edits to the same case.

Replay requires an explicit target. Its `--method`, `--headers`, and `--body`
options affect only that delivery, not the saved case. `--body ''` sends an empty
body, and whitespace-only overrides are preserved exactly. Omitting `--body`
inherits the saved/default request body. Replay returns a forward ID; inspect it with `hooklistener endpoint show-forward <forward-id>`. Named suite
creation and membership management remain available through the service/MCP.
All case commands support `--json` and an `--org` override on the leaf command.
Case metadata can contain sensitive request overrides; review it before sharing
output, and avoid putting real secrets in shell arguments or history.

### Preview and wait safely

```bash
hooklistener cases run <endpoint-id> --target cli --dry-run --json
hooklistener cases replay <case-id> --target cli --dry-run --json
```

These call dedicated **server preview** routes. The server resolves case/suite
scope and saved targets, applies public-URL policy, and reports the current CLI
listener count. Previews create no run, forward, job, or idempotency receipt.
JSON uses `status: "preview"` and `$schema: "hooklistener.cases.preview/1"`.
A preview is a snapshot, not a reservation or delivery test: DNS, listener
availability, saved configuration, and delivery outcomes can change afterward.

Run and replay use server-enforced idempotency. Supply a stable key when an agent
or job may need to recover a submission:

```bash
hooklistener cases run <endpoint-id> --target cli --idempotency-key build-482-smoke --wait --json
hooklistener cases replay <case-id> --target cli --idempotency-key incident-732-replay --json
```

Without `--idempotency-key`, the CLI generates a UUID. It prints the key to
**stderr before submission**, including in JSON mode, and includes the receipt's
`idempotency` metadata in successful/failed-run output. Stdout remains one JSON
document. Keys must be 8–200 printable ASCII bytes without spaces; do not use
secrets as keys. Preview mode does not accept a key.

The CLI never automatically retries delivery POSTs. If a response is lost,
repeat the command with the **same key, organization, resource, and delivery
inputs** to recover its original receipt without queueing it again. Wait options
are client-side and may change. Different delivery inputs with an existing key
return HTTP 409; use a new key only for an intentional new delivery. Keys are
scoped by organization and operation, separately from MCP and legacy HTTP calls.
Idempotency protects submission, not exactly-once delivery or worker retries.
Even an all-queue-failed suite run retains its receipt; repeating that key returns
the failed run, not a new attempt. Inspect current outcomes with `cases runs show`
or `cases runs wait`, since a recovered submission receipt is not live run state.

These commands require backend **case actions v1** (`.../run/preview`,
`.../run/execute`, `.../replay/preview`, `.../replay/execute`). Deploy the backend
first. An older server fails closed: the CLI never falls back to legacy delivery
routes or a weaker client preview. Released CLIs can still use the legacy routes.

`cases run --wait` queues once, then polls the run ID. `cases runs wait` only
observes an existing run. Waits default to 30 seconds, accept up to 1 hour, and
support `--interval` from 100ms to 30s (default 250ms). Both `--timeout` and
`--interval` take a duration such as `1500ms`, `60`, `2m`, or `1h`. The wait budget starts
after the submission receipt; the submission has its own HTTP timeout. A zero
wait performs no further polling (waiting on an existing ID still performs one
bounded GET). Timeout or interruption stops observation, **not delivery**; resume
with `cases runs wait <run-id>` rather than starting another run.

Run output keeps delivery and assertion outcomes separate. `pending` means
accepted, not passed; `completed` may have no assertions; `not_configured_count`
counts unasserted deliveries. Failed assertions, execution failures, unknown
result statuses, and wait timeouts exit with status 1. Completed unasserted runs
exit 0 but are not labeled as passing tests. Run JSON is emitted even for failed
results; command/transport errors use the standard CLI error envelope.

Use `hooklistener <command> --help` for every option and subcommand.

## Command overview

| Command | Purpose |
| --- | --- |
| `listen` | Forward events from a debug endpoint to a local URL |
| `tunnel`, `static-tunnel` | Expose a local HTTP server on a public URL and reserve static tunnel slugs |
| `endpoint`, `cases` | Manage debug endpoints and captured requests, and run saved replay cases |
| `inbox` | Create email inboxes and wait for the codes and links in their emails |
| `anon` | Create temporary endpoints and tunnels without signing in |
| `share` | Create, inspect, and revoke public links to captured requests |
| `monitor` | Create and inspect uptime monitors |
| `login`, `logout` | Sign in with the device flow and sign out |
| `org`, `config` | Set the default organization and show or set CLI configuration |
| `diagnostics`, `clean-logs` | Write a diagnostic bundle for support and delete old log files |
| `completions`, `update` | Print a shell completion script and update the binary |

Run `hooklistener --help` for the complete command list.

## Automation

Most non-interactive commands support `--json` for scripts, agents, and CI:

```bash
hooklistener --json org list
hooklistener --json endpoint show-request <endpoint-id> <request-id>
hooklistener --json endpoint forward-request \
  <endpoint-id> <request-id> https://example.com/webhooks \
  --org <organization-id> --method PATCH --dry-run
```

The preview includes a shell command in `next_action` and an argument array in `next_action_argv`. Both carry the resolved organization and any method override. Review the destination before executing either one. The resulting delivery is queued by the service. Its receipt includes `next_actions_argv` for polling and listing attempts.

For a plain list of IDs, run `hooklistener org list --ids` or `hooklistener endpoint list --ids`. Each prints one ID per line. Use `--json` on its own for all fields.

In CI and other noninteractive environments, authenticate with environment variables instead of `hooklistener login`:

```bash
export HOOKLISTENER_TOKEN=<access-token>
export HOOKLISTENER_ORG=<organization-id>
hooklistener --json endpoint list
```

`HOOKLISTENER_TOKEN` takes precedence over the saved login, is sent as-is, and is never refreshed or written to disk. `HOOKLISTENER_ORG` is used when `--org` is not passed and takes precedence over the default set with `org use`. `config show` and `org list` report the effective organization, its source, and any different saved default. For `tunnel` subcommands, the organization on the subcommand wins over a parent `tunnel --org`. Both take precedence over the environment. The JSON fields `organization_source` and `saved_organization_id` let scripts distinguish the two. The marker in `org list` follows the effective choice.

Long-running `listen --json` and `tunnel --json` commands emit newline-delimited JSON. Each line is a receipt or event, so consumers can process connection state, captured request URIs, and forwarding outcomes as they happen.

```bash
hooklistener --json listen <endpoint-slug>
hooklistener --json tunnel --port 3000
hooklistener --json anon tunnel 3000 --ttl 900 --save-claim
hooklistener --json tunnel events --cursor <cursor> --follow
```

**Listener event compatibility.** Consumers of `listen --json` should handle `forward_succeeded` for 2xx, `forward_redirected` for 3xx, `forward_http_error` for 4xx and 5xx, and `forward_failed` when forwarding fails without a usable HTTP response. Join events by `request_id`. HTTP responses include `status_code` and `duration_ms`.

Tunnel delivery is independent from terminal rendering. If a slow or stalled consumer fills the presentation queue, the CLI continues reading requests and returning local responses, then emits a recoverable `stream_gap` event with the number of presentation events omitted. Treat the displayed request history as incomplete after a gap; delivery itself is unaffected.

The relay runtime admits at most 8 local requests and 64 MiB of retained request bodies at once. Inbound streams, buffered local responses, and the serialized WebSocket writer have separate count and byte ceilings. Requests rejected before the local connection begins report `known_not_executed`; cancellations or failures after forwarding begins report `outcome_unknown`.

Tunnel lifecycle receipts use `hooklistener.tunnel.receipt/1`; durable events use `hooklistener.tunnel.event/1` and include an event ID, journal position, sequence, opaque resume cursor, and canonical resource links. `--json` is noninteractive and writes only NDJSON to stdout. Persist event cursors and, after a `cursor_expired` error, rehydrate from the supplied resource links before resuming at the earliest cursor. If no earliest cursor is supplied, resync the resources and request a fresh cursor.

With `--json`, command-line usage errors now write a `usage_error` document to stdout and exit `2`. This includes `hooklistener --json` without a command. Explicit `--help` and `--version` still print text. Runtime errors use the same envelope.

```json
{"$schema":"hooklistener.cli.error/1","schema_version":1,"type":"error","error":{"causes":[],"code":"command_failed","hint":null,"message":"..."},"ok":false}
```

Exit status `0` means success, `1` means a runtime failure, `2` means command-line parsing failed, `3` means the tunnel schema major is incompatible, `4` means an event cursor expired, `5` means `inbox wait` timed out, and `6` means the email `inbox wait --code` or `--link` matched has no code or link. Destructive commands in scripts require `--yes`. `login` and `completions` do not support JSON output.

`--json`, `--color`, `--yes`, `--log-level`, `--log-dir`, and `--log-stdout` are global flags and are accepted before or after any subcommand, so `hooklistener tunnel --log-level debug prepare` and `hooklistener --log-level debug tunnel prepare` are equivalent.

### Wait for a webhook in CI

For both `endpoint wait` and `inbox wait`, `--timeout 0` checks once. Positive waits accept fractions of a second such as `500ms`. The client rounds each server poll up to whole seconds and enforces the requested deadline locally.

`endpoint wait` prints the first request that matches its filters and exits `0`, or exits `1` with the `wait_timeout` error code when `--timeout` passes first. Use it to check that your system sends the webhook it should:

```bash
export HOOKLISTENER_TOKEN=<api-key> HOOKLISTENER_ORG=<organization-id>
SINCE=$(date -u +%Y-%m-%dT%H:%M:%SZ)
./scripts/create-test-order.sh  # your app posts its webhook to the endpoint
hooklistener --json endpoint wait <endpoint-id> --since "$SINCE" \
  --body /order/id=42 --timeout 2m > webhook.json
```

Only requests captured after `--since` match. It defaults to when the command starts, so note the time before triggering the webhook, or pass a duration such as `--since 1m`. The other filters are `--method`, `--path`, `--event-type` and `--event-id` (detected for senders such as Stripe and GitHub), `--header NAME=VALUE`, and `--body /JSON/POINTER=VALUE`, whose value is read as JSON when it parses.

### Read a code or link from an email in CI

`inbox wait` waits for an email your app sends and prints a short summary of it, or with `--code` or `--link` only the one-time code or verification link, so a script can capture it without `curl` or `jq`:

```bash
export HOOKLISTENER_TOKEN=<api-key> HOOKLISTENER_ORG=<organization-id>
hooklistener inbox create "Signup tests" --slug acme-signup  # once
ADDR="acme-signup+$GITHUB_RUN_ID@hookinbox.com"
STARTED=$(date -u +%Y-%m-%dT%H:%M:%SZ)
./scripts/sign-up.sh "$ADDR"  # your app emails $ADDR
CODE=$(hooklistener inbox wait "$ADDR" --since "$STARTED" --code)
```

`<inbox>` is an inbox ID, slug, or address. A plus address such as `acme-signup+42@hookinbox.com` is delivered to the `acme-signup` inbox and also filters by that recipient, as `--to` does, so parallel runs never see each other's mail. `--from` and `--subject-contains` match case-insensitive substrings.

Without `--since`, only emails that arrive after the command starts match: start `inbox wait` before triggering the email, or pass `--since` with a time noted before the trigger, an email ID, or a duration such as `5m`. `--timeout` (default `2m`, up to `1h`) bounds the whole wait; calls longer than the server's one-minute limit repeat with the same `--since`.

`inbox wait` exits `0` when an email matched, `5` with the `wait_timeout` error code when `--timeout` passed first, and `6` with `code_not_found` or `link_not_found` when the email that matched has no code or link. With `--json` it prints the whole email, including `code`, `codes`, `verification_link`, `links`, `text`, the bodies, headers, and attachments; `--code` and `--link` do not combine with `--json`.

`inbox list-emails <inbox>` (alias `emails`) lists what arrived, newest first, with the same filters, and `inbox show-email <inbox> <email-id>` (alias `email`) prints one email with its code, link, and text.

### Migration

The following spellings still parse and behave as before. The `endpoint` and `anon` list/show names remain listed as aliases in `--help`; every other entry is hidden from `--help`. Scripts should move to the replacement; the `-ms` and `-hours` flags print a one-line deprecation warning on stderr and leave stdout untouched.

| Hidden spelling | Replacement |
| --- | --- |
| `endpoint requests` | `endpoint list-requests` |
| `endpoint request` | `endpoint show-request` |
| `endpoint forwards` | `endpoint list-forwards` |
| `endpoint forward` | `endpoint show-forward` |
| `anon events` | `anon list-events` |
| `anon event` | `anon show-event` |
| `tunnel activate` | `tunnel start` |
| `completions power-shell` | `completions powershell` |
| `cases run` or `cases replay --target-url <url>` | `--target <url>` |
| `cases run` or `cases replay --target-id <target-id>` | `--target <target-id>` |
| `cases run` or `cases runs wait --timeout-ms <ms>` | `--timeout <duration>`, for example `--timeout 1500ms` |
| `cases run` or `cases runs wait --interval-ms <ms>` | `--interval <duration>`, for example `--interval 500ms` |
| `tunnel events --interval-ms <ms>` | `tunnel events --interval <duration>`, for example `--interval 250ms` |
| `share create --expires-in-hours <hours>` | `share create --expires-in <duration>`, for example `--expires-in 24h` |
| `monitor create --email <true\|false>` | `monitor create --no-email` to disable notifications; omit the flag to keep them enabled |
| `monitor update --enabled <true\|false>` | `monitor update --enable` or `monitor update --disable` |

## Terminal behavior

Human output adapts to the terminal. When a table would squeeze out the URL, `endpoint list` and `monitor list` group related fields and keep the full ID on its own line. Styling is disabled when output is redirected, when `NO_COLOR` is set, or when you pass `--color never`.

```bash
hooklistener --color never endpoint list
NO_COLOR=1 hooklistener monitor list
```

Use `?` for scrollable keyboard help. The live views fit terminals of at least 40×12. A smaller terminal shows a resize prompt and suspends actions until the selection is visible again. `Ctrl+C` exits at any time.

### Compare requests in a tunnel

Select a failed request and press `Enter`. At 120 columns by 20 rows or larger, the response opens beside the live list. At smaller sizes a preview opens below the list. Use `↑` and `↓` to move through requests in the split view and `←` and `→` to inspect headers, the request body or the response. The preview limits how much it formats. Press `d` for a searchable view of everything captured.

To compare a 503 with an earlier success, press `]` to move to an older request with the same method and path. Press `[` to move to a newer one. Query strings may differ. These keys respect filters and the pinned view, so clear a `status:503` filter to see successes. New arrivals keep the inspector on the selected request. `Esc` closes the preview and `Home` resumes following new requests.

### Keyboard reference

| Task | Keys |
| --- | --- |
| Select or scroll | `↑` `↓` or `k` `j`, `PgUp` `PgDn`, `Home` `End` |
| Follow new requests | `End` in Listen, `Home` in Tunnel |
| Filter the list | `/` then text or a field such as `status:503`, `id:abc`, `method:POST` or `body:invoice`. `Enter` applies, `Esc` cancels edits or clears an applied filter. |
| Inspect a request | `Enter` in Listen. In Tunnel, `Enter` expands and `d` opens details. |
| Compare requests in Tunnel | `]` for older or `[` for newer on the same route. Works in the list, split view and full details. |
| Inspect details | `Tab` or `←` `→` changes tabs. `/` finds text in the current tab. `n` and `N` move between matches. `b` returns to the list. |
| Use tunnel actions | `a` opens the menu. `p` pins, `Tab` shows pins, `i` copies the ID, `u` copies the request URL and `c` copies the base URL. |
| Reconnect or replay | `Ctrl+R` reconnects a tunnel. `r` replays a complete captured input when enabled. Replays can repeat side effects. |
| Forward from Listen | `f` edits a loopback destination. `Enter` sends. `Esc` discards edits. `r` reuses the last destination that returned an HTTP response for this request. |
| Export from Listen | `e` opens cURL and JSON choices. cURL uses the confirmed URL or the configured target plus the captured path, with the captured query parameters. |

Each history retains up to 500 requests or 128 MiB of capture and search data, whichever comes first. Pins expire with the request. An open detail can remain as an expired snapshot. A skipped-event warning stays visible until you acknowledge it with `!` in the tunnel list.

Listener bodies over 256 KiB are stored as UTF-8 previews. JSON export reports `body_state` as `complete`, `preview` or `unavailable`. Manual send and cURL require a full body. Use JSON export for payloads containing NUL bytes, which shell arguments cannot represent. Leaving the TUI during a send cannot recall a request already delivered to the handler.

Generate completions with `hooklistener completions <shell>` for `bash`, `zsh`, `fish`, `powershell` or `elvish`.

## Configuration

Hooklistener stores its configuration and logs in the standard configuration directory for your operating system. On Linux, the default locations are:

```text
~/.config/hooklistener/config.json
~/.config/hooklistener/logs
```

Inspect the active configuration with:

```bash
hooklistener config show
```

Advanced and self-hosted setups can override the service URLs with `HOOKLISTENER_API_URL`, `HOOKLISTENER_WS_URL`, and `HOOKLISTENER_DEVICE_PORTAL_URL`. Hooklistener API and relay overrides require `https://` and `wss://` respectively. Cleartext `http://` and `ws://` are accepted automatically only for loopback development servers such as `localhost` or `127.0.0.1`.

For an isolated development environment that cannot use TLS on a non-loopback host, opt in explicitly with `--allow-insecure-dev-server` or `HOOKLISTENER_ALLOW_INSECURE_DEV_SERVER=1`. The CLI prints a warning because this exposes credentials and relay tickets to interception; never use this opt-in for production services.

## Documentation

- [Hooklistener documentation](https://docs.hooklistener.com)
- [CLI releases](https://github.com/hooklistener/hooklistener-cli/releases)
- [Issue tracker](https://github.com/hooklistener/hooklistener-cli/issues)

## Development

Official release, CI, and cross-repository qualification builds are pinned to
Rust 1.92.0. Install the repository toolchain with `mise install`, or select
Rust 1.92.0 explicitly before building with Cargo.

```bash
git clone https://github.com/hooklistener/hooklistener-cli.git
cd hooklistener-cli
cargo build
cargo test
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the complete development workflow and contribution guidelines.

## License

MIT License. See [LICENSE](LICENSE).

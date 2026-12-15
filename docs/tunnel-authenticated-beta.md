# Authenticated tunnels

Choose the response model your webhook sender needs.

- `hooklistener tunnel 3000` returns the local handler's response. Use this for a live challenge or synchronous callback.
- `hooklistener listen "$ENDPOINT_SLUG" --target http://localhost:3000` forwards a stored endpoint request. The endpoint's configured response goes back to the sender.

Sign in with `hooklistener login` and select the intended organization. Run `hooklistener tunnel prepare 3000 --check` to verify authentication, schema compatibility and a TCP connection. The optional check sends no HTTP request. It cannot verify the TLS certificate, handler or availability of a requested name. Use `hooklistener tunnel --target https://localhost:8443/hooks` for a local HTTPS base path or `hooklistener tunnel --host ::1 --port 3000` for IPv6.

## Reusing a URL

The assigned URL pilot gives each enrolled organization one persistent generated address, including on free plans. A confirmed member can start `hooklistener tunnel 3000`, stop it and start `hooklistener tunnel 8080` to receive callbacks on the new port without changing the registered URL. All projects and members using that assignment share its incoming traffic. One client can hold the address at a time.

- Run `hooklistener static-tunnel list` to see your organization's assigned URL separately from paid reservations. Neither listing nor preparing a tunnel creates an assignment.
- To keep a generated [guest URL](tunnel-anonymous-routes.md), claim it before starting your first signed-in tunnel.
- Run `hooklistener tunnel 3000 --ephemeral` for a temporary link. It leaves the assignment available. Your plan's concurrency limit still applies.
- Without an eligible account, an enrolled organization and a compatible service, an unnamed start can get a different address each time. To reconnect a known reservation explicitly, pass `--slug`. You can use this even after the pilot ends.

An assigned address rejects requests while offline. Use a paid named reservation for buffering.

## Manual local replay

Run `hooklistener tunnel 3000 --capture-replay` and select a completed request. Press `r` to repeat it against the original pinned local target. The CLI compares the complete response body using SHA-256 and shows whether it changed, alongside the original status, replay status and retry duration. It keeps the digest in memory and discards the replay response bytes. An interrupted or oversized response leaves the outcome uncertain. Check your handler before retrying. The original sender gets no second response. This operation can trigger side effects. Signature headers keep their original values, so time-based verification may reject a retry.

The interactive CLI retains up to 64 KiB per body, 128 header pairs and 32 KiB of combined method, path, query and header text per request. Entries leave memory when evicted from the 500-request history or when the process exits. Replay preserves the request body bytes, repeated query keys and eligible header pairs. The HTTP client supplies framing, while proxy headers follow the original forwarding policy. A known empty body is valid. Incomplete, unavailable and over-limit inputs cannot be replayed. A displayed body is a preview and may have been decoded or truncated.

## Offline behavior

Choose `hooklistener static-tunnel create invoice-demo` to reject offline requests or add `--offline-behavior buffer` to accept them after successful storage. This uses one static slot. A buffered request returns HTTP 202 and a request ID to the sender, which can stop provider retries. A later local failure does not change that response. Existing names keep their policy.

Connect with `hooklistener tunnel 3000 --slug invoice-demo` to drain waiting requests automatically. Use `--no-replay-buffered` to leave them queued until another connection. Avoid retrying uncertain in-flight deliveries without checking the handler.

## Lifecycle and diagnostics

With `--json`, wait for `tunnel_established`. The receipt includes `session_id`, `public_url`, `assigned`, `is_static`, `protocol_version`, `capture_mode`, effective limits and the queue policy. An assigned URL has both `assigned` and `is_static` set to true. A paid name has only `is_static` set to true. Both fields are false for temporary routes. Older services may omit offline information. The session ID is distinct from the slug and local port. An unknown request body size appears as `null`. A response size counts actual bytes, including for a binary preview.

### Checking delivery before shutdown

A local HTTP result can arrive while a streaming delivery is still being recorded. To verify a specific signed-in request, use its `request_id` from a live receipt and watch the service journal.

```sh
hooklistener tunnel events --capture-id "$REQUEST_ID" --follow
hooklistener tunnel attempt "$ATTEMPT_ID"
```

Wait for `completion_published` before stopping a short-lived relay when confirmation matters. In the events command, copy the attempt ID for that delivery. The `request_forwarded` receipt alone describes the local forward. An immediate shutdown can leave `outcome_unknown` with `owner_lost_after_forward` even if the caller received a full 2xx. Check the handler's logs and deduplication records before deciding to retry. For a stored endpoint, the capture records the provider's original response and a forward attempt records the destination's HTTP response. Those codes can differ.

Use the session ID even after the original process exits. A new process can resume the same session. For `tunnel attempt`, `status: "completed"` means the exchange finished. Check `response_status` for the handler's HTTP result, including 4xx or 5xx. Older records may have no result. `delivery_kind` distinguishes live delivery from a replay, and `replay_of_delivery_id` links a requested replay to its source when available.

```text
hooklistener tunnel list
hooklistener tunnel status <session-id>
hooklistener tunnel events --cursor <cursor> --follow
hooklistener tunnel capture <capture-id>
hooklistener tunnel attempt <attempt-id>
hooklistener tunnel detach <session-id> --reason "switching machines"
hooklistener tunnel stop <session-id> --reason "deployment complete"
```

Use `--json` for noninteractive NDJSON receipts and events. Persist opaque event
cursors; if a cursor expires, rehydrate the resources named by the error before
continuing. Support requests should include the safe session, capture, attempt,
outcome, and event identifiers, plus `hooklistener --version` and the operating
system. Do not include account credentials, relay tickets, resume tokens, raw
headers, queries, bodies, or local target details.

## Relay security

Each WebSocket connection obtains a new short-lived, single-use relay ticket.
The ticket is bound to the activation mode, organization and route, and a target
plan containing the resolved addresses. The CLI pins those addresses, ignores
proxy environment variables, and does not follow redirects.

Targets are loopback-only unless `--allow-non-loopback` is supplied for an
explicitly trusted host. `listen` also requires a visible `--insecure-tls` flag
to disable HTTPS certificate verification. Target credentials, query strings,
fragments, encoded path separators, invalid schemes, and forbidden addresses are
rejected before relay activation. Requests whose path could leave the target
path, including through encoded separators, are rejected before forwarding.

## Transport and scope

Relay tickets select the highest common protocol. Version 3 normally streams up to 100,000,000 bytes per body with an 80-second deadline and metadata-only capture on the service. Version 2 uses 64 KiB frames, normally up to 16 MiB per body with a 30-second deadline. Check the establishment receipt for negotiated limits. Offline storage is separately bounded, normally at 16 MiB per body.

[Guest routes](tunnel-anonymous-routes.md) have separate limits. Public application WebSocket upgrades and trailers are unsupported. For protocol details, see [streaming v3](tunnel-streaming-v3.md).

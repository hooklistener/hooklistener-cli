# Changelog

## 1.15.1 (2026-12-16)

- Tunnel events now use one clock reading for the Unix timestamp and the displayed capture time, so they agree across second boundaries.
- The CLI uses `time` throughout, removing `chrono` and seven lockfile entries in total. Saved credentials, logs, JSON receipts and `--since` keep their timestamp formats. The CLI rejects timestamps whose UTC offset would put the year outside 0000–9999.
- CI and release workflows now use Node 24 versions of the checkout, artifact and CodeQL actions.

## 1.15.0 (2026-12-15)

### Live inspection

- Press `Enter` in Tunnel to inspect a response beside the live history at 120×20 or larger. Smaller terminals show the preview below the list. Use `←` and `→` for tabs in the split view, `d` for full details and `[` or `]` to compare newer or older requests with the same method and path.
- Listen and Tunnel now fit 16 request rows at 80×24 in the default view. Capture times stay fixed in UTC. Field filters, cached detail scrolling and bounded response previews keep navigation fast on large bodies.
- Press `?` for keyboard help. Use `End` to follow new requests in Listen and `Home` in Tunnel. Use `/` to filter by ID, status, method or body and to find text inside a detail tab.
- The Actions menu keeps the request you opened it on. Details update when the handler responds. `Ctrl+R` reconnects the tunnel. Listen reports each delivery’s status, duration and error.
- Listen keeps bodies larger than 256 KiB as previews and disables manual sending and cURL export for incomplete captures. Canceling a destination leaves the last confirmed target for that request unchanged.
- Each live history retains up to 500 requests or 128 MiB of capture and search data. Pins expire with the request. Press `!` in the tunnel list to acknowledge a gap in history.

### Commands and scripts

- Running `hooklistener` shows task examples. `hooklistener --help` lists all commands. Endpoint and monitor lists group records on narrow terminals and keep full IDs available for copying.
- **Check consumers of `listen --json`.** `forward_succeeded` now means HTTP 2xx. Handle `forward_redirected` for 3xx, `forward_http_error` for 4xx or 5xx and `forward_failed` for forwarding failures without a usable HTTP response.
- With `--json`, invalid command lines write a `usage_error` document to stdout and exit 2. Use `org list --ids` or `endpoint list --ids` for one raw ID per line.
- Tunnel lifecycle commands honor `--org` before or after the subcommand. Forwarding previews preserve the organization, destination and method in the suggested command and argument list.
- Short endpoint and inbox waits respect subsecond deadlines. A zero timeout performs one immediate check.
- `login --force` keeps the existing login until authorization succeeds. Use `login --copy` in an interactive terminal to copy the device code.

## 1.14.1 (2026-12-15)

- The npm package now includes signed provenance linking it to the GitHub
  Actions workflow and source commit that published it. CLI behavior is unchanged.

## 1.14.0 (2026-12-15)

### Starting a tunnel

- Use `hooklistener tunnel 3000` or `hooklistener anon tunnel 3000`. The existing `--port` form still works. Use `--target` to specify an HTTP or HTTPS origin with an optional base path.
- Add `--check` to verify that the local port accepts a TCP connection. This sends no HTTP request to your application.
- On a compatible service, confirmed members of participating organizations can reuse one assigned URL after restarting. Check `assigned` in the `tunnel_established` event before relying on reuse. Other organizations and older services still get temporary URLs. Use `--ephemeral` to request one explicitly.

### Debugging and replay

- **Interactive replay now requires `--capture-replay`.** Start with `hooklistener tunnel 3000 --capture-replay` and press `r` on a completed request. The CLI keeps complete inputs in memory up to 64 KiB per body, preserves binary data and repeated headers, and skips unavailable or incomplete inputs. A replay can repeat application side effects.
- Compare the original and replayed HTTP statuses, retry duration and response body equality. Check the handler before retrying an uncertain delivery.
- JSON tunnel events include the session ID, protocol and negotiated limits. `tunnel attempt` shows the handler status and replay origin when available. `tunnel` and `listen` in JSON mode keep listening for Ctrl+C while printing events.

### Guest URLs and offline requests

- Press `g` in an interactive guest tunnel to copy a claim command without credentials. Claim before expiry on the same machine. A successful claim discards guest history.
- Use `--save-claim` with `--json anon tunnel` to keep credentials out of the bootstrap receipt. The legacy JSON output still contains secrets. Use `anon claim --token -` to read a claim token from stdin.
- New `static-tunnel create` reservations explicitly reject offline requests by default. Choose `--offline-behavior buffer` to accept stored requests with HTTP 202 and replay them on reconnect. Existing reservations keep their policy.

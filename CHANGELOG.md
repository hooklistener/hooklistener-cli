# Changelog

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

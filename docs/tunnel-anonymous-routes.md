# Anonymous tunnel routes

Start a temporary public URL without signing in. The local handler supplies the HTTP response.

```sh
hooklistener anon tunnel 3000
hooklistener anon tunnel --target https://localhost:8443/hooks --check --name invoice-demo --ttl 20m
```

Choose one command. A requested name lasts only until expiry or claim. Wait for the connected state before sending callbacks.

The CLI resolves and pins the target with the same loopback-first policy as an
authenticated tunnel. Anonymous routes last 15 minutes by default and accept a
TTL from 60 to 1,800 seconds. The service allows three active routes per source
IP, five creations per hour, 60 requests per minute per route, and request
bodies up to 1 MiB. Normal framing, response, header, address-pinning, and
deadline limits still apply.

## Keep the name

1. While the countdown is running, press `g` to copy `hooklistener anon claim` with the route ID. The command contains no secret.
2. In a second terminal on the same machine, run `hooklistener login` and choose your organization. Run `hooklistener static-tunnel list` to see whether it can accept a generated URL.
3. Run the copied command before expiry and before starting another signed-in tunnel. A successful claim disconnects the guest relay and permanently discards pre-claim traffic. A refusal leaves the guest route active until it expires.
4. Start the signed-in relay with the command shown. Specify the original local target again if you used a different port or base path. The default offline policy is rejection.

**Generated guest URL in the [pilot](tunnel-authenticated-beta.md#reusing-a-url)** — A confirmed member can use the organization's unused assignment, including on a free plan. Reconnect with `hooklistener tunnel 3000`. If the assignment is already taken the claim fails, the current address stays in place and the service charges no paid slot.

**You supplied `--name` or the organization is outside the pilot** — Claiming needs an available paid static slot. Reconnect with `hooklistener tunnel 3000 --slug invoice-demo`, substituting your slug.

The interactive CLI keeps the route token in memory for reconnect. It saves the separate claim token in a new file under `hooklistener/guest-claims` in your configuration directory. The file name is scoped to the API server and the route ID. Files have mode `0600` on Unix. A successful claim with the saved token removes the file. Saving a later claim also cleans up files older than the maximum lifetime plus one minute. Treat this directory as sensitive.

## Automation

```sh
hooklistener --json anon tunnel 3000 --save-claim
```

The `hooklistener.tunnel.anonymous-route/2` creation receipt includes the route ID, URL, expiry and `claim_saved: true`. It omits credentials. Wait for `tunnel_established` before sending traffic. Use the same CLI home and API server to claim the route.

For compatibility, `--json` without `--save-claim` emits the version 1 receipt with **both credentials** and does not save a claim file. Keep this output out of logs. Only the claim token can transfer the name. If your secret manager supplies that token, pipe it to `hooklistener anon claim "$ROUTE_ID" --token -` to avoid putting it in the command line.

The optional [manual replay](tunnel-authenticated-beta.md#manual-local-replay) flag is available for interactive guest tunnels. It does not grant access to stored cloud captures.

## Detach and recover

To hand an authenticated stable session to another CLI without closing its
route, run:

```text
hooklistener tunnel detach <session-id> --reason "switching machines"
```

Detach fences the old connection and preserves the route and canonical session.
The next authorized activation reacquires it with a newer fence. Use `tunnel
stop` when the session and ephemeral route should become terminal instead.

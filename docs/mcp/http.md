# Optional local HTTP transport (MCP-004)

The MCP server speaks stdio by default. For clients that can only reach an HTTP endpoint it can also
serve the MCP **Streamable HTTP** transport. It is **off by default** and is meant for the same
machine; there is no OAuth server.

```
solarcraft-mcp --workspace ~/solar --http --http-token-file ~/.config/solarcraft/mcp-token
```

| Flag | Meaning |
|---|---|
| `--http` | Serve HTTP instead of stdio. |
| `--http-token-file FILE` | Required. First non-empty line is the bearer token (at least 16 characters; make it with `openssl rand -hex 32`). Keep the file private (`chmod 600`). |
| `--http-bind ADDR:PORT` | Default `127.0.0.1:8765`. A non-loopback address is refused unless `--http-allow-remote` is also given. |
| `--http-allowed-host NAME` | Extra `Host` / `Origin` name to accept (repeatable), needed behind a reverse proxy. |

Endpoint: `POST /mcp` with one JSON-RPC message per request and `Authorization: Bearer <token>`.
`initialize` returns an `Mcp-Session-Id` header that later requests send back; `DELETE /mcp` ends the
session. Requests are answered with `application/json`; notifications get `202`. `GET` returns `405`
(no server-initiated stream) and JSON-RPC batches are not supported. A wrong or missing token gets
`401` before anything else is looked at; a `Host` or `Origin` that is not loopback or allow-listed
gets `403` (protection against DNS rebinding from a browser).

The tools, the workspace jail and the safety rules are exactly those of stdio. Mutating tools accept
`idempotency_key` (see below).

## Reaching it from another machine

Keep SolarCraft on `127.0.0.1` and put a TLS-terminating reverse proxy in front. The proxy must
forward the `Authorization` header (SolarCraft checks the token; the proxy may check another one),
use HTTP/1.1 and not buffer indefinitely. Example for Caddy:

```
mcp.example.org {
    reverse_proxy 127.0.0.1:8765
}
```

then start the server with `--http-allowed-host mcp.example.org`. nginx:

```
location /mcp {
    proxy_pass http://127.0.0.1:8765;
    proxy_set_header Authorization $http_authorization;
    proxy_http_version 1.1;
    proxy_read_timeout 1800s;
}
```

Long tool calls (a simulation) can take minutes, so allow a long read timeout. Anyone who holds the
token can use every tool in the workspace; use a long random token and rotate it by replacing the
file and restarting the server.

## Idempotency keys (MCP-003)

Every mutating tool accepts an optional `idempotency_key` argument (1 to 200 printable ASCII
characters; advertised in the tool's input schema). The first successful call stores its result under
the key. Repeating the call with the same key and the same arguments returns that result and does not
run the tool again. The same key with a different tool or different arguments is an `invalid_params`
error. Failed calls are not stored, so a retry with the same key runs again. A repeat that arrives
while the first call is still running is refused. The newest 256 keys are kept, also across restarts
(`.solarcraft-config/idempotency.json` in the workspace). Read-only tools ignore the key.

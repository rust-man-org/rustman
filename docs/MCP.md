# Local agent access over MCP

Rustman's MCP integration lets an agent propose changes to one collection. It ships in the default desktop build, and `rustman mcp` is the stdio end that an MCP client launches. SQLite stays the source of truth: [issue #87](https://github.com/rust-man-org/rustman/issues/87) asked for file-based storage that agents can edit directly, and that part is still open. This feature gives agents a controlled way to work with the current database instead.

## Start a session

A normal release build includes MCP. To build it from source:

```sh
cargo build --release
```

For a package build without the in-app updater, keep MCP explicitly:

```sh
cargo build --release --no-default-features --features mcp
```

1. Open Rustman. Go to **Settings → General → Agent access (MCP)** and choose a writable collection. This opens one local pairing endpoint for up to two minutes.
2. Choose **Copy pairing code**. Treat the clipboard contents as a secret. Use the MCP client's private input mechanism to set `RUSTMAN_MCP_PAIR` for one launch of the Rustman binary with the `mcp` argument, such as `/path/to/rustman mcp` (`.exe` on Windows). Use the absolute executable path and no other arguments. Avoid putting the code into shell history, chat, project files or permanent configuration. Clear the clipboard after use.
3. Close Settings. Requests from the agent are refused while a dialog is open. Then start the stdio command manually in the client. Disable client auto-start and automatic retries. The desktop never launches the command itself. It waits up to 30 seconds for the client's first `initialize` request before connecting.
4. Complete the [MCP initialization sequence](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle). Review each operation in Rustman: a draft's method and URL, or the name of the request it changes, are shown before you decide. **Allow once** authorizes only that operation.
5. Choose **Disconnect** in General to revoke access. A denial, an unanswered prompt after 60 seconds, loss of the collection, a closed connection or 15 minutes without a new tool call also ends access. A new session requires a fresh code. Keepalive messages and tool discovery do not extend that deadline.

Even in the default build, a fresh launch has no pairing listener, background polling or MCP timer. An external client can start `rustman mcp` independently, but without a current pairing code it exits with an error and opens no window. Builds with `--no-default-features` leave MCP out entirely.

## Tools

| Tool | Scope of one approval |
| --- | --- |
| `list_requests` | Up to 50 request names, IDs, methods and session revision tokens. Pass the returned next offset for another page. Names may contain private information. |
| `draft_request` | Open an unsaved HTTP(S) tab with a name, method, URL and optional JSON body. Choose the destination when saving. |
| `draft_json_body` | Open a proposed replacement JSON body for a closed JSON request with a matching ID and revision. |

A call waits for your answer, up to 60 seconds, so give the client a tool timeout longer than that. Errors come back as tool results with `isError` set:

| Result | Meaning |
| --- | --- |
| `Access denied` | You denied it, or the prompt expired. The session is over. |
| `Collection unavailable or app busy` | A dialog was open, or the collection is gone or read-only. |
| `Another operation is pending` | Only one approval can wait at a time. |
| `Request changed, already open or not JSON` | Call `list_requests` again for the current revision, or close the request's tab. |

The command has no database integration. Tools cannot read saved bodies, headers, URLs, scripts or environments, send requests, run scripts, save, delete or commit. Inspect the destination, variables, inherited credentials and scripts before sending any draft. Session recovery may store unsaved tabs locally.

## Limits and trust

The local socket uses a private directory on Unix and a named pipe on Windows. Both endpoints verify role-specific HMAC proofs with a fresh challenge. The listener accepts one connection attempt, including a failed attempt. Authentication has a five-second deadline and protocol initialization has ten seconds. Frames are limited to 64 KiB, JSON bodies to 32 KiB and concurrent approvals to one. A disconnected session cannot reuse a pending approval.

Use a trusted local client. Pairing does not sandbox processes running under your account. Such processes may have independent access to the environment, clipboard or files. The client's self-reported name is not an identity guarantee.

## Memory

While connected on Linux, the `rustman mcp` process held about 5 MB of RSS. It exits when either side disconnects. The desktop holds one socket while pairing or paired and removes it afterwards. Until you pair, it opens nothing.

## Tested with

The official Python SDK (`mcp` 2.3) on Linux: handshake, tool listing, an approved list, an approved draft and disconnect. Windows named pipes and macOS sockets haven't been tried with a real client.

Run `cargo test -p rustman-mcp`, `cargo test --test mcp` and `cargo test app::mcp` for relay, socket, handshake, scope, consent and draft tests.

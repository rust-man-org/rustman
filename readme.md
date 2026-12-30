# Rustman

A free and open source API client built in Rust with iced. Native, no webview.

I got tired of API clients that want an account, take hundreds of megabytes, and ship a whole browser to send an HTTP request, so I built my own. Nothing you do in it leaves your machine.

**[Download](https://github.com/rust-man-org/rustman/releases/latest)** · **[Website](https://rust-man-org.github.io/rustman/)** · **[Discord](https://discord.gg/vfa8rKYzKG)**

---

## What's new in 0.4.1

0.4.1 adds collection import from a URL and Bruno, Linux AppImage builds, a Windows setup installer, a reworked undo and fixes for the last data-loss bugs.

- **Import from a URL, and refresh it.** Import an OpenAPI, Postman, single-file Bruno or Rustman collection from a URL, with a header and `{{variables}}` from the active environment. **Refresh** re-fetches it and shows what would change before updating in place ([#67](https://github.com/rust-man-org/rustman/issues/67)).
- **Bruno import.** Import a classic `.bru` project folder, an OpenCollection YAML project, a single-file Bruno JSON export or a standalone `.bru` request. Folders, auth, headers, environments and bodies come across ([#78](https://github.com/rust-man-org/rustman/pull/78)).
- **Better OpenAPI and Swagger import.** Bodies, params, tag folders, servers as environments and security schemes mapped to auth, for OpenAPI 3 and Swagger 2 ([#75](https://github.com/rust-man-org/rustman/issues/75)).
- **Linux AppImage.** Release downloads include `Rustman-linux-x86_64.AppImage` and `Rustman-linux-aarch64.AppImage`, with the icon and desktop entry inside, plus `.zsync` files and embedded update info for AppImage managers and AppImageUpdate. The in-app updater replaces the AppImage file in place ([#77](https://github.com/rust-man-org/rustman/issues/77), [#79](https://github.com/rust-man-org/rustman/issues/79)).
- **Windows setup installer.** Release downloads include `Rustman-*-setup-x86_64.exe` and `Rustman-*-setup-aarch64.exe`, with Start Menu and uninstall entries, next to the zip.
- **Reworked undo, log file, script console and data-loss fixes.** See the release notes for the full list.
- **`rustman-cli run`** ships with every release and runs Bruno project directories too ([#19](https://github.com/rust-man-org/rustman/issues/19)).

## Free, and staying that way

Rustman is free and open source, and it will stay that way.

- No paid plans or subscriptions.
- No account.
- The app has no telemetry or analytics.
- Your collections, history and environments live on your machine.

The app makes no network call you didn't ask for. The one you can turn on is the update check: **Check on launch** under Settings → About → Updates, off by default. The **Check for updates** button there works any time. Everything else happens on demand: your requests, and whatever you sync or download.

## Why Rustman

| | Rustman | Postman | Bruno |
|---|---|---|---|
| Price | Free forever | Freemium / $14mo | Free |
| Install size | ~30 MB | ~350 MB | ~100 MB |
| No account | Yes | No | Yes |
| Zero telemetry | Yes | No | Yes |
| Native GUI (no webview) | Yes | No | No |
| Native HTTP (no CORS) | Yes | No | No |
| WebSocket support | Yes | Yes | No |
| Git for collections | Yes (local + remote) | No | Yes |
| Command palette | Yes | Yes | Yes |
| Pre/post scripts | Yes (own Rust language, not JS) | Yes | Yes |
| Command line runner | Yes (`rustman-cli`) | Yes (Newman) | Yes (Bruno CLI) |
| Large response viewer | Yes | No | No |

## Features

### Interface

- **Native GUI.** Built with [iced](https://github.com/iced-rs/iced) and drawn with wgpu. No webview, no Electron, no JavaScript runtime.
- **The layout.** Underline tabs, one URL field with the method inside it, and the response status, time and size in the response tab bar. Loading and error states have a Retry button. The title bar has a search box; **Use system title bar** in Settings → General switches to your desktop's window frame.
- **Command palette.** Ctrl/Cmd+K (or Ctrl/Cmd+P) searches open tabs, saved requests, history and commands, shown in groups.
- **Settings pages.** General (title bar, request timeout, global scripts), Appearance (theme, layout, zoom), Network & TLS, Git, Shortcuts, and About (version and updates).
- **Themes.** Violet, Amber, Midnight, Nord, Dracula, Kanagawa, Solarized and Light, picked from preview cards in Settings → Appearance.
- **Sessions.** Open tabs, unsaved edits included, are saved in the background 1.5 s after you stop typing and come back on the next launch, with the layout, split, zoom and sidebar.
- **Portable Linux build.** No WebKitGTK, GTK or pdfium dependency, so one binary runs on Debian, Arch, NixOS, immutable distros and minimal systems. HTML responses render natively (headings, paragraphs, lists, links, emphasis, quotes, code and tables) with a raw-source toggle, and raster images preview inline.

### Requests and responses

- **HTTP through reqwest.** No browser CORS limits. gzip, deflate, brotli and zstd responses are decoded, and the response keeps its real `Content-Encoding`, `Content-Length` and size on the wire. The response header shows how many redirects were followed.
- **Large responses.** Bodies up to 10 MB are kept; past that, the first 10 MB is shown. The viewer pages through the body, and search covers all of it.
- **Response previews.** HTML responses have a **Preview** / **Raw** toggle: a native rendered view (headings, paragraphs, lists, clickable links, emphasis, quotes, code blocks and tables) or the source in the viewer; searching switches to Raw. PNG, JPEG, GIF, WebP, BMP and ICO responses render inline with zoom and pan, alongside the format, dimensions and size; spreadsheets show the first sheet as a table. Anything undecodable or too large falls back to the saveable binary-response summary.
- **Network & TLS.** Send HTTP/1.1 only, ignore certificate errors (the status bar shows a **TLS checks off** chip while the global setting is on), or force TLS 1.2 or 1.3. Each collection can override certificate verification in Settings → TLS, and a request can override it again in its Settings tab; the effective value follows request → collection → global.
- **Timeout.** Settings → General → Request timeout applies to every request. The default is 30 s.
- **Auth.** Bearer, Basic, API key (header or query), Cookie, JWT (HS256), WSSE, AWS SigV4, OAuth 2.0 (Client Credentials, Password and Authorization Code with token caching), Digest (MD5/SHA-256), NTLMv2 and inherited folder/collection auth. Authorization Code's **Get Access Token** opens the system browser and listens for the callback on the Redirect URI (a free localhost port when left blank); the CLI uses saved or cached tokens. A cached or saved OAuth 2.0 token is available as `{{$oauth2.<token_id>.access_token}}`.
- **Bodies.** JSON, XML, Text, GraphQL (query, variables and an optional operation name), Multipart Form, and Form URL Encoded. GraphQL endpoints can be introspected to browse their schema, check fields to build a query, and autocomplete fields in the query editor. Multipart Form sends `multipart/form-data` (files get a Content-Type guessed from their extension) and Form URL Encoded sends `application/x-www-form-urlencoded`. JSON implies `application/json`, XML implies `application/xml`, and text is sent as `text/plain`, unless you set a `Content-Type`.
- **Environment variables.** `{{variable}}` from the active environment works in the URL, params, headers, auth fields, form fields, the body and WebSocket URLs. The URL bar shows the expanded URL under the field.
- **Secret variables and `.env` files.** Mark any variable **secret** in the variables editor to mask it behind a reveal toggle; its value stays in local storage and never reaches Git commits, exports, HTML docs or reports. Each collection can name an optional `.env` file in Settings → Presets: it is parsed at send time (`KEY=VALUE`, comments, quotes, optional `export`) as the lowest-precedence layer, its values are treated as secret, and `{{process.env.X}}` still reads the OS environment. Runner reports and `rustman-cli --json` mask secret and `.env` values as `****`. Cloud secret managers (Vault, AWS, Azure, GCP, 1Password) are not planned.
- **Proxy.** Settings → Network & TLS configures a global proxy: **System** follows `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`, **Custom** connects through an HTTP, HTTPS, SOCKS4 or SOCKS5 server with optional username/password and a bypass list, and **Off** disables proxying. Each collection can inherit the global setting, override it, or turn proxying off. Proxy passwords are treated as credentials: Git commits and exports without secrets leave them out, and the global proxy password stays in the local session. Loopback hosts always connect directly, and invalid proxy settings report a clear error instead of going direct. PAC (automatic proxy configuration) scripts are not supported.
- **Collection runner.** Run a collection from the title bar or a collection's menu with a request checklist, environment, iterations, CSV/JSON data rows, tag filters, parallel concurrency, pause/stop, live per-iteration results and request/response detail, and JSON, JUnit or HTML reports. Scripts can skip a request, jump to another request by name or stop the run, and read the current data row with `iteration_data()`. `rustman-cli run` uses the same runner.
- **WebSocket.** Type a `ws://` or `wss://` URL and the panel switches to WebSocket mode. Connections use the same TLS settings, proxy and timeout as requests. Binary frames show as size and hex, and the message list keeps the newest 1,000.
- **Code editor.** Syntax highlighting and line numbers for the request body and the response, with full text selection.
- **Scripting.** Pre-request, post-response and test scripts on requests, folders, collections and globally in a small language written in Rust, with sandwich or sequential flow, runtime and collection variables, and collection-run control. See [Scripting](#scripting).
- **Response examples.** Save the current response from the response header, or create an example by hand from a request's menu with its status, headers and body. Examples appear under their request in the sidebar; open one for a read-only view of the request snapshot and response, or press **Try** to send that snapshot in a new unlinked tab without changing the saved request. Examples are excluded from the sidebar's drag and drop.

### Import and export

- **cURL import.** Paste a command into the URL bar, or press Ctrl/Cmd+I to import one from the clipboard. "Copy as cURL" from Chrome, Firefox and Edge works in its bash, Windows cmd and PowerShell forms. Anything that can't be imported, such as a `-d @file` body, `-k`, digest auth or a proxy, is listed in a note rather than dropped. HTTPie commands import the same way.
- **cURL export.** Ctrl/Cmd+E copies the request as a cURL command, with `{{variables}}` filled in, or kept as written with **Keep {{variables}}**.
- **Code generator.** **Generate code** in the URL bar's actions menu turns the active request into a copyable snippet for cURL, Python (requests or httpx), JavaScript (fetch or axios), Go, Java, Rust, PHP, Ruby, C#, Kotlin, Swift or HAR 1.2. Inherited auth and collection headers are included, and **Keep {{variables}}** keeps placeholders instead of filling in the active environment.
- **Postman.** Import v2.0 and v2.1 collections with their descriptions, folders, auth (inherited auth too), collection variables (into the collection's Vars), text and XML bodies, URL-encoded and form-data bodies with file fields, and disabled rows. Postman's JavaScript scripts and tests are skipped with a warning. Export a collection as Postman v2.1 (descriptions included).
- **OpenAPI.** Import an OpenAPI 3 or Swagger 2 spec (JSON or YAML) from the file picker or a URL, including collection and operation descriptions. Bodies, path/query/header params, tag folders, servers as environments, form and multipart fields, and security schemes come across: HTTP bearer/basic, API key and OAuth 2.0 schemes become request and collection auth, with credentials left empty; schemes Rustman can't send yet are named in a warning. Export a collection as OpenAPI 3.0 (lossy: descriptions, paths, methods, bodies and auth schemes, with no credential values; response examples are not exported).
- **Bruno.** Import a classic `.bru` project folder, an OpenCollection YAML project, a parent folder holding several projects (all are imported in one go), a single-file Bruno JSON export, or a standalone `.bru` request. Folders, collection and folder auth and headers, environments, query and path params, and JSON, XML, GraphQL, form and multipart bodies come across. Bruno's JavaScript scripts and tests are skipped with a warning, since Rustman uses its own scripting engine.
- **OpenCollection, HAR and Insomnia.** Import OpenCollection YAML (descriptions, folders, auth, variables, scripts, environments and GraphQL items), HAR 1.2 archives (requests from recorded traffic), and Insomnia v4 JSON exports (workspaces, descriptions, folders, environments and requests). Export a collection as OpenCollection YAML (for Bruno, descriptions included) or HAR 1.2.
- **WSDL.** Import a WSDL document as SOAP request templates with `SOAPAction` and an envelope built from its schema.
- **Rustman JSON.** Export a collection, or all collections, for lossless import back into Rustman. **Include secrets** in the export dialog is off by default: passwords, tokens, API keys, cookies, credential headers and credentials inside response examples are left out of every export that can hold them, and `{{variables}}` are always kept. Secret variable values and `.env` values are never exported, even when **Include secrets** is on. OpenAPI security schemes never contain credential values.
- **HTML docs.** Export a collection's documentation from its menu as a single self-contained HTML file with embedded styling, server-rendered request sections and inline search. It includes collection, folder and request descriptions, request details and response examples, and lists environment, collection, folder and request variable names. Variable values are never written; URL passwords and credential headers and query values are masked.
- **From a URL.** Import an OpenAPI spec, Postman collection, single-file Bruno export or Rustman collection from a URL, with a header for specs behind auth and `{{variables}}` from the active environment. The collection remembers where it came from: **Refresh** on it fetches it again, shows what would be added, changed and removed, and updates it in place, so open tabs, unsaved edits and the secrets you set stay.
- **Refresh from a Bruno folder.** Every Bruno project imported from a folder remembers that folder. **Refresh** reads the folder again, shows what would be added, changed and removed, and updates the collection in place while keeping local secrets and unsaved tab edits. The local folder path is stored only in Rustman's database, not in git commits or exports.
- Import errors and warnings name the item at fault. Importing a collection you already have asks whether to replace it, skip it or import a copy.

### Collections, history and Git

- **Collections.** Folders, drag and drop, and Duplicate from a request's menu. Ctrl/Cmd+S saves a tab to its collection; a new tab asks where. Deleting a collection or folder asks first; deleting a request or an environment shows an Undo toast for 8 seconds. If the database can't be written, the status bar says so and the tab stays marked unsaved.
- **History.** Each entry records the request as it was sent, and opens as a new draft.
- **Git for collections.** The Source Control panel commits collections as JSON files, shows the log and the working diff, restores any commit, makes and switches branches, and handles several repos. Clone, fetch, pull and push go through your system git, so they use the SSH keys and logins you already have.
  - Tokens, passwords, API keys and cookies are stripped from the files Rustman commits and kept in the local database. A pull, branch switch or restore keeps your local values.
  - Commits use the name and email `git commit` would use in that repo, unless you set both in Settings → Git. Rustman never changes your git config.
  - Switching branches with uncommitted changes asks you to commit or discard them first. After a pull, branch switch or restore, tabs without edits update in place, and edited tabs offer **Reload** or **Keep mine**.
  - Opening a folder that isn't a repo asks before running `git init`.

### Keyboard

Ctrl on Linux and Windows, Cmd on macOS. Settings → Shortcuts has the same list.

| Action | Keys |
|---|---|
| Send request | Ctrl/Cmd+Enter |
| New tab, close tab | Ctrl/Cmd+T, Ctrl/Cmd+W |
| Save request | Ctrl/Cmd+S |
| Command palette | Ctrl/Cmd+K |
| Focus the URL | Ctrl/Cmd+L |
| Find in the response (with the response focused) | Ctrl/Cmd+F |
| Copy as cURL | Ctrl/Cmd+E |
| Import cURL from the clipboard | Ctrl/Cmd+I |
| Next or previous tab | Ctrl/Cmd+Tab and Ctrl/Cmd+Shift+Tab, or Ctrl/Cmd+PageDown and PageUp |
| Go to tab 1–9 | Alt+1 to Alt+9 |
| Zoom in, out, reset | Ctrl/Cmd+=, Ctrl/Cmd+-, Ctrl/Cmd+0 |

### Self update

Settings → About → Updates checks GitHub releases and installs a newer one in place. The download is checked against the release's `SHA256SUMS`, and an older version is never installed. Running from an AppImage replaces the AppImage file itself; the other builds swap the binary. Package-manager builds leave the updater out (see [Build from source](#build-from-source)).

## Scripting

![Rustman Scripting](docs/rustman-scripting.png)

Pre-request, post-response and test scripts run on [**rustman-engine**](https://github.com/rust-man-org/rustman-engine), a small scripting language written in Rust for this app: not JavaScript, no `pm.*` API, no embedded runtime. A test script's assertions land in the response's **Tests** tab, with a selectable **Console** for anything you `print(...)`. **Global scripts** (Settings → General), collection scripts, **folder scripts** (Folder settings) and a request's own scripts run around every send. A collection's **Script** tab picks the **Script flow**: **Sandwich** (default) runs request, folder and collection post-response scripts from the request outward, then request, folder and collection tests; **Sequential** runs collection, folder and request in order for each phase.

A pre-request script's `set_env` applies to the request it runs for, so a `{{token}}` it sets is the one that is sent; `set_header`/`delete_header`, `set_body`, `set_url` and `set_method` change only that send. `set_var` writes a runtime variable (visible to later scripts and requests in a run, not saved), and `set_collection_var` writes a collection variable that the app saves. In a post-response or test script, `body()` and `url()` return what was sent, with variables filled in. `interpolate(...)` fills `{{variables}}` and dynamic `{{$...}}` values inside a script, including `{{$oauth2.<token_id>.access_token}}` for saved or cached OAuth 2.0 tokens.

The language has `let`, `if`/`else if`/`else`, `while`/`for` loops, `fn` functions, indexing, arithmetic (`*`, `/`, `%`, unary `-`), regex (`regex_match`/`regex_replace`), `len`/`keys`/`values`, request reads (`method`, `request_name`, `tags`) and response metadata (`status_text`, `headers`, `duration_ms`, `url`, `size_bytes`). You get `env`/`set_env`, `set_var`/`set_collection_var`, `header`/`headers`/`set_header`/`delete_header`, `cookie`, `body`/`set_body`, `url`/`set_url`/`set_method`, `test`, `print`, `contains`, base64, `jwt_decode`, `json_parse`/`json_stringify`, hashing and HMAC (`md5`, `sha1`, `sha256`, `sha512` and `hmac_md5`, `hmac_sha1`, `hmac_sha256`, `hmac_sha512`), and AES-256-GCM. Collection runs also honour `set_next_request`, `skip_request` and `stop_execution`, and expose the current CSV/JSON data row as `iteration_data()`. `==` compares lists and objects by content. `contains` covers keyword checks:

```
test("no stack trace leaked", !contains(response.text(), "panicked at"))
test("user is an admin", contains(response.json().roles, "admin"))
```

It is a substring test on a string, a membership test on a list and a key test on an object. `haystack.contains(needle)` is the same function.

Full grammar, built-ins, limits, and a copy-pasteable **LLM prompt** that writes scripts for you: [rust-man-org.github.io/rustman/scripting.html](https://rust-man-org.github.io/rustman/scripting.html).

## Command line

`rustman-cli run` sends every request in a collection, in the order the app lists them, and prints one line per request. It is meant for scripts and CI. `rustman-cli docs` writes standalone HTML documentation for a collection.

Each release ships it next to the app downloads as `rustman-cli-<arch>-linux.tar.gz`, `rustman-cli-universal-macos.tar.gz` and `rustman-cli-<arch>-windows.zip`. To build it yourself:

```sh
cargo build --release -p rustman-cli
target/release/rustman-cli run api.postman_collection.json --var base_url=https://staging.example.com
target/release/rustman-cli docs api.postman_collection.json --out api-docs.html --title "Storefront API"
```

```
200       12 ms     1.5 KB  GET List items
                             failed: has id

1 request, 1 failed
```

- `SOURCE` is a collection file (Rustman, Postman, Bruno, OpenAPI/Swagger, OpenCollection, HAR, Insomnia, HTTPie or WSDL), a Bruno project directory, or the name or id of a collection saved in the app.
- `--env <NAME>` fills in `{{variables}}` from a saved environment, and `--var KEY=VALUE` sets one on top; repeat it as needed.
- A collection's `.env` setting is loaded relative to the collection file (or the data directory for saved collections), with `{{process.env.X}}` reading the OS environment.
- A collection's proxy and certificate settings apply to its requests; a saved collection inherits the app's saved global proxy and global "ignore certificate errors" setting, while a collection file starts from the environment proxy (`System`) with certificate checks on. Request-level TLS overrides still apply. PAC scripts are not supported.
- `--request <NAME>` sends only the requests with that name or id.
- Pre-request, post-response and test scripts run, plus folder scripts, the collection's scripts and the app's global scripts for a saved collection, in the collection's script flow. What one request's scripts set, the next one reads. Scripts can skip a request, jump by request name or stop the run, and read the current data row with `iteration_data()`. `--no-scripts` turns them off.
- `--json` prints the results as JSON, masking secret variable and `.env` values as `****` in its output and in JSON/JUnit/HTML reports. `--timeout <MS>` (default 30000), `--insecure` and `--data-dir <DIR>` cover the rest; `rustman-cli --help` lists everything.
- A request fails when no response came back, its status is 400 or more, or a test failed. The exit status is 0 when nothing failed, 1 when a request failed, and 2 when nothing could be run.

### Documentation

`rustman-cli docs <SOURCE> --out <FILE> [--title <TITLE>] [--data-dir <DIR>]` writes a single self-contained HTML page for a collection file (Rustman, Postman, Bruno, OpenAPI/Swagger, OpenCollection, HAR, Insomnia or WSDL) or a collection saved in the app. `--title` defaults to the collection's name. The page includes descriptions and response examples, and lists only environment and collection variable names; it never contains variable values, URL passwords, credential headers or credential query values. Exit status is 0 on success and 2 when the source or output can't be read or written.

## What works and what does not

A few things are still missing.

- **Environment variables use the active environment only.** There are no collection, global or dynamic (`{{$guid}}`) variables, and substitution is a single pass. A name the environment doesn't define, or any `{{var}}` with no environment active, goes out as written.
- **Git commits are manual.** Nothing commits on save. Merge conflicts aren't resolved in the app: resolve them with git, and Rustman reads the result back.
- **Query params are not treated as secrets.** Git commits and exports blank auth fields, cookies and credential headers, but a key typed into a query param stays in the file.
- **No per-request timeout.** The one timeout in Settings → General applies to every request.
- **The CLI doesn't save what scripts change.** `set_env`, `set_var` and `set_collection_var` in a `rustman-cli` run last for that run only.

## Download

Grab the latest build from the [releases page](https://github.com/rust-man-org/rustman/releases/latest).

| Platform | File |
|---|---|
| macOS (Apple Silicon + Intel) | `Rustman-macos-universal.dmg` |
| Windows x86_64 | `Rustman-*-setup-x86_64.exe` or `rustman-windows-x86_64.zip` |
| Windows arm64 | `Rustman-*-setup-aarch64.exe` or `rustman-windows-aarch64.zip` |
| Linux x86_64 | `Rustman-linux-x86_64.AppImage` or `rustman-linux-x86_64.tar.gz` |
| Linux arm64 | `Rustman-linux-aarch64.AppImage` or `rustman-linux-aarch64.tar.gz` |
| CLI (Linux) | `rustman-cli-<arch>-linux.tar.gz` |
| CLI (macOS) | `rustman-cli-universal-macos.tar.gz` |
| CLI (Windows) | `rustman-cli-<arch>-windows.zip` |

From 0.4.0 on, each release also has a `SHA256SUMS` file for checking the downloads.

The Windows setup.exe installs the binary with Start Menu and uninstall entries (`packaging/windows/rustman.iss`). The zip is still what the in-app updater downloads. The Linux AppImage holds the binary, icon, desktop entry, `libz`, `X-AppImage-*` metadata and AppImageUpdate info, and ships with a matching `.zsync` file; make it executable and run it (it needs FUSE 2, or `--appimage-extract-and-run` where FUSE is unavailable). The tarball holds the binary, its icon and desktop entry, and `install-desktop-entry.sh`, which installs the last two for your user so the app shows its own icon. The binary has no WebKitGTK, GTK or PDF runtime dependency. HTML responses render natively with a raw-source toggle, raster images preview inline, and PDFs as a binary-response summary.

### Debian

Rustman is available from the [pkg.haus](https://pkg.haus) APT archive for Debian stable, testing and unstable on amd64 and arm64, built from source at release tags. Set up the archive per the instructions on [pkg.haus](https://pkg.haus), then run:

```sh
sudo apt install rustman
```

## Build from source

You need:

- [Rust](https://www.rust-lang.org/tools/install) 1.88 or newer. Rustman uses edition 2024 and let chains, and some dependencies need 1.88. The latest stable Rust works.
- A C compiler and CMake. git2 builds vendored libgit2 and OpenSSL, and rusqlite bundles SQLite, all from source.
- On Linux, the system libraries listed below.

The scripting engine and the editor fork come from `rust-man-org` repos on GitHub. Cargo fetches them, so there is nothing extra to clone.

```sh
git clone https://github.com/rust-man-org/rustman
cd rustman
cargo build --release
```

The app ends up at `target/release/rustman`. `cargo build --release -p rustman-cli` builds the command line runner at `target/release/rustman-cli`. The longer guide is [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

Package managers should build with `--no-default-features`:

```sh
cargo build --release --no-default-features
```

That compiles the in-app updater out: no launch check, no Updates card in Settings → About, no update banner, and none of the code that replaces the running binary. The package manager stays the only thing that changes the installed executable. The default build keeps the updater.

### Linux system dependencies

```sh
sudo apt-get install -y \
  libxkbcommon-dev libxkbcommon-x11-dev libxi-dev libx11-dev \
  libxcb1-dev libxcb-xkb-dev libdbus-1-dev \
  pkg-config cmake build-essential
```

macOS needs the Xcode command line tools and Windows the MSVC build tools, plus CMake on both.

On Windows, after a release build, [Inno Setup 6](https://jrsoftware.org/isinfo.php) can turn `target/release/rustman.exe` into an installer:

```bat
ISCC.exe packaging\windows\rustman.iss
```

The setup lands in `dist/`. Pass `/DMyAppVersion=…` and `/DMyArch=…` to override the defaults in the script.

On Linux, after a release build, `packaging/linux/build-appimage.sh` builds `Rustman-linux-<arch>.AppImage` and its `.zsync` file for the host x86_64 or aarch64 (or set `ARCH`, and `VERSION` to override the version from `Cargo.toml`) with pinned, checksum-verified AppImage tools.

### Development

```sh
cargo run
cargo test --workspace
```

## Tech stack

- **GUI.** [iced](https://github.com/iced-rs/iced) 0.14, drawn with wgpu.
- **HTTP.** reqwest with rustls.
- **WebSocket.** tokio-tungstenite.
- **Storage.** rusqlite with bundled SQLite, the source of truth for your data.
- **Collection version control.** git2 (vendored libgit2 and OpenSSL) for local commits, and your system git for remotes.
- **Code editor and highlighting.** Rustman's [iced-code-editor-rustman](https://github.com/rust-man-org/iced-code-editor-rustman) fork (upstream by LuDog71), pinned to a tag and backed by syntect.
- **Self update.** self-replace.
- **Scripting.** [rustman-engine](https://github.com/rust-man-org/rustman-engine), its own crate, not JS or QuickJS.

## Documentation

- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md): building, the workspace crates, the app's architecture, persistence and testing.
- [rust-man-org.github.io/rustman/scripting.html](https://rust-man-org.github.io/rustman/scripting.html): the scripting reference, with worked examples and an LLM prompt you can copy.
- [rust-man-org.github.io/rustman/#roadmap](https://rust-man-org.github.io/rustman/#roadmap): what I am building next.

## Thanks

Two things Rustman relies on live in their own repos under [rust-man-org](https://github.com/rust-man-org), pinned by tag and fetched by cargo.

- **[iced-code-editor](https://github.com/LuDog71FR/iced-code-editor)** by **LuDog71** is the editor behind the request body and the response viewer. Rustman uses its own MIT-licensed fork, [iced-code-editor-rustman](https://github.com/rust-man-org/iced-code-editor-rustman), so it can be patched without waiting on a release. Thank you for building it.
- **[rustman-engine](https://github.com/rust-man-org/rustman-engine)** is the scripting language, written for Rustman.

Rustman also stands on [iced](https://github.com/iced-rs/iced), [reqwest](https://github.com/seanmonstar/reqwest), [tokio](https://github.com/tokio-rs/tokio), [syntect](https://github.com/trishume/syntect), [rusqlite](https://github.com/rusqlite/rusqlite) and [git2-rs](https://github.com/rust-lang/git2-rs).

## AI and contributions

Rustman is built with help from AI coding tools, and pull requests made with AI are welcome. Every PR, AI-assisted or not, is held to the same bar: idiomatic Rust, SOLID design, clean code with few comments (only where the reason isn't obvious), no dead code, and a test for every fix.

New features go through an issue first: open one and agree on the design, then send the PR. Bug fixes can go straight to a PR.

## Come say hi

Questions, bugs and ideas are welcome on the **[Discord](https://discord.gg/vfa8rKYzKG)**.

## License

MIT. See [LICENSE](LICENSE).

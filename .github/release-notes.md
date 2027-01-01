## 0.4.2

Local agent access over MCP, seven interface languages, a timeout per request, generated test data, Debian packages, and import and export fixes.

### New

- **Local agent access over MCP** (#87). Pair one collection in Settings → General → Agent access, have your MCP client run `rustman mcp`, and approve each list or draft in the app. Nothing listens until you start pairing. [Setup and agent prompt](https://rust-man-org.github.io/rustman/mcp.html). The file-based storage asked for in #87 is not part of this.
- **Seven interface languages** (#86). English, German, Spanish, French, Brazilian Portuguese, Japanese and Simplified Chinese, in Settings → Appearance or from the system language. Status messages stay in English.
- **A timeout per request**, in the request's Settings tab. `rustman-cli` follows it, and `--timeout` overrides it.
- **Generated test data** (#84). `{{$guid}}`, `{{$timestamp}}`, `{{$isoTimestamp}}`, `{{$randomInt}}` and `{{$randomBoolean}}` get a new value on each send. The Generator button in an environment adds a named one that every field in the request shares.
- **Debian packages** for amd64 and arm64 (#80).
- **The window size is remembered** across restarts (#85), by @willowquant in #88.
- A Nix flake for the development environment (#41).

### Fixed

- Postman query values are no longer encoded twice (#90).
- cURL export with **Keep {{variables}}** no longer puts `https://` in front of a leading `{{baseUrl}}` (#89).
- A Postman import warns when it skips scripts (#82), by @krrish-halder in #81.
- Saves and exports go through a temporary file, so a failed save keeps the previous file.
- A response opened in the browser is written to a file only you can read.

### Under the hood

- Built with Rust 1.101. Spreadsheet, ZIP, Git and SQLite dependencies are updated, including security fixes.

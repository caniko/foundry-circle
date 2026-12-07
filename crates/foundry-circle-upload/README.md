# foundry-circle-upload

Convert Foundry VTT assets and upload them to a [Foundry Circle](../..) broker.
The crate ships the `foundry-circle-upload` binary and a reusable library for
desktop clients.

## Install

With Nix:

```bash
nix build .#foundry-circle-upload
./result/bin/foundry-circle-upload --help
```

Or from a checkout:

```bash
cargo install --path crates/foundry-circle-upload
```

Conversion invokes `ffmpeg` and `ffprobe` from `PATH` (`pkgs.ffmpeg` on NixOS);
commands report a clear error if either is missing.

## Sign in

```bash
foundry-circle-upload login --server https://foundry.example.com
```

The client listens on a random `127.0.0.1` port, always prints the authorization
URL, tries to open your browser, and waits five minutes for the redirect; on a
machine without a browser, forward that loopback callback port from the host
running the browser. After Rauthy login, the client
saves the session to `$XDG_CONFIG_HOME/foundry-circle/session.json` (mode 0600),
`~/Library/Application Support/foundry-circle/session.json` on macOS, or
`%APPDATA%\foundry-circle\session.json` on Windows.

```bash
foundry-circle-upload whoami    # server, expiry, and the signed-in principal
foundry-circle-upload logout    # delete the local copy of the session
```

`logout` deletes only the local copy and does not itself revoke the server
session (a browser logout or admin revocation invalidates sessions server-side).
A command using an expired or revoked session fails and asks you to sign in
again.

HTTPS (`https`) is required; plain `http` is accepted only for `localhost` or
`127.0.0.1` (for local development without TLS).

## Push assets

```bash
foundry-circle-upload push --kind token tokens/guard-red.png
foundry-circle-upload push --kind map --grid-px 100 maps/crypt.png
foundry-circle-upload push --kind token --dry-run tokens/*.png
```

`push` stages each converted file in a temporary directory, uploads it and
prints its Foundry data-relative path:

```
tokens/guard-red.png -> <prefix>/tokens/guard-red.webp
```

| Flag                                      | Meaning                                                                                                                            |
| ----------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `--kind token\|map\|tile\|artwork\|audio` | Force the asset kind. Defaults follow the input format: still images become `artwork`, video becomes `map`, audio becomes `audio`. |
| `--token-px N`                            | Token side in pixels, 200-400 (default 400). Tokens are square, aspect preserved, transparent padding added.                       |
| `--grid-px N`                             | Map grid cell in pixels (default 100). Maps snap to whole cells from the top-left corner.                                          |
| `--audio vorbis\|opus`                    | Codec for lossless audio masters (default `vorbis`).                                                                               |
| `--audio-kbps N`                          | Audio bitrate, 64-192 (default 128).                                                                                               |
| `--dry-run`                               | Convert and print the planned names without uploading; needs no session.                                                           |

- The broker never overwrites. The client reports `409` as `exists` and skips
  to the next file. Upload changed files under new names.
- An expired session or non-GM account stops the run. Conversion failures and
  rejections are reported per file; any failed file makes the exit code non-zero.
- The client rejects files over the broker's 100 MiB per-asset limit before sending.
- The broker requires lowercase words joined by dashes
  (`[a-z0-9]+(-[a-z0-9]+)*`) with an extension the kind accepts. Conversion
  normalizes names; check hand-made files yourself.

## What is automatic, and what is not

Conversion follows the Foundry media guide:

- Supply south-facing (down) token art. Conversion resizes and pads, but
  doesn't rotate or redraw.
- Prefer maps without a baked-in grid so Foundry can draw one cleanly;
  conversion scales the image and snaps dimensions to whole grid cells from the
  top-left corner without aligning any drawn grid.
- No lossy re-encoding of lossy sources: WebP tiles and artwork copy unchanged;
  MP3 stays MP3.

## Library

```rust
use foundry_circle_upload::{AssetKind, Options, convert, login, save_session, upload};

let session = login("https://foundry.example.com").await?;
save_session(&session)?;

let staging = std::path::Path::new("/tmp/foundry-staging");
let converted = convert(
    std::path::Path::new("guard-red.png"),
    Some(AssetKind::Token),
    &Options::default(),
    staging,
)?;
let foundry_path = upload(&session, AssetKind::Token, &converted).await?;
```

`convert` blocks on `ffmpeg`; `login`, `whoami`, `join_url`, and
`upload` are async on tokio. Errors are typed: `Exists`, `Expired`, `Forbidden`,
`NotConfigured`, `Rejected { status, message }`, `TooLarge`, `InvalidName`,
and the transport variants.

`join_url` returns the play host's `/_circle/enter` when a game is running,
or `None` otherwise. Open it in the system browser for the play host's own
OIDC login and Foundry handoff.

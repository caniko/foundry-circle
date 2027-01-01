# Uploading assets

Game masters and admins convert assets on their own machine and upload them to
Foundry Circle. The broker validates every upload again on the server and writes
it into the directory Foundry serves as `circle/`.

You can upload while the world is stopped; you only need to be signed in as a
game master or admin.

## Install the uploader

Download the **Foundry Circle** `0.2.2` (or newer) release from
<https://github.com/caniko/foundry-circle/releases>:

| Platform | Archive                                                   |
| -------- | --------------------------------------------------------- |
| Windows  | `foundry-circle-<version>-x86_64-windows.zip`             |
| macOS    | `foundry-circle-<version>-aarch64-darwin.tar.gz`          |
| Linux    | `foundry-circle-<version>-x86_64-linux-nix-bundle.tar.gz` |

The Windows archive contains `foundry-circle-desktop.exe`,
`foundry-circle-upload.exe` and `WebView2Loader.dll`; WebView2 itself ships with
Windows 10 and 11. The macOS and Linux archives contain both the desktop app
and the command-line tool.

The uploader uses `ffmpeg` and `ffprobe` from your `PATH` for conversion. Install
them before uploading if your system does not already provide them.

## Sign in

Open `foundry-circle-desktop` and sign in, or run the command-line login:

```bash
foundry-circle-upload login --server https://vtt.tartanoglu.com
```

The tool opens your browser for the Rauthy sign-in and saves its own session
locally (mode `0600`). It does not copy a browser cookie. Check the session or
remove the local copy with:

```bash
foundry-circle-upload whoami
foundry-circle-upload logout
```

`logout` removes only the local copy; browser logout or an admin revocation
invalidates the server session.

## Convert and upload

From the desktop app, pick the asset kind and options, then drop files into the
window. Files upload one at a time.

From the command line:

```bash
foundry-circle-upload push --kind token tokens/guard-red.png
foundry-circle-upload push --kind map --grid-px 100 maps/crypt.png
foundry-circle-upload push --kind audio --audio vorbis --audio-kbps 128 music/tavern.ogg
foundry-circle-upload push --kind token --dry-run tokens/*.png
```

`push` converts each file in a temporary directory, uploads it and prints its
Foundry data-relative path, for example:

```text
circle/tokens/guard-red.webp
```

| Option                                    | Meaning                                                                                                               |
| ----------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| `--kind token\|map\|tile\|artwork\|audio` | Force the asset kind. Without it, still images become `artwork`, video becomes `map` and audio becomes `audio`.       |
| `--token-px N`                            | Token side in pixels, 200–400 (default 400). Tokens are square; aspect is preserved and transparent padding is added. |
| `--grid-px N`                             | Map grid cell in pixels (default 100). Maps snap to whole cells from the top-left corner.                             |
| `--audio vorbis\|opus`                    | Codec for lossless audio masters (default `vorbis`).                                                                  |
| `--audio-kbps N`                          | Audio bitrate, 64–192 (default 128).                                                                                  |
| `--dry-run`                               | Convert and print planned names without uploading; needs no session.                                                  |

Use these conversion habits:

- Supply south-facing (down) token art. Conversion resizes and pads, but does
  not rotate or redraw art.
- Prefer maps without a baked-in grid; Foundry draws a clean grid over the map.
- Lossy sources are not re-encoded: WebP tiles and artwork copy unchanged, and
  MP3 stays MP3.

## Server rules and limits

- Only game masters and admins can upload. A player session is refused with
  `403`.
- Each file must be at most 100 MiB. The client refuses larger files before
  sending them; oversized bodies may be rejected with a plain `413`.
- Conversion normalizes names to lowercase words joined by dashes
  (`[a-z0-9]+(-[a-z0-9]+)*`) with an extension the kind accepts.
- The broker checks the declared kind, the name, the content type, the bytes'
  magic and safe SVG content. Uploads are sent as raw bytes with
  `Content-Type: application/octet-stream`.
- Existing files are never overwritten. A taken name returns `409`
  `{"error":"asset_exists"}`; upload changed files under a new name.
- The uploader stops on an expired session or a non-GM account. Per-file
  conversion or validation failures are reported and make the command exit
  non-zero.

Uploads land under the asset prefix (`circle/`), in directories matching the
kind: `tokens/`, `maps/`, `tiles/`, `artwork/` and `audio/`. Foundry mounts that
directory read-only at `Data/circle`, so after an upload pick the file from the
`circle/<kind-directory>/` folder in Foundry's file picker.

## Error codes

Errors return JSON `{"error":"<code>"}`:

| Code                       | Meaning                                                              |
| -------------------------- | -------------------------------------------------------------------- |
| `asset_exists`             | The name is already taken; choose a new name.                        |
| `invalid_kind`             | The kind is not `token`, `map`, `tile`, `artwork` or `audio`.        |
| `invalid_name`             | The name does not follow the naming rule or extension for that kind. |
| `empty_body`               | The upload contained no bytes.                                       |
| `content_mismatch`         | The bytes do not match the name, magic check or safe SVG rules.      |
| `unsupported_content_type` | The request did not send `application/octet-stream`.                 |
| `assets_not_configured`    | The server has no asset directory configured; contact the operator.  |

An expired or revoked session asks you to sign in again.

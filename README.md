# Foundry Circle

<!-- simit:badges:start -->

![CI](https://img.shields.io/badge/CI-managed-2088ff) [![Nix](https://img.shields.io/badge/Nix-drift-5277c3)](flake.nix) [![docs](https://img.shields.io/badge/docs-enabled-6f42c1)](https://docs.rs/foundry-circle) [![artifacts](https://img.shields.io/badge/artifacts-configured-2ea44f)](.github/workflows/release.yml)

<!-- simit:badges:end -->

Foundry Circle is a Rust/Axum broker for the active Foundry VTT world, with a
Dioxus 0.8 operator console (tartan-ui). PostgreSQL stores only control-plane
state; Foundry remains authoritative for world documents.

User documentation is built with mdBook under `docs/` and served from
`/docs/` on the platform site. Run `mdbook serve docs` from the development
shell to preview it locally.

The broker provides health and discovery endpoints, a typed driver interface,
OIDC login, PostgreSQL-backed sessions and a capability registry.
`/api/v1/readyz` returns `200` when PostgreSQL is ready or `503` otherwise.
It reports the world lifecycle separately. If the driver fails, `driverReady`
is `false` and `lastDriverError` describes the failure without page content or
credentials. Live driver operations return `world_not_ready` until the world
is ready (idempotent command replay can still return a cached `200`).

The Linux package check runs the browser tests against Chromium and the public
PIXI 7.4.3 bundle used by Foundry 14.367. They exercise the startup sequence on
loopback, without a licensed world. To run them separately:

```sh
FOUNDRY_CHROMIUM="$(command -v chromium)" \
FOUNDRY_TEST_PIXI="<pixi.js 7.4.3>/dist/pixi.min.js" \
cargo test -p foundry-circle --lib driver::live::headless:: -- --ignored --test-threads=1
```

Admins and the GM who holds the active session lease can read `actors`, `scenes`,
`messages`, `playlists` and `tables` via `GET /api/v1/world/documents/{collection}`
or `GET /api/v1/world/documents/{collection}/{id}` (other GMs get `403`). Admins can send `chat.create`,
`dice.roll`, `scene.activate`, `combat.update` and `playlist.control` to
`POST /api/v1/world/commands`; each needs an `idempotencyKey`. Events and
JSON-patch mutations are not implemented.

## Character builder

Session zero runs in the console: a GM opens character creation for an adopted
world and sets allowed ability methods. PostgreSQL stores `campaign_rules` and
`character_drafts`; only approval writes to Foundry.

- `GET /api/console/characters` lists your drafts and, for GMs, the session-zero
  rules and party board. `/api/console/characters/{id}` shows one draft.
- Server functions: `characters_view`, `builder_view`, `save_rules`,
  `create_draft`, `update_draft`, `roll_abilities`, `grant_reroll`,
  `delete_draft`, `submit_draft`, `request_changes` and `approve_draft`.
  Every mutation rejects a missing session with `not_signed_in` and an
  unauthorized role with `permission_denied`, and rechecks scores, name, draft
  ownership and campaign open status.
- Scores follow the chosen method: standard array, 27-point buy, 4d6 drop lowest
  or manual. The server generates rolls with OS randomness and stores them once
  per draft; `update_draft` never writes the `rolls` column.

### Class step

Pick one class from the campaign's enabled sources. The console walks that
class's dnd5e advancements (no hard-coded choices): trait pools render as
checkbox groups capped at the advancement's count (e.g., two cleric skills),
item choices as radio buttons (Divine Order), and granted features lead to
their own choices. Options already on the draft say "already have", and the
"to do" list links every open decision to its step. `update_draft` revalidates
each pick against the decision it names; switching classes clears the previous
class's picks.

Trait choices show only eligible options: expertise requires proficiency;
mastery requires weapon-kind proficiency. Item choices hide feats with unmet
level or named-item prerequisites. Losing a saved class from enabled sources
puts Class back on the "to do" list. Subclass and class-level feat choices wait
for level 2+. The builder does not handle spell choices; players pick spells in
Foundry after approval.

### Origin step

Pick a species and background from the campaign's enabled sources. The same
advancement walker uses radio buttons for multiple sizes and opens
species-granted feat choices. Apply the 2024 background bonus (+2 and +1, or +1
to all three) only to abilities its configuration leaves open, within each
ability's cap and a score ceiling of 20. Each ability row shows
`base + bonus = total (modifier)`; point buy and array validate only the base.
ASI answers live in `DraftChoices::asi` beside the picks; changing species or
background prunes inapplicable answers and prompts for choices the new origin
requires.

### Equipment step

Class and background each show one radio per starting kit or listed gold
allowance. A class's top-level `OR` lists separate kits (e.g. the fighter's
two); a single top-level `AND` lists one. Kits store document uuid and count
(`count: null` means one), add currency as plain gold, label categories like
holy symbols "ask your DM for", and show one line per nested choice. The
campaign's equipment mode limits the list to kits, gold or both. `update_draft`
revalidates each answer against the options its chosen class or background
offers; replacing either drops its equipment answer beside its picks.

### Details, review and the DM board

Details accepts fifteen optional text fields, up to 2000 characters each:
alignment, faith, gender, age, height, weight, eyes, hair, skin, appearance,
personality trait, ideal, bond, flaw and backstory. Empty fields aren't stored;
other keys return `invalid_detail`.

Review shows ability totals, level 1 hit points (class hit die maximum plus
the total Constitution score's modifier), proficiencies, features, equipment
and the "to do" list. "Submit for review" stays disabled while any decision is
open. In one transaction, `submit_draft` locks the signed-in player's own draft,
recomputes the to-do list from the world's catalog and campaign rules, then
moves `draft` to `submitted`. Incomplete drafts return `draft_incomplete` even
from stale pages. Submitted drafts allow no edits or rolls.

The party board shows every draft's status, open decisions, class, species,
background, totals and honest rolls. It displays a skill coverage table built
from the sheet's `granted_traits` and lists skills nobody in the party has. Its
open-decision count matches the player's to-do list because both use the same
calculation. A GM or admin uses `request_changes` to return a submitted draft
to `draft` with a note of one to a thousand characters. The broker stores it in
`dm_note`, audits it and displays it atop the player's sheet.

### Approval

An admin or the GM running the draft's world session can `approve_draft` if
the draft is `submitted` and the driver reports a `Ready` world whose ID
matches the draft's world ID. Approval locks the draft row while mapping a new
Foundry user, then relocks it, rechecks preconditions, and holds the lock
through actor creation so two approvals cannot both create. It recomputes the
to-do list from world content with the same function `submit_draft` uses and
rejects incomplete drafts with `draft_incomplete`. For players who've never
entered, approval uses the same user creation call as entry and stores the
mapping in `foundry_users`. Approval sets no password; entry sets it on the
player's first join.

After Foundry responds, the broker sets `approved` with the `actor_id` and
tries to post the name, class, method and rolls to chat. It audits each refusal
with its code: `permission_denied`, `world_not_ready`, `world_mismatch`,
`draft_not_submitted`, `draft_incomplete`, `module_missing`, `module_outdated`,
`foundry_rejected` and two database codes.

The module's `createCharacter(args)` returns any existing actor whose
`flags["foundry-circle"].draftId` matches the draft (including on retry after a
timeout). Otherwise it builds the actor in memory, applies all advancements
with dnd5e's `apply`/`automaticApplicationValue` in `AdvancementManager` order,
then calls `Actor.create` once. It gives the player
`CONST.DOCUMENT_OWNERSHIP_LEVELS.OWNER` and points their user at the sheet. The
broker sends one bounded JSON argument (`WorldOp::CharacterCreate`), never
JavaScript; `POST /api/v1/world/commands` doesn't expose it.

**C4 and C5 must pass on a disposable dnd5e 6.1.0 world before canix pins this
revision.** On a licensed host, `acceptance::live::c4_c5` starts a second Foundry
on a Unix socket (no TCP listener; the test forwards loopback), with copies of
dnd5e and this checkout's module and a disposable PostgreSQL. The broker adopts
the world, syncs rules and approves the Human, Acolyte, Cleric 1 fixture
(`tests/fixtures/acceptance/cleric.json`). On the GM's page, the test
independently builds the same character as a player would: dropping each root
on the sheet, answering dnd5e's advancement forms and dragging in the starting
kit (`tests/fixtures/acceptance/reference.js`).

C4 compares `system.abilities`, `system.skills`, `system.tools`, `system.traits`,
hit points, currency and the multiset of item names with their quantities. Each
item the reference actor received through an advancement must carry
`flags.dnd5e.sourceId` and `advancementOrigin` on the approved actor. From the
player's page, C5 checks owner permission, sheet editability and
`game.users.get(id).character.id`. The tests skip Rauthy sign-in,
server-function wrappers and draft edits. Both builds leave spell choices and
kit categories ("any holy symbol") to the player; the test lists them in the
report.

```sh
FOUNDRY_ACCEPTANCE_FOUNDRY="<foundryvtt package>/bin/foundryvtt" \
FOUNDRY_ACCEPTANCE_DND5E="<foundry-system-dnd5e-6.1.0 package>" \
FOUNDRY_ACCEPTANCE_LICENSE="<a copy of the host's Config/license.json>" \
FOUNDRY_CHROMIUM="<chromium>/bin/chromium" \
FOUNDRY_ACCEPTANCE_REPORT_DIR="<evidence dir>" \
cargo test -p foundry-circle --all-features --lib -- --ignored --exact acceptance::live::c4_c5
```

The test won't start while production Foundry has an active world. It writes
`report.json` (verdict, differences, C5 observations), both actors, create
arguments, a step transcript and server logs.

### Rules content

The GM's "Sync rules content" button caches the active world's own compendium
packs per world in `builder_catalog`; nothing is bundled and Foundry stays
authoritative. From its GM page, the broker reads packs through the module
(`WorldOp::CatalogPacks`, `WorldOp::CatalogPage`). Sync requires a running,
adopted `dnd5e` world with the module installed; otherwise it reports
`world_not_ready`, `world_mismatch`, `not_dnd5e`, `module_missing`,
`module_inactive`, `module_outdated` or `foundry_unavailable`.

Sync stores the module's `uuidRedirects()` result per world in
`builder_redirects`, and every builder lookup applies those redirects. dnd5e
redirects inactive premium modules' pack prefixes to SRD packs (e.g. Player's
Handbook kit equipment resolves to SRD items). Modules predating
`uuidRedirects()` still sync without redirects. Without
`createCharacter(args)`, approval fails closed with `module_outdated`.

Install the module from this flake:

```nix
services.foundryvtt.declarativePackages.foundry-circle.package =
  inputs.foundry-circle.packages.${system}.foundry-circle-module;
```

First sync enables the module and reloads the broker's page. Players get it
on their next reload. Declare it with `update = "replace"` so a deployed new
build replaces `Data/modules/foundry-circle` at the next Foundry start, even
though the module's version stays the workspace version.

"Session zero" shows a toggle for each world Item pack, labelled by source
book. First sync enables packs with `rulesVersion` set to `modern`. Drafts
whose enabled sources include SRD 5.2 content show the SRD 5.2.1 attribution.

## Asset upload

The DM's native client converts assets locally with
[media-oxide](https://github.com/caniko/media-oxide) (mapped to Foundry's
`tokens`, `maps`, `tiles`, `artwork` and `audio` directories) and uploads them
to the broker. The server trusts no client input and revalidates every upload.

```
PUT /api/v1/assets/{kind}/{name}
Content-Type: application/octet-stream
Cookie: foundry_circle_session=<token>

<file bytes>
```

GM and admin uploads only. Set `kind` to `token`, `map`, `tile`, `artwork` or
`audio`. Send at most 100 MiB as exactly `application/octet-stream` (no
cross-origin forms). Both sides enforce media-oxide naming
(`[a-z0-9]+(-[a-z0-9]+)*`) and allowed extensions by kind, and the broker also
validates matching magic bytes on upload. SVG requires UTF-8, an `<svg>` root and no script, entity or JavaScript URL.

Asset validation errors return JSON `{"error":"<code>"}` (oversized bodies over
100 MiB may be rejected before the handler with a plain-text `413`). Existing
names aren't overwritten: `409` `{"error":"asset_exists"}`. Success returns the served Foundry path:
`201` `{"path":"<prefix>/<kind-directory>/<name>"}`.

Uploads land in `FOUNDRY_CIRCLE_ASSETS_DIR/<kind-directory>/<name>`. Foundry mounts
`FOUNDRY_CIRCLE_ASSETS_DIR` read-only at
`<Foundry data dir>/Data/<FOUNDRY_CIRCLE_ASSETS_PREFIX>`.
`services.foundry-circle.assets` sets both variables; without them uploads
return `503` `{"error":"assets_not_configured"}`.

### Native sign-in

Browser sessions carry rotating Rauthy refresh tokens; copying one for a native
client would break the browser's next refresh and revoke the subject. Native
clients run their own login instead:

1. `GET /api/auth/native?port=<1024..65535>&state=<base64url, 16..128>&challenge=<43 chars base64url(sha256(verifier))>`
   starts the ordinary Rauthy login in the system browser.
2. The callback creates a normal session (no browser cookie) and redirects
   with `303` to `http://127.0.0.1:<port>/callback?code=<code>&state=<state>`.
3. `POST /api/auth/native/token` takes JSON `{"code":"...","verifier":"..."}`
   (like every POST) and returns
   `{"token":"...","cookie":"foundry_circle_session","expires_at":"<rfc3339>"}`.
   Codes work once and expire in two minutes. A wrong verifier, unknown
   or replayed code, or revoked session returns `400`
   `{"error":"invalid_grant"}`.

The client then sends `Cookie: foundry_circle_session=<token>` on every request.

### Desktop uploader

`foundry-circle-desktop` reuses `foundry-circle-upload` without a separate
protocol. Sign in via browser, pick the asset kind and conversion options,
then drop files to upload one at a time.
`nix build .#foundry-circle-desktop` builds it on Linux (the window requires
webkitgtk) and macOS (WKWebView). As with the CLI, supply south-facing token
art and maps without baked-in grids.

### Release artifacts

The release workflow builds `packages.<system>.release-bundle` on each runner
below and attaches all archives to the same signed GitHub release:

| Archive                                                   | Built on                     | Contents                                                                                                                                                                 |
| --------------------------------------------------------- | ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `foundry-circle-<version>-x86_64-linux-nix-bundle.tar.gz` | `ubuntu-24.04`               | `foundry-circle`, `foundryvtt-fetch`, `foundryvtt-fetchd`, `foundryvtt-fetch-hook`, `foundry-circle-upload`, `foundry-circle-desktop`, self-contained through nix-bundle |
| `foundry-circle-<version>-x86_64-windows.zip`             | `ubuntu-24.04` (MinGW cross) | `foundry-circle-upload.exe`, `foundry-circle-desktop.exe`, `WebView2Loader.dll`                                                                                          |
| `foundry-circle-<version>-aarch64-darwin.tar.gz`          | `macos-15`                   | `foundry-circle-upload`, `foundry-circle-desktop`                                                                                                                        |

The Windows zip needs no MinGW runtime: `x86_64-pc-windows-gnu` links MinGW
startup objects statically. Windows 10/11 ships the WebView2 runtime. The
server and fetch tools are Linux-only and ship only in the Linux archive.

## Development

Use Rust 1.93 or later for the security-patched dependencies. Asset conversion
uses `media-oxide`, which requires Rust 1.93 or later.

```bash
cargo check --all-targets --all-features
cargo test --all-targets --all-features
```

The production service binds to `127.0.0.1:8032` by default. It neither accepts
Foundry passwords via CLI arguments nor stores credentials in the repository.

The repository also ships the standalone `foundryvtt-fetch` crate. It fetches
licensed releases outside Nix evaluation, records SHA-256/Nix-SRI provenance
and initially seeds mutable module/system directories from
`services.foundryvtt.declarativePackages`. `state = "absent"` resets the
initialization marker; worlds and package directories stay mutable and
Foundry-owned.

For declarative packages, `update = "replace"` overwrites the directory,
including local edits, when declared version or output changes. The default
`"seed"` preserves edits in both cases.

In `foundry-circle-upload`, `login` uses a loopback PKCE redirect in the system
browser. `push` converts images and audio with ffmpeg, then uploads each result to
`PUT /api/v1/assets/{kind}/{file_name}`. Both sides share `media-oxide`'s
conversion policy, including per-format defaults and normalized names. For
`whoami`, `logout`, `--dry-run`, south-facing token art and how the converter
handles existing map grids, see
[`crates/foundry-circle-upload/README.md`](crates/foundry-circle-upload/README.md).

## Boundaries

- Rauthy is the production OIDC issuer. Existing Kanidm identities reach Rauthy
  through federation managed by nix-provenance.
- PostgreSQL only; no SQLite.
- No arbitrary JavaScript/evaluate endpoints in production.
- Licensed Foundry archives must not be published to the shared Attic cache.

## License

Licensed under `EUPL-1.2`. See `LICENSE`.

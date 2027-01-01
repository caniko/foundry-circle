# Introduction

Foundry Circle is the control plane for a private Foundry VTT table. It sits in
front of Foundry and handles the parts that should not be left to a shared
admin key: Rauthy sign-in, the one-game-master session lease, browser handoff
into Foundry, player membership checks and the asset uploader.

Foundry stays the authority for world documents. PostgreSQL stores control-plane
state only: sessions, adopted worlds, user mappings, character drafts and audit
events.

## Addresses

- **Platform**: <https://vtt.tartanoglu.com> — landing page, Rauthy sign-in,
  operator console at `/api/console`, and the broker API under `/api`.
- **Play host**: <https://vtt.candee.baby> — the game itself, reached through
  the handoff at `/_circle/enter`. Foundry Setup opens through
  `/_circle/setup` for the current session holder.

## Roles

- **Admin** manages the table: sessions, revocations and operator controls. An
  admin can also join a running game as a game master.
- **Game master** starts the table session, opens Foundry Setup and launches the
  world. Only one game master can hold the session at a time.
- **Player** signs in, joins a running world and never types a Foundry password.

Accounts are invite-only. The next page explains how to sign in; the game
master and player pages cover each workflow.

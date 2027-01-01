# Signing in

Foundry Circle uses Rauthy for sign-in. Accounts are invite-only: an invitation
e-mail comes from `id.tartanoglu.com`, and its link expires after 3 days. An
unused invitation is re-sent later. Ask the person who runs the table for an
invite if you do not have one.

Open <https://vtt.tartanoglu.com/api/console> and sign in through Rauthy. The
console then shows the lobby and the actions available to your role. No
separate Foundry password is needed.

Roles follow Rauthy group membership:

- membership in `foundry-circle-users` grants access to the table;
- membership in `foundry-circle-gms` grants the game-master role;
- membership in `foundry-circle-admins` grants the admin role.

Membership changes are enforced by the broker and the play host without a
manual Foundry edit. Removing a user from the access group closes an open game
connection within about 15 seconds, and admins can revoke a user's sessions
from the console.

The uploader tools also sign in through Rauthy, in your system browser. See
[Uploading assets](./uploading-assets.md) for that flow.

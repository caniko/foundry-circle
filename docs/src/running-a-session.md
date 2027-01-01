# Running a session

The game master owns the table session. Foundry runs on one licence, so only
one game master can hold an open session at a time.

## Start a session

1. Sign in at <https://vtt.tartanoglu.com/api/console>.
2. Click **Start session**. If another game master already holds a session, the
   console reports `session_in_progress`; wait until that session ends.
3. Click **Open Foundry Setup** and use Foundry Setup at
   <https://vtt.candee.baby/_circle/setup> to create or launch your world. The
   broker opens Setup for you; there is no Foundry admin key to type.
4. When the world is running, players sign in at the platform address and join
   from the lobby. The broker maps each signed-in principal to a Foundry user,
   with the holder mapped as the game master and other players mapped as
   players.

The first time a world runs under Foundry Circle, the broker adopts it: it
creates or updates the broker-managed user mappings and rotates passwords on
unmapped legacy accounts. Players stay out until adoption finishes.

## Keeping the session open

The session ends automatically after 30 minutes without activity from the
holder. Keep a signed-in `/game` or `/setup` tab open on your computer while
you want to keep the session; authenticated requests from the game or Setup
count as activity. If the session closes by absence, the world stops and
Foundry restarts.

- **Return to Setup** stops the world but keeps your session lease, so you can
  change worlds or packages from Setup. Players lose access at once.
- **End session** stops the world, revokes play access and restarts Foundry to
  drop leftover admin and player sessions.

Admins can also end a session or force-stop a stuck one from the console.

## What Setup access means

While you hold the session, you have Foundry's own admin dashboard. You can
modify or delete worlds and install packages there. World backups and the
broker's pre-switch guard protect the table between sessions, but treat Setup
access with the same care as the table's admin key.

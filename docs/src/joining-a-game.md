# Joining a game

Players join through the platform; they never need a separate Foundry password.

1. Sign in at <https://vtt.tartanoglu.com/api/console> with your Rauthy
   account.
2. The lobby shows when a game session is running. Follow the join action to
   enter the game on <https://vtt.candee.baby>.
3. The broker creates or updates your Foundry user mapping and hands your
   browser into `/game` with a fresh Foundry session cookie.

You can join only while a game master has started a session and an adopted world
is running. If the lobby says no game is running, wait for the game master.
Foundry Setup is not reachable for players.

If the game master returns to Setup or ends the session, players lose access and
reconnect attempts are refused until a new session is running. Removing your
Rauthy membership from `foundry-circle-users` closes an open game connection
within about 15 seconds and blocks new access.

Logging out of the platform also ends your session on the play host.

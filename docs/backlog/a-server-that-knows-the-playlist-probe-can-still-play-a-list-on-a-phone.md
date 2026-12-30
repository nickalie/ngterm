---
worth: no
where: mobile/android/app/src/main/kotlin/com/nickalie/ngterm/android/page/Playlists.kt:21
added: 2026-12-30
---
# A server that knows the playlist probe can still play a list on a phone

On Android, the app asks the server of a forwarded page for a media file before the player does, and refuses an HLS
playlist. The probe and the player send two requests. A server can thus give the app a film and the player a list, or
send the request through another server on `https` and back. The parts of that list can be on another port of the phone,
and the requests for them can carry the cookie of the forward.

Not fixed: only a server that does this on purpose causes it. That server already gets the cookie with each request of
its page, and it is the only server that the cookie opens. No usual server does this. A full fix must give the web view
the same answer that the app read, with its ranges and its redirects.

Found in review round 2 of task #2179.

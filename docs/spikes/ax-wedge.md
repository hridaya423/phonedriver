# Spike: which half of a dropped request silences the iPhone's accessibility service

2026-11-30. The test iPhone (13 Pro Max, iOS 27.0.1), on a cable to the MacBook, no runner installed, no daemon running. Throwaway code: an example of `phonedriver-ios` that opened the accessibility service (`rax::Session`) over the CoreDevice tunnel, stopped and continued the Testbed with `xcrun devicectl device process signal`, and read one element's attributes by number. The code is deleted; this is its record. Decisions D265 and D274 rest on it.

## Question

After `press home`, a walk of the Testbed left one request unanswered, and then the service answered no app until the Testbed came back (D274). The daemon then gave the request up after 5 s and opened a new connection. Which part leaves the service silent: the unanswered request, or giving it up and dialling again?

## What ran

Each run: the Testbed in front, its pid checked (the code refused any other pid), SIGSTOP, a walk of it on an open session (its first request unanswered after 5 s), then one of two things, then SIGCONT.

| Run | After the unanswered request | While stopped | After SIGCONT |
|---|---|---|---|
| Request alone | asked which app is in front on the same connection | no answer in 5 s | the same connection answered in 2 s and read the Testbed whole (36 elements); a new connection read it too |
| Redial | dropped the connection and opened a new one | the new one did not answer its first request in 5 s | a new connection opened and read the Testbed in 2.3 s |

One run of each.

## Result

The service waits on the app the request is about, and answers no client while it waits, on the connection that asked or any other. It answers again as soon as the app runs. Giving the request up and dialling again neither causes the silence nor makes it last longer. A backgrounded app stays suspended, so after `press home` the wait lasted until the Testbed was in front again or ended.

## Also read: what the service gives for a switch

The same code asked the Testbed's Dark theme switch for every attribute number from 0 up (number 93 was not answered in 5 s, and the reading stopped there; the service answered the next session at once). Attribute 1 is a point, 329.5, 211.7, on the switch at the end of a row whose frame (attribute 21) is x 16 to 359; attribute 43 and 48 repeat the frame; 78 lists `Button`, `Toggle`. Settings' Airplane Mode gave a 343 by 56 row with attribute 1 at 313.5, 705. D276 uses attribute 1.

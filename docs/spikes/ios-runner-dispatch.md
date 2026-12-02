# iOS runner: when a gesture is done, and what may run beside it (2026-12-02)

iPhone 17 Simulator, iOS 26.5, Xcode 27, Mac mini M4, one sitting. A throwaway copy of the runner read the next frame without waiting for a reply, recorded the time of each `synthesizeEvent` call and completion, and could reply without waiting for the completion. Times are the host's clock, which the testbed's log shares.

## A tap, 60 ms path, 30 taps of the testbed's B3 and B4 (ms, p50 / p95)

| | reply at completion | reply at once |
|---|---|---|
| request to reply | 290 / 298 | 1.4 / 2.3 |
| call to finger down (testbed log) | 9 / 11 | 8 / 12 |
| call to finger up | 78 / 82 | 78 / 85 |
| call to completion | 283 / 289 | 284 / 289 |
| finger up to completion | 205 / 210 | 206 / 209 |

`synthesizeEvent` returns in 0.3 ms. The completion arrives off the main thread.

## Events given while one is in flight

20 taps sent with no wait for the completion before: 1 reached the testbed, and the completion of the other 19 reported failure. XCTest does not queue events, so the runner has to.

## A read during a 2 s drag

With the server reading ahead, a snapshot sent 510 ms into the drag answered in 55 ms with the runner still waiting for the drag's completion (the read ran inside that wait's run loop), and in 42 ms when the drag's reply had already gone. A luma screenshot took 133 and 102 ms. Finger up came 165 to 185 ms after the path's scheduled end.

## A luma screenshot at half size, 30 reads (ms, p50)

| | capture | to luma | base64 | request to reply |
|---|---|---|---|---|
| on the main thread | 63.5 | 13.9 | 0.2 | 78 |
| on a global queue | 109 | 15.9 | 0.2 | 126 |

`XCUIScreen.mainScreen.screenshot` works off the main thread and takes 46 ms longer there. During a 2 s drag, screenshots back to back on the main thread left no gap between the finger's moves wider than 45 ms (34 ms off it).

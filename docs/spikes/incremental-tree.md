# Incremental Android tree: probes (2026-12-02)

A throwaway `app_process` program that connected `UiAutomation` as the agent does, subscribed to every event type, and drove the testbed's `tree`, `treecompose` and `treeweb` screens on an API 37 emulator (win-pc).

## What announces a change

| Change | Tree changed | Accessibility events | Composed frame on a mirror |
|---|---|---|---|
| a text that grows (`Grow`) | yes | content-changed (text, then subtree) | yes |
| text set inside a view group that returns false from `requestSendAccessibilityEvent` and overrides `notifySubtreeAccessibilityStateChanged` | yes | none | yes, about 80 ms after `setText` |
| `setText` with `importantForAccessibility` set to `no` and back | yes | content-changed (subtree), from the toggle | yes |
| `setTranslationX` | yes | content-changed (subtree) | yes |
| Compose `Text` changed by a coroutine | yes | none | yes, about 100 ms |
| WebView DOM `textContent` changed by a timer | yes | none | yes, about 90 ms |
| a custom view's `contentDescription` read from a field, with no `invalidate` | yes | none | none |

A static screen composed 0 frames on the mirror in 5 s (14 once, right after the mirror was opened).

## Costs

- A walk of 44 nodes: p50 9 to 22 ms. `getWindows()` cached: 0.01 to 0.05 ms.
- `UiAutomation.getWindowContentFrameStats`: 1.1 to 1.5 ms a window at p50, and the newest frames' present times stay undefined until later frames arrive.
- A mirror at 67x151 into an `ImageReader` that closes each image: 45 to 50 frames over 3.6 s of scrolling, and the probe process read 0 to 2 % CPU in `top`. SurfaceFlinger's share was not compared with the mirror off.

## Not measured

Physical phones, Flutter, a `SurfaceView` game, and the mirror's battery cost.

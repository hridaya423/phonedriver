# Swell

The first screen gives developers a command to copy and an alternative prompt for their agent. Tap the dot above the i to send it into the wave. The halftone starts on the v, opens out across the e and r, and echoes the dots in the timing figure and footer. On phones the larger dots keep the spaces between them visible. Keep the letters still. The hero fills the first viewport. The wave thins into dots above and below its crest and carries the background of the speed section up into the hero. The speed figure stays sharp and still. A WebGL shader moves dotted trails behind the type and faster streaks of light across its face. Browsers without WebGL show the same measurement as text. Tap the number to pause or resume. Both tools share a time axis, with one tick per run and a bar for the median. The footer switch overrides the system theme and remembers the choice locally.

The speed comparison on four device types and the token cost of nine jobs share one dark background. On the emulator tab, the replay leads into the token comparison. The first three operations stay visible. See more opens the other operations and the methodology. A second curve of dots brings back the reader’s theme before the phone demo. The product examples share the header margins. Scrolling moves the wave and filmstrip slightly and brings each example into place. Keep native scrolling and show the settled layout for reduced motion. The Settings example then shows how the agent reads the screen. The printer feeds out the pizza order from the recording. Keep the approval prompt and buttons fixed below the paper. Approving or declining the tap stamps the paper without touching a device. Five recordings start on Screens, with Taps available for inspecting commands. The last recording shows where replay stops when a network changes.

Use recorded screens and timings. Keep controls usable by touch and keyboard, and skip animation when the reader prefers reduced motion. See the site README for the asset pipeline.

## Inside the site

The section headers use the wave’s dots to draw an open book, a balance scale, a fountain pen signing a page, two speech bubbles and a spiral-bound release log. The log shows the first three versions listed on Changelog. On Compare, the beam settles once while both pans hang level. The Benchmarks stopwatch sweeps to the median time for reading a 1,000-row list, with one tick per millisecond. The introduction includes the token saving across nine Android tasks. Its navigation stays below the main header as the reader scrolls.

Docs uses the same guide groups for filtering, the sidebar and the previous and next links. Give code examples a separate row for the language and copy button so even long commands stay readable. The orange dot in the section list follows the reader through guides, comparisons, posts, release notes and answers. Keep the original measurements with each post when the benchmark changes.

# Previous plan, archived

# The home page below the hero: one route

This file is the plan for everything under the hero. Decision D44 in `docs/decisions.md` is the short form. The hero itself (centred copy, the stage, the chauffeur drawn in characters) is decision D54.

## Brief

- Subject: phonedriver, a CLI and MCP server that lets an AI agent see and operate a phone.
- Audience: developers who already run Claude Code, Codex or Cursor.
- Job of the page: paste one prompt into your agent (set it up).
- Complaint this pass answers: the sections under the hero have no linkage and feel detached and cold; the nine-job list should be one accordion; the token ratio (6.9x then, 2.7x since the run of 5 December 2026) should come before "what the model sees".
- Viewed mostly in dark mode. Dark is designed first, light second, both checked.

## Concept card

```
Idea:        One route. The orange dotted line that carries your order to the phone in the hero
             keeps going. Every section is a stop on it, opened by the next thing you would say
             to your agent, typed along the line. The line lands on the thing that answers you.
Metaphor:    A drive with a chauffeur. You speak, the driver takes the route. It is in the name
             and in the mark (cap, gloves).
Signature:   The read. A real screenshot is scanned; above the scan line the picture becomes a
             dither of glyphs, each element sheds its dots across the gap, and they settle as
             the 14 lines the model is sent.
Emotion:     Somebody capable is handling this for you.
Motion verb: Travel like a signal: along a line, arrive, settle with a small spring. Nothing fades up.
Screenshot:  "Doesn't that eat my tokens?" arriving on a 2.7x the height of the viewport's third,
             with the two dot fields mid-fill.
```

Anchor: the hero already draws a route (`.hx-route`), a weave of glyph dots and a chauffeur. Nothing new is invented; the three are carried down the page.

Three concepts were weighed. (1) One route, chosen: it reuses the hero's own device, so the page reads as one piece. (2) A sticky phone that changes screen per chapter: strong, but every screen would have to be a real capture at phone aspect and only two exist. (3) 636 dots that re-form into every figure: a particle trope, and the dots only mean something in the token section.

## The argument, in order

| # | id | You say (on the route) | The page answers | Proof, and what the line lands on |
|---|----|------------------------|------------------|-----------------------------------|
| 0 | hero | Order me a large pepperoni pizza… | Your AI can use your phone. | the recorded run |
| 1 | `real-jobs` | Doesn't that eat my tokens? | 2.7x fewer tokens than mobile-mcp on nine real phone jobs. | the 2.7x; dot fields; the nine jobs in one accordion |
| 2 | `what-the-model-sees` | How is it that cheap? | It reads the screen as text. | the snapshot pane; the read |
| 3 | `speed` | And is it quick? | 204x faster than adb at reading the screen. | latency balls pane |
| 4 | `asking-before-it-pays` | Can it spend my money? | It asks you before it taps Pay. | the recorded approval prompt; the raised palm |
| 5 | `lanes` | Do I have to put my phone down? | One phone. A screen for each agent. | the lanes: five agents on one phone, each a video of its own screen, on one clock |
| 6 | `saved-runs` | Do I need the model every time? | A run that worked becomes a test. | the 0; one phone and one list in three recordings, the last stopped by the palm |
| 7 | `how-it-works` | What is it made of? | How it works. | agent, daemon, helper; what else is new |
| 8 | `limits`, `faq` | Anything I should know? | Limits and questions. | the list |
| 9 | `install` | Fine. Set it up. | Give your agent a phone. | the setup prompt pane |

Setup moves from second place to the end: the route starts with someone else's order and ends with yours. To keep the action one click away the whole way down, a dock (fixed bar) appears once the hero has left: where you are on the route, and "Copy the setup prompt".

## System (all from the hero)

- Ground: `--page`. No full-bleed bands between stops; figures are ink panes. The last stop is the one ink band.
- Type: JetBrains Mono 800 headings, mono labels, Inter Display prose. Display numerals up to 320px.
- Colour: ink, paper, one orange (`--or`) for signal only: the route, the spoken line, the winning number, lit dots.
- Shape: square corners. Dots are the only round thing.
- Route: 3px round dots at 7px pitch, mono 600 15px words knocked out of the line, arrowhead, a packet that falls the last stretch.
- Weave: the hero's ribbon of glyph points, one per stop, in the air above the stop. It unfurls as the line travels and twists with scroll.
- Chauffeur, drawn in characters (D55): it taps the winning row at the tokens and speed stops, raises a palm at the approval stop and holds a phone up at the last stop.
- Motion: `--out` for arrivals, `--spring` for settles, linear for travel. Every stop plays once, when its line lands.

## Engine

- `lib/frame.ts`: one `requestAnimationFrame` loop for everything below the hero.
- `lib/journey-engine.ts`: the driver. Per stop: route geometry from the DOM, progress from scroll (monotonic, eased), words typed along the path, the weave's `enter`, the landing (sets `data-landed`, removes `data-wait`, sets `data-enter`, fires `life` on the stop's `[data-life]` nodes). Also the dock state.
- `lib/weave.ts`: one fixed WebGL canvas for all stops.
- `lib/views-engine.ts`: the read (dither + shed) and the hover link.
- `lib/dots-engine.ts`, `type-engine.ts`: unchanged roles.
- `lib/race-engine.ts`: unchanged role, balls out and back.
- Figures sit on the page, not in a pane (decision D95): the pane is kept for text a terminal printed. A figure is recordings, the dotted orange route joining them, and a still field of glyphs (`lib/field.ts`, the weave's material in two dimensions).
- `lib/lanes-engine.ts`: five recordings on one clock, as a staircase rising from the phone's own screen, each fed by a route from one point on that screen; a route marches while its agent's call is in flight.
- `lib/replay-engine.ts`: the saved run as a route of numbered stops beside one phone, in three recordings; the last halts at the stop whose screen differs and brings the saved screen up beside it.
- `lib/trace-engine.ts`: one recorded tap traced from the agent's command through the daemon to the phone, and its real reply back.
- The approval stop is the held button cropped from the recording, the question as it was asked, and the palm.
- Without JavaScript or with reduced motion: every stop is its final state, the spoken line is plain text above the heading, no canvas.

## Stops, desktop

```
1  [route ................................. ↘ ]        4  h2 lede            [pane: approval ]
   h2 lede                          2.7x              facts                [   + raised palm]
   field ●●●●●●●                                   5  h2 lede      (drop)
   field ●●●●●●●●●●●●                                 [ your screen      ][ hidden screen ]
   field ●●●●●●●●●●●●●●●●●●●●●●●●●●●●●●●●          6  h2   | agent ··· daemon ··· helper
   ▸ The nine jobs, one by one                        lede | works with | fourteen tools
2  h2 lede                    (drop)               7  h2   | limits, then questions (details)
   [shot]  ···shed···  [pane 14 lines]             8  ink band: h2 + links | [setup pane] + mark
           [pane: one screen later]
3  h2 lede                    (drop)
   [ink pane: 2x2 latency balls           ]
   on a real phone: 32x  61x
```

Phone: one column; the line runs across above the heading, hugs the right edge and lands on the figure's top right.

## Inner pages

Each inner page opens as one stop of the same route, through `components/PageTop.tsx`: the spoken line types itself on load (`data-intro`, a timer in place of scroll) and lands on the page's figure or on the first row of its list.

```
[route "Show me how to set it up." ............................. ↘ ]
crumbs
h1                                                               |
lede                                                             v
┊ Start ─────────────────────────────────────────────────────────
● Install            Set up phonedriver by pasting ...   start here
● Claude Code        Add phonedriver to Claude Code ...
```

| page | line | lands on |
|---|---|---|
| docs | Show me how to set it up. | the Install row, tagged "start here" |
| compare | Why not one of the others? | the first row and its number (204x) |
| blog | What did you learn building it? | the first post and its number |
| benchmarks | Prove it. | 2.7x in orange, beside the heading |
| 404 | Open this page. | the open palm |

The docs, compare and blog lists sit inside the stop on a rail (`.rail`): a dotted orange line down the left, one round stop per row, the stop fills on hover and focus. Compare and blog rows end in that page's one number (`.row-fig`), computed from the benchmark data.

Pages change with a view transition (`ViewTransition` in `app/layout.tsx`, class `vt-page`): old page fades in 0.14 s, new page is uncovered from the top, one viewport in 0.5 s on `--out`. Below 760px the header has a Menu button that opens a sheet (Popover API).

## Checklist

- [x] frame hub, journey engine, weave
- [x] page.tsx in the new order, Route markup, dock
- [x] home.css for the stops, dark first
- [x] the read
- [x] nine jobs in one accordion
- [x] palm, final stop
- [x] 390 / 768 / 1440, light and dark, reduced motion, no JS
- [x] build, check, outside critic (7.1), fix list
- [x] inner page tops, phone menu, page transition
- [x] second outside critic (7.65), fix list
- [x] third outside critic (7.65), fix list
- [x] fourth outside critic (7.8). Stopped here: what is left under 8 is the hero, which is not to be changed, and pictures the inner pages do not have.
- [x] remove one accessory: the pointing glove on inner-page rows

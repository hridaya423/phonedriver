# phonedriver brand

The identity is decisions D38, D39 and D40: an invisible chauffeur, drawn lettering, and a halftone display treatment. The README charts use it too (D1185).

## The idea: the invisible chauffeur

phonedriver drives a phone for an agent you cannot see. The mark is that driver: a peaked cap floating over a phone, and a white glove that taps it. Nobody is in between. The glove is drawn as the pointing-hand cursor wearing a chauffeur's glove, because the hand cursor is how a screen already draws "something is using this".

## The chauffeur

Its source is `site/lib/chauffeur.ts`; nothing else draws it.

- **Cap**: a peaked cap seen from the front, tilted 7° anticlockwise: a winged crown, a band in the accent, a chin strap with two buttons, a visor with one shine line, and a phone-shaped badge.
- **Phone**: a plain squircle slab with an island pill. No face, no eyes. In the full cut it shows one switch, turned on.
- **Pointing glove**: the hand cursor's outline (index up, three curled fingers, thumb out) with a driving glove's details: a knuckle hole per finger, a keyhole opening on the back, a strap with a snap, a flared cuff. White with an ink keyline 15% of a finger wide; the strap is orange. The holes, the keyhole and the cuff's opening are ink, because the glove is empty.
- **Open palm** (site hero only): the same glove turned over, fingers straight, thumb on the other side, two palm creases in place of the knuckle holes and keyhole. It means "held, waiting for the human" and appears only while an approval question is open.
- **Holding fingers** (site hero only): four white fingertips wrapped over the phone's edge from behind, each with a fingertip seam.
- Three cuts, chosen by size. **Full** (96 px and up): cap, phone, switch, pointing glove. **Text** (48 to 95 px): cap with its details and phone. **Micro** (under 48 px): cap without strap, shine or buttons, and phone.
- Icon: the figure in ink on an orange tile (corner 22.5%) with a paper band; the phone rises from the tile's bottom edge and the glove reaches in from the corner. Used for the favicon (micro), app icons and avatars (full).
- Lockup: the icon tile, then the wordmark. The tile is 160 units on the lettering's 180-unit line. The bare cap-over-phone figure is never set next to the wordmark: at that size it reads as a letter `i`.
- On dark, without a tile: cap and phone in paper, the visor dark with a paper rim.

On the site the hero's phone is the same figure at full size, and its screen is a recording of a real run (D42). The chauffeur holds the phone up from behind the way a driver holds a name board at arrivals: the cap floats above it and gloved fingers wrap both edges. While it waits it drums its fingers. When the run starts the cap dips each time the agent reads the screen, and one hand lets go and comes round to tap where the log says a tap landed. At the payment the tap is held: the hand pulls back and opens into a raised palm and the cap straightens until the recorded answer arrives. The human in the recording declines, so the hand goes back to holding the phone. Hovering the header lockup tips its cap.

Do not: give the phone a face or eyes; draw a body, head or arms; colour the gloves anything but white; drop the keyline; tilt the cap the other way; use the full cut under 96 px.

## Lettering

`phonedriver` is drawn, not typeset. Its source is `site/lib/brand.ts`.

- Units: x-height 100, ascender 140, descender 40, stems 24, horizontal strokes 19, bowl width 80, letter gap 13.
- Bowls are squircle-cornered rectangles (corner 38, counter corner 13, curve tension 0.7), the shape of a phone screen. The chauffeur's shapes use the same squircle.
- `p` and `d` are the same glyph turned 180°. The `i` has a round tittle.
- Lowercase only. Never set the name in a font to stand in for the lettering; in prose write `phonedriver` in code font.

## Display treatment

For the README banner, social images and the site footer, the wordmark is drawn as a halftone: dots grow left to right (radius ramp over the first 62% of the width) and the solid letters fade in from 50% to 76%. Dots in roughly the first third are orange, mixed into ink with a 4x4 Bayer dither, and are clipped to the letter shapes. It says what the product does, read a screen's pixels as text. It plays once (banner on load, footer when it scrolls into view) and never under reduced motion. Do not use it under about 240 px wide.

## Colour

Ink `#0b0b0c`, paper `#f3f2ed`, orange `#ff5b14`. The site's other tokens are in `site/app/globals.css`.

## Files

`cd site && node scripts/brand.ts` writes all of these but the last two rows. `cd site && npm run charts` writes the charts.

| File | Use |
|---|---|
| `design/logo/chauffeur.svg`, `chauffeur-dark.svg` | The full figure without a tile, on light or dark |
| `design/logo/icon.svg`, `png/icon-180.png`, `-512` | Icon tile, full cut |
| `design/logo/png/icon-16.png`, `-32` | Icon tile, micro cut |
| `design/logo/lockup.svg`, `lockup-dark.svg` | Icon tile and wordmark |
| `design/logo/display.svg`, `display-dark.svg` | Halftone wordmark, static |
| `site/public/favicon.svg` | Site favicon, micro cut |
| `.github/assets/banner-light.svg`, `banner-dark.svg` | README banner, 1280 by 400, animated once, icon beside the tagline |
| `.github/assets/social-preview.png`, `site/public/assets/og-home.png` | GitHub social preview (1280 by 640) and the home page's share image (1200 by 630) |
| `.github/assets/demo.gif` | README demo: a real Claude Code run, recorded by `design/build/demo_record.py`, composited by `design/build/demo_compose.py` |
| `.github/assets/hero-*.svg`, `speed-*.svg`, `jobs-*.svg`, `tokens-*.svg` | Charts, light and dark, 1280 wide, drawn by `site/scripts/charts.ts` from `docs/bench/speed.json`, `jobs.json` and `tokens.json` |

## Charts

`site/scripts/charts.ts` draws them, and nothing else does. They are the figures of the site's benchmarks page (`site/app/benchmarks/page.tsx`, `site/app/charts.css`) set for a README, where GitHub shows a 1280-wide image at about 830 px.

- **Ground.** Paper in light, ink in dark, filled edge to edge, so a chart reads on whatever page colour is around it. Square corners, no frame.
- **Colour.** phonedriver's bar is orange. Every other tool's bar is the site's `--them` grey (`#8f8a7c` light, `#6b675e` dark), and the row's name says which tool it is. The one orange number is the headline's. A run count below its total is the site's `--fail` red. Nothing else is coloured.
- **Type.** JetBrains Mono only, embedded in the file as the banner embeds it, with a system monospace stack behind it. Headline 64 px at weight 800 with -0.055em tracking; a row's title 26 to 28 px at 700; names and values 20 to 22 px, phonedriver's at 700 or 800; notes 17 px, which is 11 px on GitHub and the smallest size allowed.
- **Marks.** A bar starts at the left edge of its column and is never shorter than 3 px. A 2 px tick marks p95. Rows are divided by 1 px rules. No axis, grid or legend: each bar carries its name before it and its value after it.
- **Scale.** Bars are to scale within one operation in the speed charts and on one scale in the token charts. The chart says which in its own text.
- **Numbers.** Every figure comes from the data files through `site/lib/bench.ts`. The headline `Up to N×` is the largest `headline_adb`, rounded down. A row's gain is its p50 ratio.
- **Words.** Each file's `aria-label` states its numbers. The README `alt` text repeats it.

Do not: use yellow or any Sodium token; add a gradient, shadow, rounded bar, grid or legend box; colour a second number orange; set the name `phonedriver` larger than a row label (above that size it is the drawn lettering).

`design/build/` now holds only the demo recorder and compositor. `sodium.py` and `fonts/` stay because `demo_term.py` and `demo_compose.py` import them.

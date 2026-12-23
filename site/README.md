# phonedriver.dev

Next.js 16 (App Router), exported as static files.

```sh
pnpm install
pnpm dev      # http://localhost:3000
pnpm build    # writes site/out
pnpm check    # links, anchors, JSON-LD and page basics in site/out
pnpm brand    # favicon, design/logo, README banners, social images
pnpm charts   # README and docs/bench charts, from docs/bench/*.json
node scripts/figures.mjs   # the home page's real captures (needs macOS `sips`)
```

- Pages are in `app/`. Docs, blog posts and comparisons are Markdown in `content/`, rendered by `lib/md.ts`. Their order lives in `lib/content.ts`.
- The home page lives in `app/page.tsx` and `app/home.css`. `Hero.tsx` draws the wordmark from `lib/brand.ts`. `Swell.tsx` animates the dots and switches between the command and agent prompt. Inner pages use `PageTop.tsx` and share `app/daylight.css` with the home page.
- `components/Showcase.tsx` pairs the Settings capture with its text, runs the checkout demo and shows the replay. `components/Lanes.tsx` synchronizes five recordings. `lib/home-bench.ts` reads the benchmark tables and checks the emulator medians against the raw samples.
- The receipt simulates both checkout decisions locally. The video shows the recorded order. The header reads the GitHub star count from `lib/stars.json`. Each build runs `scripts/stars.ts` to refresh it and keeps the last count if GitHub is unavailable.
- `scripts/figures.mjs` writes `lib/screen.json` and the JPEGs in `public/assets/` from the repository's own captures: the Settings fixture and its snapshot in `crates/core`, and the demo poster. `scripts/lanes.mjs` writes `lib/lanes.json` and `public/assets/lanes/` from the two-agent recording in `docs/bench/data/lanes-2026-11-18/`, and `scripts/replay.mjs` writes `lib/replay.json` and `public/assets/replay/` from the saved run in `docs/bench/data/replay-2026-11-18/`.
- Benchmark numbers come from `../docs/bench/*.json` at build time. `/benchmarks/data/*` serves the raw files.
- `PHONEDRIVER_SITE_URL` sets the canonical domain (default `https://phonedriver.dev`).

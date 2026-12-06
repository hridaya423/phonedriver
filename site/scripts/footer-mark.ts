import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { displaySvg, METRICS, ORANGE, WIDTH } from "../lib/brand.ts";

const out = join(import.meta.dirname, "../public/assets/footer-mark.svg");
const view = `0 ${METRICS.top} ${WIDTH} ${METRICS.height}`;
const svg = displaySvg({ ink: "currentColor", accent: ORANGE, pitch: 12, animate: "vars", id: "fm" });
mkdirSync(join(out, ".."), { recursive: true });
writeFileSync(out, `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${view}">${svg}</svg>\n`);

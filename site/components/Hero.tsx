import { halftone, TITTLE, WIDTH, wordPath } from "@/lib/brand";
import { BOOT } from "@/lib/site";
import { START } from "@/lib/data";
import { Swell, Setup } from "./Swell";

function print(pitch: number) {
  let v = "",
    er = "";
  for (const { x, y, r } of halftone(pitch, (u) => {
    const t = Math.min(1, Math.max(0, (u * WIDTH - 670) / 244));
    return 0.72 + 0.78 * (1 - t) ** 2.25;
  })) {
    if (x < 665 || r < pitch * 0.24) continue;
    const a = Math.round(r * 100) / 100;
    const arc = `a${a} ${a} 0 1 0`;
    const dot = `M${x} ${(y - a).toFixed(2)}${arc} 0 ${2 * a}${arc} 0 -${2 * a}Z`;
    if (x < 750) v += dot;
    else er += dot;
  }

  return (
    <>
      <path d={v} clipPath="url(#v)" />
      <path d={er} />
    </>
  );
}
const desktop = print(4);
const mobile = print(7);

export function Hero() {
  const letters = wordPath(false);
  return (
    <section className="swell" aria-label="phonedriver">
      <h1>
        <span className="vh">phonedriver</span>
        <svg viewBox="0 -140 914 180" aria-hidden="true">
          <defs>
            <clipPath id="v">
              <path d={letters} clipRule="evenodd" />
            </clipPath>
            <clipPath id="solid">
              <rect x="0" y="-140" width="665" height="180" />
            </clipPath>
          </defs>
          <path d={letters} fill="currentColor" fillRule="evenodd" clipPath="url(#solid)" />
          <g className="print" fill="currentColor">
            <g>{desktop}</g>
            <g>{mobile}</g>
          </g>
          <circle className="tittle" cx={TITTLE.x} cy={TITTLE.y} r={TITTLE.r} fill="var(--swell)" />
        </svg>
      </h1>
      <p>Give your AI agent control of Android and iOS.</p>
      <Setup command={START} prompt={BOOT} />
      <Swell />
    </section>
  );
}

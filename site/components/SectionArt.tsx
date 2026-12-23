import type { ReactNode } from "react";

function Print({ children, name }: { children: ReactNode; name: string }) {
  return (
    <svg
      className={`section-signal ${name}`}
      viewBox="0 0 520 280"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="3"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      {children}
    </svg>
  );
}

function Shade({ shape, id, y, rows }: { shape: string; id: string; y: number; rows: number }) {
  return (
    <>
      <clipPath id={id}>
        <path d={shape} />
      </clipPath>
      <g className="print-shade" clipPath={`url(#${id})`} strokeDasharray=".01 5">
        {Array.from({ length: rows }, (_, i) => (
          <path key={i} d={`M${i % 2 ? 2.5 : 0} ${y + i * 4.5}h520`} strokeWidth={(0.55 + 3.45 * (i / rows) ** 1.5).toFixed(2)} />
        ))}
      </g>
    </>
  );
}

const sheet = "M106 38 L349 20 L303 226 L49 247Z";

export function Writing() {
  return (
    <Print name="writing">
      <g fill="var(--page)">
        <path d="M90 66 L343 47 L316 262 L45 259Z" fill="currentColor" />
        <path d="M99 58 L355 33 L310 252 L33 254Z" />
        <path d={sheet} />
      </g>
      <Shade id="paper-tone" shape={sheet} y={164} rows={20} />
      <g transform="matrix(1 -.077 -.255 1 126 64)">
        <path d="M2 2H111" strokeWidth="12" strokeLinecap="square" />
        <path d="M0 28H193 M0 41H155 M0 66H190 M0 79H188 M0 92H132" strokeWidth="3.6" />
      </g>
      <path d="M85 213 C95 206 141 157 126 180 S106 222 138 195 S128 218 161 198 S155 211 184 199" strokeWidth="4" />
      <path className="ink" pathLength="1" d="M184 199 Q204 191 228 198" strokeWidth="4" />
      <g className="pen">
        <g transform="translate(228 198) rotate(-35)">
          <path
            d="M0 0 Q32 -7 56 -29 L101 -20 V20 L56 29 Q32 7 0 0Z"
            fill="currentColor"
            stroke="var(--page)"
            strokeWidth="6"
            paintOrder="stroke"
          />
          <path d="M7 0H46 M60 -20 L85 -14 M60 20 L85 14" stroke="var(--page)" strokeWidth="3" />
          <circle r="2.4" fill="currentColor" stroke="none" />
          <circle cx="48" r="6" fill="var(--page)" stroke="none" />
          <path d="M82 -23 Q193 -35 282 -22 Q300 -19 300 0 T282 22 Q193 35 82 23Z" fill="var(--page)" strokeWidth="4" />
          <path d="M86 6 Q190 9 299 0 Q300 19 282 22 Q193 35 86 23Z" fill="currentColor" />
          {Array.from({ length: 6 }, (_, i) => (
            <path key={i} d={`M95 ${5 - i * 4.6} H291`} strokeDasharray=".01 4.75" strokeWidth={4.4 - i * 0.65} />
          ))}
          <g fill="var(--page)">
            <rect x="82" y="-27" width="10" height="54" rx="4" />
            <rect x="134" y="-29" width="7" height="58" rx="3" />
            <rect x="147" y="-30" width="12" height="60" rx="4" />
            <rect x="271" y="-26" width="8" height="52" rx="3" />
            <path d="M274 -26 Q265 -38 246 -37 L185 -33 Q174 -32 177 -26 L186 -25 L251 -29 L267 -22Z" />
          </g>
        </g>
      </g>
    </Print>
  );
}

const question =
  "M169 18 C88 18 29 55 29 113 C29 150 55 175 95 191 Q93 216 66 237 Q115 234 147 205 C240 216 310 175 310 113 C310 55 245 18 169 18Z";
const answer =
  "M366 95 C294 95 242 123 242 169 C242 215 296 244 373 241 Q405 266 447 265 Q427 248 423 231 C464 219 491 196 491 167 C491 120 437 95 366 95Z";

export function Conversation() {
  return (
    <Print name="conversation">
      <path d={question} fill="currentColor" transform="translate(0 8)" strokeWidth="4" />
      <path d="M66 237v8l17 -9z" fill="currentColor" />
      <path d={question} fill="var(--page)" strokeWidth="4" />
      <Shade shape={question} id="question-tone" y={99} rows={34} />
      <path d="M129 88 C132 47 206 45 206 86 C206 113 166 109 166 137" strokeWidth="19" />
      <circle cx="166" cy="164" r="11" stroke="var(--page)" fill="currentColor" />
      <g className="reply">
        <path d={answer} stroke="var(--page)" fill="var(--page)" strokeWidth="19" />
        <path d={answer} fill="currentColor" transform="translate(0 7)" />
        <path d="M447 265v7l-18 -8z" fill="currentColor" />
        <path d={answer} fill="var(--page)" strokeWidth="4" />
        <Shade shape={answer} id="answer-tone" y={180} rows={20} />
        {[322, 367, 412].map((cx) => (
          <circle key={cx} cx={cx} cy="165" r="12" fill="currentColor" />
        ))}
      </g>
    </Print>
  );
}

const pad = "M99 47 Q99 37 110 37 H411 Q422 37 422 47 L397 229 Q396 239 384 239 H85 Q73 239 74 229Z";

export function ReleaseLog({ versions }: { versions: string[] }) {
  return (
    <Print name="release-log">
      <path d="M419 41 L479 246 Q480 256 466 256 H371Z" fill="var(--page)" strokeWidth="4" />
      <path d="M422 84L465 244H397Z" fill="currentColor" />
      <path d="M80 258H466" strokeWidth="5" />
      {[18, 12, 6, 0].map((d) => (
        <path key={d} d={pad} transform={`translate(${-d * 0.7} ${d})`} fill="var(--page)" />
      ))}
      <Shade id="release-tone" shape={pad} y={216} rows={6} />
      <path d="M99 47 Q99 37 110 37 H411 Q422 37 422 47 L418 78 H95Z" fill="currentColor" />
      {Array.from({ length: 8 }, (_, i) => (
        <g key={i} transform={`translate(${131 + 37 * i} 0)`}>
          <circle cy="55" r="9" fill="var(--page)" />
          <path d="M1 55 V28 C1 8 22 8 22 37" stroke="var(--page)" strokeWidth="11" />
          <path d="M1 55 V28 C1 8 22 8 22 37" strokeWidth="6" />
        </g>
      ))}
      <g className="release-timeline" transform="matrix(1 0 -.13 1 134 115)">
        <path className="release-line" d="M0 0 V88" pathLength="1" strokeWidth="4" />
        {versions.map((v, i) => (
          <g key={v} transform={`translate(0 ${i * 44})`} className="release-entry">
            <circle r="9" fill={i === 0 ? "currentColor" : "var(--page)"} strokeWidth="4" />
            <text x="29" y="11" fill="currentColor" stroke="none" fontFamily="var(--jb)" fontWeight="700" fontSize="31" letterSpacing="-1">
              v{v}
            </text>
            <path d={`M165 0h${[89, 62, 76][i]}`} strokeWidth="5" />
          </g>
        ))}
      </g>
    </Print>
  );
}

export function Stopwatch({ milliseconds }: { milliseconds: number }) {
  return (
    <Print name="stopwatch">
      <defs>
        <linearGradient id="watch-trail" gradientUnits="userSpaceOnUse" x1="15" x2="260" y1="0" y2="0">
          <stop stopColor="currentColor" stopOpacity="0" />
          <stop offset="1" stopColor="currentColor" />
        </linearGradient>
      </defs>
      <g className="watch-streaks">
        <g stroke="url(#watch-trail)" strokeDasharray=".01 6.5">
          {Array.from({ length: 33 }, (_, i) => {
            const y = (i - 16) * 6;
            const x = Math.round(22 + (y * y) / 84 + ((i * 37) % 76));
            return <path key={i} d={`M${x} ${154 + y}H338`} strokeWidth={5 - Math.abs(y) / 35} />;
          })}
        </g>
        <path d="M151 76H325 M62 118H285 M108 154H246 M39 190H268 M127 232H305" strokeWidth="5" />
      </g>
      <g transform="translate(343 154)" fill="var(--page)">
        {[-33, 67].map((angle) => (
          <g key={angle} transform={`rotate(${angle})`}>
            <rect x="-10" y="-129" width="20" height="24" />
            <rect x="-18" y="-136" width="36" height="13" rx="4" fill="currentColor" />
          </g>
        ))}
        <g transform="rotate(17)">
          <rect x="-13" y="-138" width="26" height="34" />
          <g className="watch-crown">
            <rect x="-26" y="-149" width="52" height="23" rx="5" fill="currentColor" />
            <path d="M-18 -143v11m6 0v-11m6 0v11m6 0v-11m6 0v11m6 0v-11m6 0v11" stroke="var(--page)" />
          </g>
          <rect x="-21" y="-118" width="42" height="15" rx="5" fill="currentColor" />
        </g>
        <circle cx="-7" cy="5" r="111" fill="currentColor" strokeWidth="5" />
        <circle r="111" strokeWidth="4" />
        <circle r="104" strokeWidth="5" />
        <circle r="98" strokeDasharray=".01 4" strokeWidth="1.8" />
        {Array.from({ length: 60 }, (_, i) => (
          <path
            key={i}
            className={i % 5 ? "watch-minor" : undefined}
            transform={`rotate(${i * 6})`}
            d={i % 5 ? "M0 -91v5" : "M0 -91v13"}
            strokeWidth={i % 5 ? 2.5 : 5}
          />
        ))}
        <g fill="currentColor" stroke="none" textAnchor="middle" fontFamily="var(--jb)" fontWeight="700">
          <g className="watch-labels" fontSize="17">
            <text y="-55">0</text>
            <text x="61" y="6">
              15
            </text>
            <text x="-61" y="6">
              45
            </text>
          </g>
          <text className="watch-time" y="54" fontSize="25" letterSpacing="-1">
            {milliseconds.toFixed(1)}
            <tspan fontSize=".72em"> ms</tspan>
          </text>
        </g>
        <g className="watch-hand" style={{ transform: `rotate(${milliseconds * 6}deg)` }} fill="currentColor">
          <path d="M0 -84 L4 0 L-4 0Z M0 0V24" strokeWidth="4" />
          <circle cy="24" r="5" />
          <circle r="11" stroke="var(--page)" />
          <circle r="4" fill="var(--page)" stroke="none" />
        </g>
      </g>
    </Print>
  );
}

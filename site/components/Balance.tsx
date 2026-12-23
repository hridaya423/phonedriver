function Pan({ x }: { x: number }) {
  return (
    <g transform={`translate(${x} 57)`}>
      <g className="balance-pan">
        <path d="M0 3V104" strokeWidth="2.4" strokeDasharray="1 4" />
        <ellipse cy="118" rx="81" ry="15" fill="var(--page)" strokeWidth="2.5" />
        {Array.from({ length: 3 }, (_, i) => (
          <ellipse key={i} cy="119" rx={71 - i * 10} ry={11 - i * 3.5} strokeDasharray=".01 4.6" strokeWidth={2.4 - 0.7 * i} />
        ))}
        <path d="M-81 118 C-68 179 68 179 81 118 C77 138 -77 138 -81 118Z" fill="var(--page)" strokeWidth="2.5" />
        <g className="balance-tone">
          {Array.from({ length: 7 }, (_, i) => {
            const r = 76 - i * i * 0.95;
            const y = 135 + 4.1 * i;
            return (
              <path
                key={i}
                d={`M${-r} ${y - 10 + i} Q0 ${y + 10 - i} ${r} ${y - 10 + i}`}
                strokeDasharray=".01 4.8"
                strokeWidth={1.2 + i * 0.48}
              />
            );
          })}
        </g>
        <path d="M-73 125 L0 6 L73 125" className="balance-chain" strokeWidth="1.7" />
        <path d="M-73 125 L0 6 L73 125" strokeWidth="4.4" strokeDasharray=".01 6" />
        {[-73, 73].map((cx) => (
          <circle key={cx} cx={cx} cy="125" r="3.3" fill="var(--page)" strokeWidth="2" />
        ))}
        <circle r="6" fill="var(--page)" strokeWidth="3" />
      </g>
    </g>
  );
}

function Stand() {
  return (
    <>
      <path d="M250 62 L245 212 Q244 226 218 234 H302 Q276 226 275 212 L270 62Z" fill="var(--page)" strokeWidth="3" />
      <path d="M255 60 L251 210 Q251 222 239 229 M267 60 L269 210 Q269 222 281 229" strokeWidth="3" />
      <path d="M263 118 L265 201" strokeWidth="3" strokeDasharray=".01 4.7" />
      <path d="M241 212 H279 M242 205 H278" strokeWidth="4" />
      <path d="M186 255 V248 Q185 234 260 234 Q335 234 334 248 V255 Q334 266 260 266 Q186 266 186 255Z" fill="currentColor" />
      <ellipse cx="260" cy="247" rx="73" ry="10" strokeWidth="2.5" fill="var(--page)" />
      <path d="M205 245 V240 Q205 229 260 229 Q315 229 315 240 V245 Q315 252 260 252 Q205 252 205 245Z" fill="var(--page)" strokeWidth="2.5" />
      <path d="M207 240 Q260 253 313 240" strokeDasharray=".01 4.2" strokeWidth="3.3" />
      <path d="M225 235 Q260 242 295 235" strokeWidth="2" />
      <path d="M216 95 A67 67 0 0 0 304 95 L293 83 A50 50 0 0 1 227 83Z" fill="var(--page)" strokeWidth="2.2" />
      {Array.from({ length: 17 }, (_, i) => (
        <path
          key={i}
          transform={`rotate(${(i - 8) * 5} 260 45)`}
          d={i % 4 === 0 ? "M260 99V109" : "M260 103V109"}
          strokeWidth={i % 4 === 0 ? 3 : 1.6}
        />
      ))}
    </>
  );
}

export function Balance() {
  return (
    <svg
      className="section-signal balance"
      viewBox="0 0 520 280"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeLinejoin="round"
      strokeLinecap="round"
    >
      <Stand />
      <path d="M260 36V18" strokeWidth="6" />
      <circle cx="260" cy="13" r="6" fill="currentColor" />
      <g className="balance-beam">
        <path d="M260 103 L253 56 H267Z" fill="currentColor" stroke="var(--page)" strokeWidth="2" paintOrder="stroke" />
        {[false, true].map((right) => (
          <g key={String(right)} transform={right ? "translate(520 0) scale(-1 1)" : undefined}>
            <path d="M260 26 C218 26 199 49 157 49 Q119 49 97 46 V59 H162 C204 59 229 50 260 60Z" fill="currentColor" strokeWidth="2" />
            <path d="M118 53 C185 58 208 42 242 40" stroke="var(--page)" strokeWidth="2.6" />
            <circle cx="96" cy="55" r="11" fill="currentColor" />
          </g>
        ))}
        <Pan x={96} />
        <Pan x={424} />
      </g>
      <circle cx="260" cy="45" r="21" fill="var(--page)" strokeWidth="4" />
      <circle cx="260" cy="45" r="14" strokeWidth="2" />
      <circle cx="260" cy="45" r="7" fill="currentColor" />
    </svg>
  );
}

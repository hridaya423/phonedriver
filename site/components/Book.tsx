function Leaf({ right }: { right: boolean }) {
  const tilt = right ? 13 : 0;
  const paper = (row: number) =>
    `M260 ${80 + row * 4.5} C${214 - row * 0.3} ${16 + row * 4.2 - tilt} ${158 - row * 1.1} ${11 + row * 4.2 - tilt} ${92 - row * 1.2 + tilt} ${29 + row * 4 - tilt}`;
  const lines = right
    ? [
        [6, 64],
        [9, 64],
        [12, 64],
        [15, 34],
        [21, 64],
        [24, 51],
      ]
    : [
        [13, 64],
        [16, 64],
        [19, 64],
        [22, 42],
      ];
  return (
    <g transform={right ? "translate(520 0) scale(-1 1)" : undefined}>
      <path d="M260 246 Q250 248 241 237 C173 203 100 211 9 213 L58 73 Q154 38 260 107Z" fill="currentColor" strokeWidth="4" />
      <g className="book-stack" fill="var(--page)" strokeWidth="1.65">
        {Array.from({ length: 7 }, (_, i) => (
          <path
            key={i}
            d={`M260 ${239 - i * 3} C198 ${194 - i * 6} 110 ${200 - i * 8} ${16 + i * 5} ${205 - i * 6.8} L${65 + i * 3} ${73 - i * 6} Q155 17 260 93Z`}
          />
        ))}
      </g>
      {right && (
        <path d="M160 138 Q124 156 120 249 L101 232 L81 244 Q85 171 122 135Z" fill="currentColor" stroke="var(--page)" strokeWidth="3" />
      )}
      <path d="M260 218 C201 149 125 144 51 157 L90 34 C169 10 227 31 260 80Z" fill="var(--page)" strokeWidth="1.8" />
      <path d={paper(0) + ` L${56 + tilt} ${149 - tilt} C125 ${137 - tilt} 205 ${142 - tilt} 260 215Z`} fill="var(--page)" strokeWidth="2" />
      <g className="book-tone" strokeLinecap="round">
        {Array.from({ length: 29 }, (_, i) => (
          <path key={i} d={paper(i + 1)} pathLength={100} strokeDasharray=".01 2.43" strokeWidth={(0.62 + i * 0.086).toFixed(2)} />
        ))}
      </g>
      {!right && <path d="M119 42l9 8 -14 12 M135 60l18 1" strokeWidth="4.2" strokeLinecap="square" />}
      {lines.map(([row, length]) => (
        <path
          key={row}
          d={paper(row)}
          pathLength={100}
          strokeDasharray={`0 ${right ? 18 : 82 - length} ${length} 100`}
          className="book-print"
          strokeWidth={2.35}
        />
      ))}
    </g>
  );
}

export function Book() {
  return (
    <svg className="section-signal book" viewBox="0 -6 520 270" fill="none" stroke="currentColor" strokeLinejoin="round" aria-hidden="true">
      <Leaf right={false} />
      <Leaf right />
      <path d="M260 81V216" strokeWidth="4" stroke="var(--page)" />
      <path d="M244 234 Q260 249 276 234" strokeWidth="3" stroke="var(--page)" />
    </svg>
  );
}

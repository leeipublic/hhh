const paths = {
  apps: "M3 3h7v7H3z M14 3h7v7h-7Z M3 14h7v7H3z M14 14h7v7h-7Z",
  other: "M8 3h9l4 4v10H8z M4 7v14h13 M14 3v5h6",
  photo:
    "M3 4h18v16H3z M3 17l6-6 5 5 3-3 4 4 M16 8a1 1 0 1 1-2 0 1 1 0 1 1 2 0",
  screen:
    "M7 3H2v5 M17 3h5v5 M2 16v5h5 M17 21h5v-5 M6 7h12v10H6Z M6 15l4-4 3 3 2-2 3 3",
  video: "M3 6h12v12H3Z M15 10l6-3v10l-6-3",
  region: "M8 3H3v5 M16 3h5v5 M3 16v5h5 M16 21h5v-5",
  stop: "M5 5h14v14H5Z",
  chart: "M4 4v16h16M9 15v-4m5 4V5m5 10V9",
  up: "M6 15l6-6 6 6",
  tile: "M3 4h18v16H3zM3 9h18M7 6.5h.1",
  person: "M16 8a4 4 0 1 1-8 0 4 4 0 0 1 8 0M4 21a8 7 0 0 1 16 0",
  exit: "M10 3H4v18h6M9 12h12m-5-5 5 5-5 5",
  studio: "M3 10l9-7 9 7v11H3zM9 21v-7h6v7",
  folder: "M3 6V4h7l3 3h8v13H3Z M3 10h18",
  doc: "M6 3h8l5 5v13H6Z M13 3v6h6 M9 13h7 M9 17h5",
  arrow: "M9 6l6 6-6 6",
  down: "M6 9l6 6 6-6",
  lock: "M5 10h14v11H5Z M8 10V7a4 4 0 0 1 8 0v3",
  pencil: "m4 16 12-12 4 4-12 12-5 1z m10-10 4 4",
  plus: "M12 4v16M4 12h16",
  menu: "M3 6h18M3 12h18M3 18h18",
  play: "M6 4v16l13-8Z",
  pause: "M8 5v14M16 5v14",
  history: "M3 12a9 9 0 1 0 2-6L3 9M3 4v5h5M12 7v5l4 2",
  share: "M12 15V3m-5 5 5-5 5 5M5 12H3v9h18v-9h-2",
  save: "M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5",
  settings:
    "M3 7h4m4 0h10M3 17h10m4 0h4M11 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0M17 17a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
  back: "m6 10 6 6 6-6",
  close: "M5 5l14 14M19 5L5 19",
};
export function Icon({ name }: { name: keyof typeof paths }) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 24 24"
      width="18"
      height="18"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.9}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d={paths[name]} />
    </svg>
  );
}

export function FolderArt() {
  return (
    <svg
      className="art"
      viewBox="0 0 146 112"
      fill="none"
      stroke="var(--activity)"
      strokeWidth="2"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path
        fill="var(--selected)"
        d="M17 33Q17 26 24 26H57L70 38H120Q127 38 127 45V93H17Z"
      />
      <rect x="43" y="10" width="61" height="71" rx="6" fill="var(--paper)" />
      <path d="M54 24H89M54 34H78" />
      <path
        d="M17 93L9 56Q8 49 15 49H128Q136 49 135 56L127 93Z"
        fill="var(--selected)"
      />
      <path d="M54 71H90" />
      {[54, 72, 90].map((x) => (
        <circle
          key={x}
          cx={x}
          cy="71"
          r="4"
          fill={x === 90 ? "var(--activity)" : "var(--paper)"}
        />
      ))}
    </svg>
  );
}

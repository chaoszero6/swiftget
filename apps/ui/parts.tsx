import { categoryOf } from "./format";
import { t } from "./i18n";

const paths = {
  Video: "M4 5h16v14H4zM10 9l5 3-5 3z",
  Music: "M9 18V6l10-2v12M9 18a3 3 0 1 1-3-3 3 3 0 0 1 3 3zm10-2a3 3 0 1 1-3-3 3 3 0 0 1 3 3z",
  Pictures: "M4 5h16v14H4zM4 16l5-5 4 4 2-2 5 4M15.5 9.5h.01",
  Documents: "M6 3h8l4 4v14H6zM14 3v4h4M9 12h6M9 16h6",
  Compressed: "M4 8h16v12H4zM3 4h18v4H3zM10 12h4",
  Programs: "M12 3l8 4.5v9L12 21l-8-4.5v-9zM4 7.5l8 4.5 8-4.5M12 12v9",
  Other: "M6 3h8l4 4v14H6zM14 3v4h4",
  All: "M4 6h16M4 12h16M4 18h16",
  Active: "M12 4v11M7 11l5 5 5-5M5 20h14",
  Finished: "M5 12.5l4.5 4.5L19 7.5",
  pause: "M9 6v12M15 6v12",
  play: "M8 5l11 7-11 7z",
  retry: "M20 12a8 8 0 1 1-2.5-5.8M20 3v4h-4",
  folder: "M3 6h6l2 2h10v11H3z",
  open: "M14 4h6v6M20 4l-9 9M18 14v6H4V6h6",
  remove: "M6 6l12 12M18 6L6 18",
  plus: "M12 5v14M5 12h14",
  search: "M10.5 17a6.5 6.5 0 1 1 0-13 6.5 6.5 0 0 1 0 13zM20 20l-4.8-4.8",
  phone: "M7 3h10v18H7zM11 18h2",
  computer: "M3 5h18v11H3zM8 20h8M12 16v4",
  settings: "M4 7h9M17 7h3M4 17h3M11 17h9M15 9.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5zM9 19.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z",
  clock: "M12 3a9 9 0 1 1 0 18 9 9 0 0 1 0-18zM12 7v5l3.5 2",
  speed: "M4 18a9 9 0 1 1 16 0M12 14l4-5",
  light: "M12 8a4 4 0 1 1 0 8 4 4 0 0 1 0-8zM12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4",
  dark: "M20 14.5A8.5 8.5 0 0 1 9.5 4 8.5 8.5 0 1 0 20 14.5z",
  back: "M15 5l-7 7 7 7",
  table: "M4 5h16v14H4zM4 10h16M10 5v14",
  shield: "M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6z",
  globe: "M12 3a9 9 0 1 1 0 18 9 9 0 0 1 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18",
};
export type IconName = keyof typeof paths;

export function Icon({ name }: { name: IconName }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
      <path d={paths[name]} />
    </svg>
  );
}

export function FileIcon({ name, video = false }: { name: string; video?: boolean }) {
  const kind = categoryOf({ name, video }) as IconName;
  return <span className={`file ${kind.toLowerCase()}`}><Icon name={kind} /></span>;
}

export interface Progress {
  size: number | null;
  done: number;
  status: string;
  parts: [number, number, number][];
}

export const percentOf = (d: Progress) => (d.size ? Math.min(100, Math.floor((d.done / d.size) * 100)) : null);

/** Each connection fills its own stretch of the bar. */
export function Bar({ of: d }: { of: Progress }) {
  const percent = percentOf(d);
  const whole = d.parts.length ? d.parts : [[0, (percent ?? 0) / 100, 1] as [number, number, number]];
  const waiting = percent == null && d.status === "running";
  return (
    <div
      className={`bar ${d.status} ${waiting ? "unknown" : ""}`}
      role="progressbar"
      aria-valuenow={percent ?? undefined}
      aria-label={t("Progress")}
    >
      {!waiting && whole.map(([start, at, end]) => (
        <span key={start} className="part" style={{ left: `${start * 100}%`, width: `${(end - start) * 100}%` }}>
          <i style={{ width: `${end > start ? ((at - start) / (end - start)) * 100 : 0}%` }} />
        </span>
      ))}
    </div>
  );
}

export type Theme = "system" | "light" | "dark";
export function readTheme(): Theme {
  const t = localStorage.getItem("theme");
  return t === "light" || t === "dark" ? t : "system";
}
export function applyTheme(t: Theme) {
  localStorage.setItem("theme", t);
  document.documentElement.dataset.theme = t;
}

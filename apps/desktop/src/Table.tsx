import { bytes, duration } from "../../ui/format";
import { t } from "../../ui/i18n";
import { Bar, FileIcon, percentOf } from "../../ui/parts";
import type { Item, Queue } from "./api";
import { columns, type Column, type View } from "./view";

export const siteOf = (d: Item) => {
  try {
    return new URL(d.url).hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
};
const folderOf = (d: Item) => d.path?.replace(/[\\/][^\\/]*$/, "") ?? "";
const states = { running: "Downloading", queued: "Waiting its turn", paused: "Paused", done: "Complete", failed: "Failed" };

interface Props {
  rows: Item[];
  speeds: Record<number, number>;
  queues: Queue[];
  view: View;
  setView: (v: View) => void;
  picked: number | null;
  pick: (id: number) => void;
  open: (d: Item) => void;
  actions: (d: Item) => React.ReactNode;
}

export default function Table({ rows, speeds, queues, view, setView, picked, pick, open, actions }: Props) {
  const speed = (d: Item) => (d.status === "running" ? speeds[d.id] ?? 0 : 0);
  const left = (d: Item) => (speed(d) && d.size != null ? (d.size - d.done) / speed(d) : Infinity);
  const queue = (d: Item) => queues.find((q) => q.id === d.queue)?.name ?? "";
  const order: Record<Column, (d: Item) => string | number> = {
    name: (d) => d.name.toLowerCase(), size: (d) => d.size ?? -1, progress: (d) => percentOf(d) ?? -1, speed, left,
    status: (d) => t(states[d.status]), connections: (d) => d.receiving, site: siteOf, folder: folderOf, queue,
  };
  const show: Record<Column, (d: Item) => React.ReactNode> = {
    name: (d) => <span className="named"><FileIcon name={d.name} video={d.video} /><button className="name" title={d.name} onClick={() => open(d)}>{d.name}</button></span>,
    size: (d) => (d.size == null ? "" : `${d.approximate ? "~ " : ""}${bytes(d.size)}`),
    progress: (d) => (d.status === "done" ? "100%" : <span className="meter"><Bar of={d} />{percentOf(d) != null && `${percentOf(d)}%`}</span>),
    speed: (d) => (speed(d) ? `${bytes(speed(d))}/s` : ""),
    left: (d) => (Number.isFinite(left(d)) ? duration(left(d)) : ""),
    status: (d) => <span className={d.status === "failed" || d.checked === "threat" ? "error" : ""} title={d.error ?? ""}>{d.checked === "threat" ? t("Threat found") : t(states[d.status])}</span>,
    connections: (d) => d.receiving || "", site: siteOf, folder: (d) => <span title={folderOf(d)}>{folderOf(d)}</span>, queue,
  };
  const { sort } = view;
  const sorted = sort
    ? [...rows].sort((a, b) => {
        const [x, y] = [order[sort.by](a), order[sort.by](b)];
        return (x < y ? -1 : x > y ? 1 : 0) * (sort.down ? -1 : 1);
      })
    : rows;
  // A third click goes back to the newest first.
  const turn = (by: Column) => setView({ ...view, sort: sort?.by !== by ? { by, down: false } : sort.down ? null : { by, down: true } });
  return (
    <div className="table">
      <table>
        <thead>
          <tr>
            {view.columns.map((c) => (
              <th key={c} className={`c-${c}`} aria-sort={sort?.by !== c ? "none" : sort.down ? "descending" : "ascending"}>
                <button onClick={() => turn(c)}>{t(columns[c])}{sort?.by === c && <span aria-hidden="true">{sort.down ? " ▾" : " ▴"}</span>}</button>
              </th>
            ))}
            <th className="actions" />
          </tr>
        </thead>
        <tbody>
          {sorted.map((d) => (
            <tr key={d.id} aria-selected={picked === d.id} onClick={() => pick(d.id)} onDoubleClick={() => open(d)}>
              {view.columns.map((c) => <td key={c} className={`c-${c}`}>{show[c](d)}</td>)}
              <td className="actions">{actions(d)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

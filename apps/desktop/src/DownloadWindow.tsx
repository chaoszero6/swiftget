import { LogicalSize } from "@tauri-apps/api/dpi";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "react";
import { duration } from "../../ui/format";
import { applyTheme, readTheme } from "../../ui/parts";
import { t } from "../../ui/i18n";
import { api, type After, type Details, type Item } from "./api";

const connection = {
  connecting: "Send GET…",
  receiving: "Receiving data…",
  retrying: "Connection lost, trying again…",
  held: "Data limit reached, waiting…",
  finished: "Finished",
};
const status = {
  running: "Receiving data…",
  queued: "Waiting its turn…",
  paused: "Paused",
  done: "Download complete",
  failed: "Failed",
};
const tabs = ["Download status", "Speed Limiter", "Options on completion"] as const;

const MB = 1024 * 1024;
const amount = (n: number) => (n >= 1024 * MB ? `${(n / 1024 / MB).toFixed(3)} GB` : `${(n / MB).toFixed(3)} MB`);
const rate = (n: number) => (n >= MB ? `${(n / MB).toFixed(3)} MB/sec` : `${(n / 1024).toFixed(1)} KB/sec`);

export default function DownloadWindow({ id }: { id: number }) {
  const [d, setItem] = useState<Item | null>(null);
  const [info, setInfo] = useState<Details | null>(null);
  const [speed, setSpeed] = useState(0);
  const [tab, setTab] = useState<(typeof tabs)[number]>(tabs[0]);
  const [open, setOpen] = useState(true);
  const [error, setError] = useState("");
  const last = useRef({ at: 0, done: 0, speed: 0 });

  const refresh = async () => {
    const [item, details] = await Promise.all([api.item(id), api.details(id)]);
    const now = performance.now();
    const old = last.current;
    const current = old.at && now > old.at ? (Math.max(0, item.done - old.done) * 1000) / (now - old.at) : 0;
    const next = item.status !== "running" ? 0 : old.speed ? old.speed * 0.7 + current * 0.3 : current;
    last.current = { at: now, done: item.done, speed: next };
    setItem(item);
    setInfo(details);
    setSpeed(next);
  };

  useEffect(() => {
    applyTheme(readTheme());
    let timer = 0;
    let stopped = false;
    const loop = async () => {
      try {
        await refresh();
      } catch {
        // Taken off the list in the main window.
        void getCurrentWindow().close();
        return;
      }
      if (!stopped) timer = window.setTimeout(loop, 400);
    };
    void loop();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [id]);

  const percent = d?.size ? Math.min(100, (d.done / d.size) * 100) : null;
  const title = d ? `${d.status === "done" ? t("Complete:") : percent != null ? `${Math.floor(percent)}%` : ""} ${d.name}`.trim() : "";
  useEffect(() => {
    if (title) void getCurrentWindow().setTitle(title);
  }, [title]);

  const done = d?.status === "done";
  useEffect(() => {
    if (!done) return;
    setTab(tabs[0]);
    void getCurrentWindow().setSize(new LogicalSize(560, 300));
  }, [done]);

  if (!d) return null;

  const act = async (work: Promise<unknown>) => {
    try {
      setError("");
      await work;
      await refresh();
    } catch (e) {
      setError(String(e));
    }
  };
  const change = (part: Partial<Item>) => act(api.setExtra(d.id, { ...d, ...part }));
  const toggle = () => {
    void getCurrentWindow().setSize(new LogicalSize(560, open ? 300 : 500));
    setOpen(!open);
  };
  const active = d.status === "running" || d.status === "queued";
  const connections = info?.connections ?? [];
  const held = connections.some((c) => c.state === "held");
  const starting = d.status === "running" && !d.done && !d.receiving && !info?.video;

  return (
    <div className="download">
      <div role="tablist">
        {(done ? tabs.slice(0, 1) : tabs).map((x) => (
          <button key={x} role="tab" aria-selected={tab === x} onClick={() => setTab(x)}>{t(x)}</button>
        ))}
      </div>
      <section role="tabpanel" aria-label={t(tab)}>
        {tab === tabs[0] && (
          <>
            <p className="address" title={d.url}>{d.url}</p>
            <dl>
              <dt>{t("Status")}</dt>
              <dd className={`state ${d.status}`}>{held ? t(connection.held) : starting ? t("Connecting…") : t(status[d.status])}</dd>
              <dt className="gap">{t("File size")}</dt>
              <dd className="gap">{d.size != null ? d.approximate ? t("about {size}", { size: amount(d.size) }) : amount(d.size) : d.done ? t("The site does not say") : t("Not known yet")}</dd>
              <dt>{t("Downloaded")}</dt>
              <dd>{amount(d.done)}{percent != null && ` ( ${percent.toFixed(2)} % )`}</dd>
              <dt>{t("Transfer rate")}</dt>
              <dd>{speed ? rate(speed) : "–"}</dd>
              <dt>{t("Time left")}</dt>
              <dd>{speed && d.size != null ? duration((d.size - d.done) / speed) : "–"}</dd>
              <dt>{t("Resume capability")}</dt>
              <dd>{info?.resumable == null ? t("Not known yet") : info.resumable ? t("Yes") : t("No")}</dd>
            </dl>
          </>
        )}
        {tab === tabs[1] && <Limiter d={d} change={change} />}
        {tab === tabs[2] && <Completion d={d} change={change} />}
        {(error || d.error) && <p className="error" role="alert">{error || d.error}</p>}
      </section>

      <div className={`total ${d.status} ${active && percent == null ? "unknown" : ""}`} role="progressbar" aria-label={t("Progress")} aria-valuenow={percent == null ? undefined : Math.floor(percent)}>
        <i style={{ width: `${d.status === "done" ? 100 : percent ?? 0}%` }} />
      </div>

      <div className="buttons">
        {d.status === "done" ? (
          <>
            <button onClick={() => act(api.openFile(d.id))}>{t("Open")}</button>
            <button onClick={() => act(api.showInFolder(d.id))}>{t("Open folder")}</button>
            <span />
            <button onClick={() => getCurrentWindow().close()}>{t("Close")}</button>
          </>
        ) : (
          <>
            <button className="wide" aria-expanded={open} onClick={toggle}>{open ? t("<< Hide details") : t("Show details >>")}</button>
            <span />
            {active ? (
              <button onClick={() => act(api.pause(d.id))}>{t("Pause")}</button>
            ) : (
              <button onClick={() => act(api.start(d.id))}>{d.status === "failed" ? t("Try again") : t("Resume")}</button>
            )}
            {/* Stops it but keeps it in the list, so it can be resumed there. */}
            <button onClick={async () => { await act(api.pause(d.id)); await getCurrentWindow().close(); }}>{t("Cancel")}</button>
          </>
        )}
      </div>

      {open && d.status !== "done" && (
        <>
          <p className="caption">{t("Start positions and download progress by connections")}</p>
          <div className="map" aria-hidden="true">
            {(d.parts.length ? d.parts : [[0, (percent ?? 0) / 100, 1]]).map(([start, at, end]) => (
              <span key={start} className={d.status === "running" && at < end ? "live" : ""} style={{ left: `${start * 100}%`, width: `${(at - start) * 100}%` }} />
            ))}
          </div>
          <div className="lines">
            <table>
              <thead><tr><th>N.</th><th>{t("Downloaded")}</th><th>{t("Info")}</th></tr></thead>
              <tbody>
                {connections.map((c, i) => (
                  <tr key={i}>
                    <td>{i + 1}</td>
                    <td>{(c.received / 1024).toLocaleString("en", { minimumFractionDigits: 1, maximumFractionDigits: 1 })} KB</td>
                    <td>{t(connection[c.state])}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {!connections.length && (
              <p>{active ? t("Connecting…") : t("No connections are open.")}</p>
            )}
          </div>
        </>
      )}
    </div>
  );
}

interface TabProps {
  d: Item;
  change: (part: Partial<Item>) => void;
}

function Limiter({ d, change }: TabProps) {
  const [kb, setKb] = useState(d.speed_limit ? Math.round(d.speed_limit / 1024) : 500);
  const on = d.speed_limit != null;
  const apply = (on: boolean) => change({ speed_limit: on ? Math.max(1, kb) * 1024 : null });
  return (
    <>
      <label className="check"><input type="checkbox" checked={on} onChange={(e) => apply(e.target.checked)} />{t("Limit the speed of this download")}</label>
      <form className="inline" onSubmit={(e) => { e.preventDefault(); apply(true); }}>
        <label>{t("Highest speed")} <input type="number" min={1} required value={kb} onChange={(e) => setKb(e.target.valueAsNumber || 0)} /> {t("KB/sec")}</label>
        <button>{t("Apply")}</button>
      </form>
      <p className="note">{t("The limit for all downloads together is in the main window, under Settings.")}</p>
    </>
  );
}

function Completion({ d, change }: TabProps) {
  const choices: [After, string][] = [
    ["nothing", t("Do nothing")],
    ["quit", t("Quit SwiftGet when done")],
    ["shutdown", t("Turn off the computer when done")],
  ];
  return (
    <>
      {choices.map(([value, label]) => (
        <label className="check" key={value}>
          <input type="radio" name="after" checked={d.after === value} onChange={() => change({ after: value })} />
          {label}
        </label>
      ))}
      <p className="note">{t("You get 60 seconds to cancel. Other downloads are paused first and can be resumed later.")}</p>
    </>
  );
}

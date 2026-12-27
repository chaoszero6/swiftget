import { useCallback, useEffect, useRef, useState } from "react";
import { bytes, categories, categoryOf, duration } from "../../ui/format";
import { Bar, FileIcon, Icon, applyTheme, percentOf, readTheme, type IconName, type Theme } from "../../ui/parts";
import { t } from "../../ui/i18n";
import AddDialog from "./AddDialog";
import { api, type Item, type Prefs, type Pulse, type Queue } from "./api";
import Grabber from "./Grabber";
import Phones from "./Phones";
import Scheduler from "./Scheduler";
import Settings from "./Settings";
import Table, { siteOf } from "./Table";
import { readView, saveView, type View } from "./view";

const isActive = (d: Item) => d.status === "running" || d.status === "queued";
const views: Record<string, (d: Item) => boolean> = {
  All: () => true,
  Active: (d) => d.status !== "done",
  Finished: (d) => d.status === "done",
  ...Object.fromEntries(categories.map((c) => [c, (d: Item) => categoryOf(d) === c])),
};

export default function App() {
  const [items, setItems] = useState<Item[]>([]);
  const [speeds, setSpeeds] = useState<Record<number, number>>({});
  const [view, setView] = useState("All");
  const [search, setSearch] = useState("");
  const [adding, setAdding] = useState<string | null>(null);
  const [window_, setWindow] = useState<"settings" | "phones" | null>(null);
  const [theme, setTheme] = useState<Theme>(readTheme);
  const [page, setPage] = useState<"downloads" | "scheduler" | "grabber">("downloads");
  const [queues, setQueues] = useState<Queue[]>([]);
  const [prefs, setPrefs] = useState<Prefs | null>(null);
  const [pulse, setPulse] = useState<Pulse | null>(null);
  const [error, setError] = useState("");
  const [look, setLook] = useState<View>(readView);
  const [picked, setPicked] = useState<number | null>(null);
  const [offered, setOffered] = useState("");
  const last = useRef(new Map<number, { at: number; done: number; speed: number }>());

  useEffect(() => applyTheme(theme), [theme]);

  const refresh = useCallback(async () => {
    const list = await api.list();
    const now = performance.now();
    const next: Record<number, number> = {};
    for (const d of list) {
      const old = last.current.get(d.id);
      let speed = 0;
      if (old && d.status === "running" && now > old.at) {
        const current = (Math.max(0, d.done - old.done) * 1000) / (now - old.at);
        speed = old.speed ? old.speed * 0.7 + current * 0.3 : current;
      }
      last.current.set(d.id, { at: now, done: d.done, speed });
      next[d.id] = speed;
    }
    const [notice, queues, prefs, pulse] = await Promise.all([api.notice(), api.queues(), api.prefs(), api.pulse()]);
    setQueues(queues);
    setPrefs(prefs);
    setPulse(pulse);
    // Never replaces a link that is being entered.
    if (pulse.copied) setAdding((old) => old ?? pulse.copied);
    if (notice) setError(notice);
    setItems(list.reverse());
    setSpeeds(next);
  }, []);

  useEffect(() => {
    let stopped = false;
    let timer = 0;
    const loop = async () => {
      await refresh().catch((e) => setError(String(e)));
      if (!stopped) timer = window.setTimeout(loop, 500);
    };
    void loop();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [refresh]);

  const act = async (work: Promise<unknown>) => {
    try {
      setError("");
      await work;
      await refresh();
    } catch (e) {
      setError(String(e));
    }
  };

  const words = search.toLowerCase();
  const inQueue = queues.find((q) => view === `queue-${q.id}`);
  const site = view.startsWith("site-") ? view.slice(5) : null;
  const inView = site != null ? (d: Item) => siteOf(d) === site : inQueue ? (d: Item) => d.queue === inQueue.id : views[view] ?? views.All;
  const shown = items.filter((d) => inView(d) && `${d.name} ${d.url}`.toLowerCase().includes(words));
  const running = items.filter(isActive);
  const stopped = items.filter((d) => d.status === "paused");
  const total = running.reduce((n, d) => n + (speeds[d.id] ?? 0), 0);

  const change = (v: View) => {
    saveView(v);
    setLook(v);
  };
  const has = (tool: View["tools"][number]) => look.tools.includes(tool);
  const finished = items.filter((d) => d.status === "done");
  const sites = new Map<string, number>();
  for (const d of items) sites.set(siteOf(d), (sites.get(siteOf(d)) ?? 0) + 1);

  const link = (name: string) => {
    const count = items.filter(views[name]).length;
    return (
      <button key={name} aria-current={page === "downloads" && view === name} onClick={() => { setView(name); setPage("downloads"); }}>
        <Icon name={name as IconName} />
        {t(name)}
        {count > 0 && <span className="count">{count}</span>}
      </button>
    );
  };

  return (
    <div
      className="app"
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault();
        const text = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain");
        if (text) setAdding(text.split("\n")[0].trim());
      }}
    >
      <aside>
        <p className="brand"><img src="/logo.svg" alt="" />{t("SwiftGet")}</p>
        <button className="primary" onClick={() => setAdding("")}><Icon name="plus" />{t("Add download")}</button>
        <nav aria-label={t("Downloads")}>{["All", "Active", "Finished"].map(link)}</nav>
        <nav aria-label={look.group === "sites" ? t("Sites") : t("File types")}>
          <div className="switch">
            <button aria-pressed={look.group === "types"} onClick={() => change({ ...look, group: "types" })}>{t("Types")}</button>
            <button aria-pressed={look.group === "sites"} onClick={() => change({ ...look, group: "sites" })}>{t("Sites")}</button>
          </div>
          {look.group === "types" ? categories.map(link) : [...sites].sort((a, b) => b[1] - a[1]).slice(0, 30).map(([name, count]) => (
            <button key={name} title={name} aria-current={page === "downloads" && site === name} onClick={() => { setView(`site-${name}`); setPage("downloads"); }}>
              <Icon name="globe" /><span className="cut">{name}</span><span className="count">{count}</span>
            </button>
          ))}
        </nav>
        {queues.length > 0 && (
          <nav aria-label={t("Queues")}>
            {queues.map((q) => (
              <button key={q.id} aria-current={page === "downloads" && view === `queue-${q.id}`} onClick={() => { setView(`queue-${q.id}`); setPage("downloads"); }}>
                <Icon name={q.run ? "play" : "clock"} />
                <span className="cut">{q.name}</span>
                <span className="count">{items.filter((d) => d.queue === q.id && d.status !== "done").length || ""}</span>
              </button>
            ))}
          </nav>
        )}
        <div className="foot">
          <button aria-current={page === "scheduler"} onClick={() => setPage("scheduler")}><Icon name="clock" />{t("Scheduler")}</button>
          <button aria-current={page === "grabber"} onClick={() => setPage("grabber")}><Icon name="globe" />{t("Site grabber")}</button>
          <button onClick={() => setWindow("phones")}><Icon name="phone" />{t("Phones")}</button>
          <button onClick={() => setWindow("settings")}><Icon name="settings" />{t("Settings")}</button>
        </div>
      </aside>

      <main>
        <header>
          <label className="search">
            <Icon name="search" />
            <input type="search" placeholder={t("Search downloads")} aria-label={t("Search downloads")} value={search} onChange={(e) => setSearch(e.target.value)} />
          </label>
          {total > 0 && has("speed") && <p className="speed"><b>{bytes(total)}/s</b> {running.length === 1 ? t("over 1 download") : t("over {n} downloads", { n: running.length })}</p>}
          {prefs && has("limit") && (
            <button className="quiet limiter" aria-pressed={prefs.limited} title={prefs.limited ? t("Turn the speed limit off") : t("Turn the speed limit on")}
              onClick={() => act(api.setPrefs({ ...prefs, limited: !prefs.limited }, true))}>
              <Icon name="speed" />{prefs.limited ? t("Limit {rate}/s", { rate: bytes(prefs.speed_limit) }) : t("No limit")}
            </button>
          )}
          {!has("pause") ? null : running.length > 0 ? (
            <button className="quiet" onClick={() => act(Promise.all(running.map((d) => api.pause(d.id))))}><Icon name="pause" />{t("Pause all")}</button>
          ) : stopped.length > 0 ? (
            <button className="quiet" onClick={() => act(Promise.all(stopped.map((d) => api.start(d.id))))}><Icon name="play" />{t("Resume all")}</button>
          ) : null}
          {has("clear") && finished.length > 0 && (
            <button className="quiet" title={t("The files are kept")} onClick={() => act(Promise.all(finished.map((d) => api.remove(d.id))))}><Icon name="Finished" />{t("Clear finished")}</button>
          )}
          {has("layout") && (
            <button className="tool" title={look.layout === "list" ? t("Show as a table") : t("Show as a list")} aria-label={look.layout === "list" ? t("Show as a table") : t("Show as a list")} onClick={() => change({ ...look, layout: look.layout === "list" ? "table" : "list" })}>
              <Icon name={look.layout === "list" ? "table" : "All"} />
            </button>
          )}
          {has("theme") && <ThemeButton theme={theme} setTheme={setTheme} />}
        </header>
        {error && (
          <p className="error banner" role="alert">
            {error}
            <button className="tool" aria-label={t("Dismiss")} onClick={() => setError("")}><Icon name="remove" /></button>
          </p>
        )}
        {pulse?.ending && (
          <p className="banner ending" role="alert">
            {pulse.ending[0] === "shutdown" ? t("The computer turns off in {n} seconds", { n: pulse.ending[1] }) : t("SwiftGet quits in {n} seconds", { n: pulse.ending[1] })}
            <button className="primary" onClick={() => act(api.cancelEnding())}>{t("Cancel")}</button>
          </p>
        )}
        {pulse?.quota_wait != null && <p className="banner">{t("Your data limit is reached. Downloads go on in {time}.", { time: duration(pulse.quota_wait) })}</p>}
        {pulse?.update && offered !== pulse.update.version && (
          <p className="banner">
            {t("SwiftGet {version} is available.", { version: pulse.update.version })}
            <span className="row">
              <button className="quiet" onClick={() => setOffered(pulse.update?.version ?? "")}>{t("Later")}</button>
              <button className="primary" onClick={() => act(api.openUpdate())}>{t("Get it")}</button>
            </span>
          </p>
        )}
        {page === "scheduler" && <Scheduler items={items} queues={queues} reload={refresh} />}
        {page === "grabber" && <Grabber queues={queues} />}
        {page === "downloads" && <>{look.layout === "table" && shown.length > 0 ? (
          <Table rows={shown} speeds={speeds} queues={queues} view={look} setView={change} picked={picked} pick={setPicked}
            open={(d) => act(d.status === "done" ? api.openFile(d.id) : api.showDownload(d.id))} actions={(d) => <Tools d={d} act={act} />} />
        ) : <ul>
          {shown.map((d) => <Row key={d.id} d={d} speed={speeds[d.id] ?? 0} act={act} queue={queues.find((q) => q.id === d.queue)} show={() => act(api.showDownload(d.id))} />)}
        </ul>}
        {!shown.length && (
          <div className="empty">
            <img src="/logo.svg" alt="" />
            <h2>{items.length ? t("Nothing matches") : t("Ready for your first download")}</h2>
            <p>{items.length ? t("Try another search or category.") : t("Drop a link here, or click a download in your browser.")}</p>
            {!items.length && <button className="primary" onClick={() => setAdding("")}><Icon name="plus" />{t("Add download")}</button>}
          </div>
        )}</>}
      </main>

      {window_ === "phones" && <Phones onClose={() => setWindow(null)} />}
      {window_ === "settings" && <Settings onClose={() => { setWindow(null); setLook(readView()); }} />}
      {adding !== null && (
        <AddDialog
          initial={adding}
          onClose={() => setAdding(null)}
          queues={queues}
          onAdded={() => {
            setPage("downloads");
            setAdding(null);
            setView("All");
            setSearch("");
            void refresh();
          }}
        />
      )}
    </div>
  );
}

function ThemeButton({ theme, setTheme }: { theme: Theme; setTheme: (t: Theme) => void }) {
  const dark = theme === "dark" || (theme === "system" && matchMedia("(prefers-color-scheme: dark)").matches);
  const text = dark ? t("Use light colours") : t("Use dark colours");
  return (
    <button className="tool" title={text} aria-label={text} onClick={() => setTheme(dark ? "light" : "dark")}>
      <Icon name={dark ? "light" : "dark"} />
    </button>
  );
}

function Row({ d, speed, queue, act, show }: { d: Item; speed: number; queue?: Queue; act: (w: Promise<unknown>) => void; show: () => void }) {
  const percent = percentOf(d);
  const facts: string[] = [];
  if (d.status === "done") {
    if (d.size != null) facts.push(bytes(d.size));
    if (d.checked === "clean") facts.push(t("No threats found"));
    if (d.checked === "unknown") facts.push(t("The virus check did not work"));
    facts.push(new URL(d.url).hostname);
  } else {
    facts.push(d.size != null ? t(d.approximate ? "{done} of about {size}" : "{done} of {size}", { done: bytes(d.done), size: bytes(d.size) }) : bytes(d.done));
    if (d.status === "running") {
      if (speed) facts.push(`${bytes(speed)}/s`);
      if (speed && d.size != null) facts.push(t("{time} left", { time: duration((d.size - d.done) / speed) }));
      if (d.receiving) facts.push(d.receiving === 1 ? t("1 connection") : t("{n} connections", { n: d.receiving }));
    } else if (d.status !== "failed") {
      facts.push(d.status === "queued" ? t("Waiting its turn") : d.done ? t("Paused") : t("Not started"));
    }
  }
  if (queue && d.status !== "done") facts.push(t("Queue: {name}", { name: queue.name }));
  if (d.speed_limit && d.status !== "done") facts.push(t("Limit {rate}/s", { rate: bytes(d.speed_limit) }));
  return (
    <li onDoubleClick={() => d.status === "done" && act(api.openFile(d.id))}>
      <FileIcon name={d.name} video={d.video} />
      <div className="info">
        <button className="name" title={t("Show details")} onClick={show}>{d.name}</button>
        {d.status !== "done" && <Bar of={d} />}
        <p className="facts">{facts.join("  ·  ")}</p>
        {d.status === "failed" && <p className="error">{d.error}</p>}
        {d.checked === "threat" && <p className="error">{t("The virus check found a threat in this file")}</p>}
      </div>
      {d.status !== "done" && percent != null && <p className="percent">{percent}<small>%</small></p>}
      <div className="tools"><Tools d={d} act={act} /></div>
    </li>
  );
}

function Tools({ d, act }: { d: Item; act: (w: Promise<unknown>) => void }) {
  const tool = (icon: IconName, text: string, work: () => Promise<unknown>) => (
    <button className="tool" title={text} aria-label={`${text}: ${d.name}`} onClick={() => act(work())}><Icon name={icon} /></button>
  );
  return (
    <>
      {isActive(d) && tool("pause", t("Pause"), () => api.pause(d.id))}
      {d.status === "paused" && tool("play", t("Resume"), () => api.start(d.id))}
      {d.status === "failed" && tool("retry", t("Try again"), () => api.start(d.id))}
      {d.status === "done" && tool("open", t("Open"), () => api.openFile(d.id))}
      {d.status === "done" && tool("folder", t("Show in folder"), () => api.showInFolder(d.id))}
      {tool("remove", d.status === "done" ? t("Remove from list (keeps the file)") : t("Cancel and remove"), () => api.remove(d.id))}
    </>
  );
}

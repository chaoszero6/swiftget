import { invoke } from "@tauri-apps/api/core";
import { Format, checkPermissions, requestPermissions, scan } from "@tauri-apps/plugin-barcode-scanner";
import { useCallback, useEffect, useRef, useState } from "react";
import { bytes, duration } from "../../ui/format";
import { Bar, FileIcon, Icon, applyTheme, percentOf, readTheme, type IconName, type Theme } from "../../ui/parts";
import { applyLanguage, languages, readLanguage, t } from "../../ui/i18n";

interface Row {
  id: number;
  url: string;
  name: string;
  size: number | null;
  done: number;
  status: "queued" | "running" | "paused" | "done" | "failed";
  error: string | null;
  parts: [number, number, number][];
  receiving: number;
  waiting_for_wifi: boolean;
  saved: boolean;
}
interface Link {
  url: string | null;
  referer?: string | null;
  user_agent?: string | null;
  cookie?: string | null;
}
interface Settings {
  wifi_only: boolean;
  folder: { uri: string | null; name: string | null };
}

export default function App() {
  const [rows, setRows] = useState<Row[]>([]);
  const [link, setLink] = useState<Link | null>(null);
  const [page, setPage] = useState<"list" | "settings">("list");
  const [message, setMessage] = useState("");
  const speeds = useRef(new Map<number, { at: number; done: number; speed: number }>());

  const refresh = useCallback(async () => {
    const list = await invoke<Row[]>("list");
    const now = performance.now();
    for (const r of list) {
      const old = speeds.current.get(r.id);
      const current = old && now > old.at ? (Math.max(0, r.done - old.done) * 1000) / (now - old.at) : 0;
      const speed = r.status !== "running" ? 0 : old?.speed ? old.speed * 0.7 + current * 0.3 : current;
      speeds.current.set(r.id, { at: now, done: r.done, speed });
    }
    setRows(list.reverse());
    const shared = await invoke<Link>("shared");
    if (shared.url) setLink(shared);
  }, []);

  useEffect(() => applyTheme(readTheme()), []);
  useEffect(() => {
    let timer = 0;
    let stopped = false;
    const loop = async () => {
      if (document.visibilityState === "visible") await refresh().catch((e) => setMessage(String(e)));
      if (!stopped) timer = window.setTimeout(loop, 700);
    };
    void loop();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [refresh]);

  const act = async (work: Promise<unknown>, done = "") => {
    try {
      await work;
      setMessage(done);
      await refresh();
      return true;
    } catch (e) {
      setMessage(String(e));
      return false;
    }
  };

  return (
    <div className="app">
      <header>
        {page === "list" ? (
          <>
            <img src="/logo.svg" alt="" />
            <h1>{t("SwiftGet")}</h1>
            <button className="tool" aria-label={t("Settings")} onClick={() => setPage("settings")}><Icon name="settings" /></button>
          </>
        ) : (
          <>
            <button className="tool" aria-label={t("Back")} onClick={() => setPage("list")}><Icon name="back" /></button>
            <h1>{t("Settings")}</h1>
          </>
        )}
      </header>
      {message && <p className="message" role="status" onClick={() => setMessage("")}>{message}</p>}
      {page === "settings" ? (
        <SettingsPage act={act} />
      ) : (
        <main>
          {rows.map((r) => (
            <Download key={r.id} row={r} speed={speeds.current.get(r.id)?.speed ?? 0} act={act} />
          ))}
          {!rows.length && (
            <div className="empty">
              <img src="/logo.svg" alt="" />
              <h2>{t("Ready for your first download")}</h2>
              <p>{t("In your browser, share a link to SwiftGet, or add one below.")}</p>
            </div>
          )}
        </main>
      )}
      {page === "list" && (
        <footer>
          <button onClick={() => act(invoke("browse"))}><Icon name="globe" />{t("Browser")}</button>
          <button className="primary" onClick={() => setLink({ url: "" })}><Icon name="plus" />{t("Add link")}</button>
        </footer>
      )}
      {/* The key makes a newly shared link replace the one on show. */}
      {link && <LinkSheet key={link.url} link={link} act={act} close={() => setLink(null)} />}
    </div>
  );
}

type Act = (work: Promise<unknown>, done?: string) => Promise<boolean>;

function Download({ row: r, speed, act }: { row: Row; speed: number; act: Act }) {
  const active = r.status === "running" || r.status === "queued" || r.waiting_for_wifi;
  const percent = percentOf(r);
  const facts: string[] = [];
  if (r.status === "done") {
    facts.push(r.saved ? t("Complete") : r.error ?? t("Saving…"));
    if (r.size != null) facts.push(bytes(r.size));
  } else {
    facts.push(r.size != null ? t("{done} of {size}", { done: bytes(r.done), size: bytes(r.size) }) : bytes(r.done));
    if (r.waiting_for_wifi) facts.push(t("Waiting for Wi-Fi"));
    else if (r.status === "queued") facts.push(t("Waiting its turn"));
    else if (r.status === "paused") facts.push(t("Paused"));
    if (speed > 0) facts.push(`${bytes(speed)}/s`);
    if (speed > 0 && r.size != null) facts.push(t("{time} left", { time: duration((r.size - r.done) / speed) }));
    if (r.receiving) facts.push(r.receiving === 1 ? t("1 connection") : t("{n} connections", { n: r.receiving }));
  }
  const tool = (icon: IconName, text: string, command: string) => (
    <button className="tool" aria-label={`${text}: ${r.name}`} onClick={() => act(invoke(command, { id: r.id }))}>
      <Icon name={icon} />
    </button>
  );
  return (
    <article>
      <FileIcon name={r.name} />
      <div className="info">
        <strong>{r.name}</strong>
        <p className={r.status === "done" && r.error ? "error" : ""}>{facts.join("  ·  ")}</p>
        {r.status === "failed" && <p className="error">{r.error}</p>}
      </div>
      {r.status !== "done" && percent != null && <b className="percent">{percent}%</b>}
      <div className="tools">
        {active
          ? tool("pause", t("Pause"), "pause")
          : r.status !== "done"
            ? tool(r.status === "failed" ? "retry" : "play", r.status === "failed" ? t("Try again") : t("Resume"), "start")
            : r.saved
              ? tool("open", t("Open"), "open_file")
              : r.error && tool("retry", t("Try saving again"), "start")}
        {tool("remove", r.status === "done" ? t("Remove from list") : t("Cancel and remove"), "remove")}
      </div>
      {r.status !== "done" && <Bar of={r} />}
    </article>
  );
}

function LinkSheet({ link, act, close }: { link: Link; act: Act; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [url, setUrl] = useState(link.url ?? "");
  const [pcs, setPcs] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    dialog.current?.showModal();
    // A shared link is ready to use, so do not bring up the keyboard for it.
    dialog.current?.querySelector<HTMLElement>(link.url ? "button" : "input")?.focus();
    void invoke<string[]>("pcs").then(setPcs);
  }, []);

  // The sheet stays open on failure, so the link is kept and can be tried again.
  const send = async (work: () => Promise<unknown>, done: string) => {
    setBusy(true);
    setError("");
    try {
      await work();
      close();
      await act(Promise.resolve(), done);
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };
  // Sign-in details belong to the address they came with.
  const full = () => (url === link.url ? { ...link, url } : { url });

  return (
    <dialog ref={dialog} onClose={close} onClick={(e) => e.target === e.currentTarget && close()}>
      <label>{t("Link")}<input type="url" value={url} onChange={(e) => setUrl(e.target.value.trim())} /></label>
      <button className="primary" disabled={!url || busy} onClick={() => send(() => invoke("add", { link: full() }), t("Added"))}>
        <Icon name="Active" />{t("Download here")}
      </button>
      {pcs.map((name, index) => (
        <div className="row" key={index}>
          <button disabled={!url || busy} onClick={() => send(() => invoke("send_to_pc", { index, url, open: false }), t("Sent to {name}", { name }))}>
            <Icon name="computer" />{t("Send to {name}", { name })}
          </button>
          <button disabled={!url || busy} onClick={() => send(() => invoke("send_to_pc", { index, url, open: true }), t("Opened on {name}", { name }))}>
            <Icon name="globe" />{t("Open there")}
          </button>
        </div>
      ))}
      {!pcs.length && <p className="hint">{t("To send links to your computer, pair it in Settings.")}</p>}
      {busy && <p className="hint">{t("Working…")}</p>}
      {error && <p className="error" role="alert">{error}</p>}
      <button className="plain" onClick={close}>{t("Cancel")}</button>
    </dialog>
  );
}

function SettingsPage({ act }: { act: Act }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [pcs, setPcs] = useState<string[]>([]);
  const load = useCallback(async () => {
    setSettings(await invoke<Settings>("settings"));
    setPcs(await invoke<string[]>("pcs"));
  }, []);
  useEffect(() => void load(), [load]);

  const [theme, setTheme] = useState<Theme>(readTheme);
  const [language, setLanguage] = useState(readLanguage);

  const pair = async () => {
    let allowed = await checkPermissions();
    if (allowed !== "granted") allowed = await requestPermissions();
    if (allowed !== "granted") throw new Error(t("Allow the camera to scan the code on your PC"));
    const code = await scan({ formats: [Format.QRCode], windowed: false });
    await invoke("pair", { code: code.content });
    await load();
  };

  if (!settings) return <main />;
  return (
    <main className="settings">
      <label className="check">
        <input
          type="checkbox"
          checked={settings.wifi_only}
          onChange={async (e) => {
            await act(invoke("set_wifi_only", { on: e.target.checked }));
            await load();
          }}
        />
        {t("Download only on Wi-Fi")}
      </label>
      <h2>{t("Colours")}</h2>
      <div className="row" role="group" aria-label={t("Colours")}>
        {(["system", "light", "dark"] as const).map((x) => (
          <button key={x} aria-pressed={theme === x} onClick={() => { setTheme(x); applyTheme(x); }}>
            {t({ system: "Like phone", light: "Light", dark: "Dark" }[x])}
          </button>
        ))}
      </div>
      <h2>{t("Language")}</h2>
      <select aria-label={t("Language")} value={language} onChange={(e) => { setLanguage(e.target.value); applyLanguage(e.target.value); }}>
        <option value="">{t("Same as this device")}</option>
        {Object.entries(languages).map(([code, name]) => <option key={code} value={code}>{name}</option>)}
      </select>
      <h2>{t("Save files to")}</h2>
      <p>{settings.folder.name ?? t("Downloads")}</p>
      <button onClick={async () => { await act(invoke("pick_folder")); await load(); }}>{t("Choose folder")}</button>
      <p className="hint">{t("Cancel the folder picker to go back to Downloads.")}</p>
      <h2>{t("Your computers")}</h2>
      {pcs.map((name, index) => (
        <div className="row spread" key={index}>
          <span>{name}</span>
          <button onClick={async () => { await act(invoke("forget_pc", { index })); await load(); }}>{t("Forget")}</button>
        </div>
      ))}
      <button className="primary" onClick={() => act(pair(), t("Paired"))}><Icon name="computer" />{t("Pair a computer")}</button>
      <p className="hint">{t("On the computer, open SwiftGet, choose Phones, and scan the code it shows.")}</p>
    </main>
  );
}

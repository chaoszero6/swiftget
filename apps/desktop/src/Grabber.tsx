import { open as pickFolder } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useRef, useState } from "react";
import { bytes, categories, category, extensions } from "../../ui/format";
import { FileIcon, Icon } from "../../ui/parts";
import { t } from "../../ui/i18n";
import { api, type Found, type GrabProgress, type Project, type Queue } from "./api";

const words = (text: string) => [...new Set(text.toLowerCase().split(/[\s,;]+/).map((w) => w.replace(/^\*?\./, "")).filter(Boolean))];
const fresh = (folder: string): Project => ({
  id: 0, name: "", url: "", folder, depth: 2, other_sites: false, max_pages: 500, types: [], skip: [],
  offline: false, user: "", password: "", queue: null,
});
const SHOWN = 500;

export default function Grabber({ queues }: { queues: Queue[] }) {
  const [projects, setProjects] = useState<Project[]>([]);
  const [draft, setDraft] = useState<Project | null>(null);
  const [types, setTypes] = useState("");
  const [skip, setSkip] = useState("");
  const [changedPassword, setChangedPassword] = useState(false);
  const [progress, setProgress] = useState<GrabProgress | null>(null);
  const [found, setFound] = useState<Found[]>([]);
  const [chosen, setChosen] = useState<Set<number>>(new Set());
  const [kind, setKind] = useState("");
  const [queue, setQueue] = useState<number | null>(null);
  const [message, setMessage] = useState("");
  const count = useRef(0);

  const open = useCallback((p: Project) => {
    count.current = 0;
    setDraft(p);
    setTypes(p.types.join(", "));
    setSkip(p.skip.join(", "));
    setChangedPassword(false);
    setProgress(null);
    setFound([]);
    setChosen(new Set());
    setMessage("");
  }, []);
  useEffect(() => {
    void Promise.all([api.projects(), api.defaultFolder()]).then(([all, folder]) => {
      setProjects(all);
      open(all[0] ?? fresh(folder));
    });
  }, [open]);

  const id = draft?.id ?? 0;
  useEffect(() => {
    if (!id) return;
    let stopped = false;
    let timer = 0;
    const loop = async () => {
      const [now, more] = await Promise.all([api.grabProgress(id), api.grabFound(id, count.current)]).catch(() => [null, []] as const);
      if (stopped) return;
      setProgress(now);
      if (more.length) {
        const from = count.current;
        count.current += more.length;
        setFound((old) => [...old, ...more]);
        setChosen((old) => new Set([...old, ...more.map((_, i) => from + i)]));
      }
      timer = window.setTimeout(loop, 600);
    };
    void loop();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [id]);

  if (!draft) return null;
  const set = (part: Partial<Project>) => setDraft({ ...draft, ...part });
  const act = async (work: () => Promise<string | void>) => {
    try {
      setMessage("");
      setMessage((await work()) ?? "");
    } catch (e) {
      setMessage(String(e));
    }
  };
  const save = async () => {
    const value = { ...draft, types: words(types), skip: words(skip) };
    const saved = await api.saveProject(value, !changedPassword);
    const all = await api.projects();
    setProjects(all);
    const fresh = all.find((p) => p.id === saved);
    if (fresh) setDraft(fresh);
    return saved;
  };
  const rows = found.map((f, index) => ({ ...f, index })).filter((f) => !kind || category(f.name) === kind);
  const picked = rows.filter((f) => chosen.has(f.index)).map((f) => f.index);
  const total = rows.reduce((n, f) => n + (chosen.has(f.index) ? f.size ?? 0 : 0), 0);
  const running = progress?.running ?? false;

  return (
    <div className="page">
      <div className="side">
        <h2>{t("Projects")}</h2>
        {projects.map((p) => (
          <button key={p.id} aria-current={p.id === id} onClick={() => open(p)}>
            <b>{p.name}</b>
            <small>{p.offline ? t("Offline copy") : p.types.length ? p.types.join(", ") : t("All files")}</small>
          </button>
        ))}
        <button className="quiet" onClick={() => open(fresh(draft.folder))}><Icon name="plus" />{t("New project")}</button>
      </div>
      <form
        className="sheet"
        onSubmit={(e) => {
          e.preventDefault();
          void act(async () => {
            const saved = await save();
            count.current = 0;
            setFound([]);
            setChosen(new Set());
            await api.runProject(saved);
          });
        }}
      >
        <h2>{id ? draft.name : t("Grab a site")}</h2>
        <label>{t("First page")}<input required autoFocus={!id} placeholder="https://example.com/photos" value={draft.url} onChange={(e) => set({ url: e.target.value })} /></label>
        <fieldset className="modes">
          <legend>{t("What to get")}</legend>
          <label><input type="radio" name="mode" checked={!draft.offline} onChange={() => set({ offline: false })} /><span><b>{t("Files")}</b><small>{t("List pictures, videos, documents and other files to choose from")}</small></span></label>
          <label><input type="radio" name="mode" checked={draft.offline} onChange={() => set({ offline: true })} /><span><b>{t(t("Offline copy"))}</b><small>{t("Save the pages so they open without internet")}</small></span></label>
        </fieldset>
        {!draft.offline && (
          <label>
            {t("File types, or empty for all")}
            <input value={types} placeholder="jpg, pdf, mp3" onChange={(e) => setTypes(e.target.value)} />
            <span className="chips">
              {categories.filter((c) => c !== "Other").map((c) => (
                <button type="button" key={c} onClick={() => setTypes(words(`${types} ${extensions(c).join(" ")}`).join(", "))}>+ {t(c)}</button>
              ))}
            </span>
          </label>
        )}
        <label>
          {t("Save to")}
          <span className="row">
            <input required value={draft.folder} onChange={(e) => set({ folder: e.target.value })} />
            <button type="button" className="quiet" onClick={async () => { const f = await pickFolder({ directory: true, defaultPath: draft.folder }); if (f) set({ folder: f }); }}>{t("Browse")}</button>
          </span>
        </label>
        <div className="grid">
          <label>{t("Follow links this many clicks deep")}<input type="number" min={0} max={20} required value={draft.depth} onChange={(e) => set({ depth: e.target.valueAsNumber || 0 })} /></label>
          <label>{t("Stop after this many pages")}<input type="number" min={1} max={20000} required value={draft.max_pages} onChange={(e) => set({ max_pages: e.target.valueAsNumber || 1 })} /></label>
        </div>
        <details>
          <summary>{t("More options")}</summary>
          <label>{t("Project name")}<input value={draft.name} placeholder={t("Taken from the address")} onChange={(e) => set({ name: e.target.value })} /></label>
          <label>{t("Leave out addresses containing")}<input value={skip} placeholder="ads, /tag/" onChange={(e) => setSkip(e.target.value)} /></label>
          <label className="check"><input type="checkbox" checked={draft.other_sites} onChange={(e) => set({ other_sites: e.target.checked })} />{t("Also follow links to other sites")}</label>
          <div className="grid">
            <label>{t("User name, if the browser asks for one")}<input autoComplete="off" value={draft.user} onChange={(e) => set({ user: e.target.value })} /></label>
            <label>{t("Password")}<input type="password" autoComplete="new-password" placeholder={id && draft.user ? t("Unchanged") : ""} value={draft.password} onChange={(e) => { set({ password: e.target.value }); setChangedPassword(true); }} /></label>
          </div>
          <label>
            {t("Run together with a queue")}
            <select value={draft.queue ?? ""} onChange={(e) => set({ queue: e.target.value ? Number(e.target.value) : null })}>
              <option value="">{t("No")}</option>
              {queues.map((q) => <option key={q.id} value={q.id}>{q.name}</option>)}
            </select>
          </label>
          <p className="hint">{t("Whenever that queue starts, the site is checked again and new files are downloaded.")}</p>
        </details>
        <div className="row">
          {running ? (
            <button type="button" className="quiet" onClick={() => act(() => api.stopProject(id))}><Icon name="pause" />{t("Stop")}</button>
          ) : (
            <button className="primary"><Icon name="search" />{draft.offline ? t("Save the site") : t("Find files")}</button>
          )}
          <button type="button" className="quiet" disabled={running} onClick={() => act(async () => { await save(); return t("Saved"); })}>{t("Save project")}</button>
          {id > 0 && (
            <button type="button" className="quiet" onClick={() => act(async () => {
              await api.deleteProject(id);
              const all = await api.projects();
              setProjects(all);
              open(all[0] ?? fresh(draft.folder));
            })}>{t("Delete project")}</button>
          )}
          {message && <span role="status">{message}</span>}
        </div>
        {progress && (
          <p className="found" role="status">
            {running && <span className="spin" aria-hidden="true" />}
            {[
              t("{n} pages read", { n: progress.pages }), progress.waiting > 0 && t("{n} addresses to go", { n: progress.waiting }),
              draft.offline ? t("{n} files saved", { n: progress.saved }) : t("{n} files found", { n: progress.found }),
              progress.failed > 0 && t("{n} could not be opened", { n: progress.failed }),
            ].filter(Boolean).join(", ")}
            {progress.note && `. ${progress.note}.`}
            {!running && progress.index && <button type="button" className="quiet" onClick={() => act(() => api.openCopy(id))}><Icon name="open" />{t("Open the copy")}</button>}
          </p>
        )}
        {found.length > 0 && (
          <>
            <div className="row results">
              <label className="check"><input type="checkbox" checked={picked.length === rows.length && rows.length > 0} onChange={(e) => {
                const next = new Set(chosen);
                rows.forEach((f) => (e.target.checked ? next.add(f.index) : next.delete(f.index)));
                setChosen(next);
              }} />{t("{n} of {total} chosen", { n: picked.length, total: rows.length })}{total > 0 && `, ${bytes(total)}`}</label>
              <select aria-label={t("Show")} value={kind} onChange={(e) => setKind(e.target.value)}>
                <option value="">{t("All kinds")}</option>
                {categories.filter((c) => found.some((f) => category(f.name) === c)).map((c) => <option key={c} value={c}>{t(c)}</option>)}
              </select>
              <select aria-label={t("When")} value={queue ?? ""} onChange={(e) => setQueue(e.target.value ? Number(e.target.value) : null)}>
                <option value="">{t("Download now")}</option>
                {queues.map((q) => <option key={q.id} value={q.id}>{t("Add to {name}", { name: q.name })}</option>)}
              </select>
              <button type="button" className="primary" disabled={!picked.length} onClick={() => act(async () => {
                const n = await api.grabAdd(id, picked, queue, queue != null);
                setChosen(new Set([...chosen].filter((i) => !picked.includes(i))));
                return n === 1 ? t("1 file added to your downloads") : t("{n} files added to your downloads", { n });
              })}><Icon name="Active" />{t("Download")}</button>
            </div>
            <div className="picks">
              {rows.slice(0, SHOWN).map((f) => (
                <label key={f.index} title={`${f.url}\n← ${f.page}`}>
                  <input type="checkbox" checked={chosen.has(f.index)} onChange={() => {
                    const next = new Set(chosen);
                    if (!next.delete(f.index)) next.add(f.index);
                    setChosen(next);
                  }} />
                  <FileIcon name={f.name} />
                  <span>{f.name}</span>
                  <small>{f.size != null && bytes(f.size)}</small>
                </label>
              ))}
              {rows.length > SHOWN && <p className="hint">{t("And {n} more, which are included in your choice.", { n: rows.length - SHOWN })}</p>}
            </div>
          </>
        )}
      </form>
    </div>
  );
}

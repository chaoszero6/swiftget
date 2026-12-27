import { useCallback, useEffect, useState } from "react";
import { Icon } from "../../ui/parts";
import { t } from "../../ui/i18n";
import { api, type After, type Item, type Queue } from "./api";

const days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const pad = (n: number) => String(n).padStart(2, "0");
const today = () => {
  const d = new Date();
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
};
const fresh = (): Queue => ({
  id: 0, name: "", at_once: 2, when: "manual", date: today(), days: [0, 1, 2, 3, 4, 5, 6], start: "02:00",
  stop: null, every_hours: null, sync: false, after: "nothing", run: null,
});

export function summary(q: Queue): string {
  if (q.run) return t("Running now");
  const time = q.stop ? t("{start} to {stop}", { start: q.start, stop: q.stop }) : t("at {start}", { start: q.start });
  if (q.when === "manual") return t("Starts when you press Start");
  if (q.when === "once") return `${q.date}, ${time}`;
  return `${q.days.length === 7 ? t("Every day") : q.days.map((d) => t(days[d])).join(", ")}, ${time}`;
}

export default function Scheduler({ items, queues, reload }: { items: Item[]; queues: Queue[]; reload: () => Promise<void> }) {
  const [picked, setPicked] = useState<number>(queues[0]?.id ?? 0);
  const [draft, setDraft] = useState<Queue | null>(null);
  const [message, setMessage] = useState("");
  const saved = queues.find((q) => q.id === picked);

  // Only when another queue is chosen: a refresh must not undo what is being typed.
  const open = useCallback((q: Queue | undefined) => {
    setPicked(q?.id ?? 0);
    setDraft(q ? { ...q } : fresh());
    setMessage("");
  }, []);
  useEffect(() => open(queues[0]), [open]);

  if (!draft) return null;
  const set = (part: Partial<Queue>) => setDraft({ ...draft, ...part });
  const act = async (work: () => Promise<unknown>, done = "") => {
    try {
      await work();
      await reload();
      setMessage(done);
    } catch (e) {
      setMessage(String(e));
    }
  };
  const files = items.filter((d) => d.status !== "done" || (draft.sync && d.queue === picked) || d.queue === picked);

  return (
    <div className="page">
      <div className="side">
        <h2>{t("Queues")}</h2>
        {queues.map((q) => (
          <button key={q.id} aria-current={q.id === picked} onClick={() => open(q)}>
            <b>{q.name}</b>
            <small>{summary(q)}</small>
          </button>
        ))}
        <button className="quiet" onClick={() => open(undefined)}><Icon name="plus" />{t(t("New queue"))}</button>
      </div>
      <form
        className="sheet"
        onSubmit={(e) => {
          e.preventDefault();
          void act(async () => setPicked(await api.saveQueue({ ...draft, id: picked })), t("Saved"));
        }}
      >
        <h2>{saved ? saved.name : t("New queue")}</h2>
        <div className="grid">
          <label>{t("Name")}<input required value={draft.name} placeholder={t("Night downloads")} onChange={(e) => set({ name: e.target.value })} /></label>
          <label>{t("Files at the same time")}<input type="number" min={1} max={32} required value={draft.at_once} onChange={(e) => set({ at_once: e.target.valueAsNumber || 1 })} /></label>
          <label>
            {t("Start")}
            <select value={draft.when} onChange={(e) => set({ when: e.target.value as Queue["when"], date: draft.date ?? today() })}>
              <option value="manual">{t("When I press Start")}</option>
              <option value="once">{t("Once, on a date")}</option>
              <option value="days">{t("On certain days")}</option>
            </select>
          </label>
          {draft.when === "once" && <label>{t("Date")}<input type="date" required value={draft.date ?? ""} onChange={(e) => set({ date: e.target.value })} /></label>}
        </div>
        {draft.when === "days" && (
          <fieldset className="days">
            <legend>{t("Days")}</legend>
            {days.map((name, i) => (
              <label key={name}>
                <input type="checkbox" checked={draft.days.includes(i)} onChange={(e) => set({ days: e.target.checked ? [...draft.days, i].sort() : draft.days.filter((d) => d !== i) })} />
                {t(name)}
              </label>
            ))}
          </fieldset>
        )}
        {draft.when !== "manual" && (
          <div className="grid">
            <label>{t("Start time")}<input type="time" required value={draft.start} onChange={(e) => set({ start: e.target.value })} /></label>
            <label>{t("Stop time, if any")}<input type="time" value={draft.stop ?? ""} onChange={(e) => set({ stop: e.target.value || null })} /></label>
            <label>{t("Repeat every (hours), if any")}<input type="number" min={1} max={23} value={draft.every_hours ?? ""} onChange={(e) => set({ every_hours: e.target.valueAsNumber || null })} /></label>
          </div>
        )}
        <label className="check"><input type="checkbox" checked={draft.sync} onChange={(e) => set({ sync: e.target.checked })} />{t("Check finished files for newer versions, and replace them")}</label>
        <label>
          {t("When everything is done")}
          <select value={draft.after} onChange={(e) => set({ after: e.target.value as After })}>
            <option value="nothing">{t("Do nothing")}</option>
            <option value="quit">{t("Quit SwiftGet")}</option>
            <option value="shutdown">{t("Turn off the computer")}</option>
          </select>
        </label>
        {draft.when !== "manual" && <p className="hint">SwiftGet must be running at that time; the tray is enough.</p>}
        <div className="row">
          <button className="primary">{t("Save")}</button>
          {saved && (saved.run ? (
            <button type="button" className="quiet" onClick={() => act(() => api.stopQueue(picked))}><Icon name="pause" />{t("Stop now")}</button>
          ) : (
            <button type="button" className="quiet" onClick={() => act(() => api.startQueue(picked))}><Icon name="play" />{t("Start now")}</button>
          ))}
          {saved && <button type="button" className="quiet" onClick={() => act(async () => { await api.deleteQueue(picked); open(queues.find((q) => q.id !== picked)); })}>{t("Delete queue")}</button>}
          {message && <span role="status">{message}</span>}
        </div>
        {saved && (
          <>
            <h3>{t("Files in this queue")}</h3>
            <p className="hint">{t("Tick the downloads this queue should fetch.")}</p>
            <div className="picks">
              {files.map((d) => (
                <label key={d.id}>
                  <input type="checkbox" checked={d.queue === picked} onChange={(e) => act(() => api.setExtra(d.id, { ...d, queue: e.target.checked ? picked : null }))} />
                  <span>{d.name}</span>
                  <small>{d.queue != null && d.queue !== picked ? t("in {name}", { name: queues.find((q) => q.id === d.queue)?.name ?? t("another queue") }) : d.status === "done" ? t("finished") : ""}</small>
                </label>
              ))}
              {!files.length && <p className="hint">{t("No unfinished downloads. Use “Download later” when adding one.")}</p>}
            </div>
          </>
        )}
      </form>
    </div>
  );
}

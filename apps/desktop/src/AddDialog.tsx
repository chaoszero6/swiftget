import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useRef, useState } from "react";
import { bytes } from "../../ui/format";
import { Icon } from "../../ui/parts";
import { t } from "../../ui/i18n";
import { api, type Queue, type Video } from "./api";

export default function AddDialog(props: { initial: string; queues: Queue[]; onClose: () => void; onAdded: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [url, setUrl] = useState(props.initial);
  const [folder, setFolder] = useState("");
  const [video, setVideo] = useState<Video | null>(null);
  const [format, setFormat] = useState("");
  const [finding, setFinding] = useState(false);
  const [queue, setQueue] = useState<number | null>(props.queues[0]?.id ?? null);
  const [error, setError] = useState("");

  useEffect(() => {
    dialog.current?.showModal();
    api.defaultFolder().then(setFolder, (e) => setError(String(e)));
  }, []);

  const find = async () => {
    setFinding(true);
    setError("");
    try {
      const found = await api.findVideo(url);
      setVideo(found);
      setFormat(found.choices[0].format);
    } catch (e) {
      setError(String(e));
    }
    setFinding(false);
  };

  return (
    <dialog ref={dialog} onClose={props.onClose} onMouseDown={(e) => e.target === e.currentTarget && props.onClose()}>
      <form
        onSubmit={async (e) => {
          e.preventDefault();
          try {
            const later = (e.nativeEvent as SubmitEvent).submitter?.getAttribute("value") === "later";
            await api.add({
              url, folder, later, queue: later ? queue : null,
              format: format || undefined, title: format ? video?.title : undefined,
            });
            props.onAdded();
          } catch (err) {
            setError(String(err));
          }
        }}
      >
        {/* Enter presses the first submit button, which must be "Download". */}
        <button hidden value="now" />
        <h2>{t("Add a download")}</h2>
        <label>
          {t("Link")}
          <input
            autoFocus
            required
            placeholder="https://"
            value={url}
            onChange={(e) => {
              setUrl(e.target.value);
              setVideo(null);
              setFormat("");
            }}
          />
        </label>
        {video ? (
          <fieldset>
            <legend>{video.title}</legend>
            {video.choices.map((c) => (
              <label key={c.format} className="choice">
                <input type="radio" name="format" checked={format === c.format} onChange={() => setFormat(c.format)} />
                <b>{t(c.label)}</b>
                {c.size != null && <small>{t("about {size}", { size: bytes(c.size) })}</small>}
              </label>
            ))}
          </fieldset>
        ) : (
          <button type="button" className="quiet find" disabled={!url || finding} onClick={find}>
            <Icon name="Video" />{finding ? t("Finding video qualities…") : t("It's a video page: choose a quality")}
          </button>
        )}
        <label>
          {t("Save to")}
          <span className="row">
            <input required value={folder} onChange={(e) => setFolder(e.target.value)} />
            <button
              type="button"
              className="quiet"
              onClick={async () => {
                const picked = await open({ directory: true, defaultPath: folder });
                if (picked) setFolder(picked);
              }}
            >{t("Browse")}</button>
          </span>
        </label>
        {error && <p className="error" role="alert">{error}</p>}
        <div className="row end">
          <button type="button" className="quiet" onClick={props.onClose}>{t("Cancel")}</button>
          <span className="split">
            <button className="quiet" value="later">{t("Download later")}</button>
            {props.queues.length > 0 && (
              <select aria-label={t("Queue for later")} value={queue ?? ""} onChange={(e) => setQueue(e.target.value ? Number(e.target.value) : null)}>
                <option value="">{t("no queue")}</option>
                {props.queues.map((q) => <option key={q.id} value={q.id}>{q.name}</option>)}
              </select>
            )}
          </span>
          <button className="primary" value="now">{t("Download")}</button>
        </div>
      </form>
    </dialog>
  );
}

import { useEffect, useRef, useState } from "react";
import { applyLanguage, readLanguage, t } from "../../ui/i18n";
import { api, type DeskOptions, type Exclusions, type Login, type Prefs } from "./api";
import { readView, saveView } from "./view";
import ViewSettings from "./ViewSettings";

const fields: { key: keyof Exclusions; label: string; example: string }[] = [
  { key: "video_sites", label: "No video button on these sites", example: "example.com" },
  { key: "download_sites", label: "Leave downloads from these sites to the browser", example: "example.com" },
  { key: "file_types", label: "Leave these file types to the browser", example: "pdf" },
];

/** Accepts pasted addresses and ".pdf" as well as plain "example.com" and "pdf". */
function clean(key: keyof Exclusions, line: string): string {
  const text = line.trim().toLowerCase();
  if (key === "file_types") return text.replace(/^\*?\./, "");
  return text.replace(/^[a-z]+:\/\//, "").replace(/^\*\./, "").replace(/^www\./, "").replace(/[/:?#].*$/, "");
}

const sections = ["General", "View", "Speed", "Proxy", "Sign-ins", "Virus check", "Exclusions"] as const;
const KB = 1024;

export default function Settings({ onClose }: { onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [section, setSection] = useState<(typeof sections)[number]>("General");
  const [prefs, setPrefs] = useState<Prefs | null>(null);
  const [changedPassword, setChangedPassword] = useState(false);
  const [bypass, setBypass] = useState("");
  const [text, setText] = useState<Record<keyof Exclusions, string> | null>(null);
  const [error, setError] = useState("");
  const [desk, setDesk] = useState<DeskOptions | null>(null);
  const [logins, setLogins] = useState<Login[]>([]);
  const [about, setAbout] = useState({ version: "", keychain: true });
  const [view, setView] = useState(readView);
  const [language, setLanguage] = useState(readLanguage);
  const saved = useRef("");

  useEffect(() => {
    dialog.current?.showModal();
    Promise.all([api.prefs(), api.exclusions(), api.deskOptions(), api.logins(), api.about()]).then(
      ([p, e, d, l, a]) => {
        setDesk(d);
        setLogins(l);
        saved.current = JSON.stringify(l);
        setAbout(a);
        setPrefs(p);
        setBypass(p.proxy.bypass.join(", "));
        setText({
          video_sites: e.video_sites.join("\n"),
          download_sites: e.download_sites.join("\n"),
          file_types: e.file_types.join("\n"),
        });
      },
      (e) => setError(String(e)),
    );
  }, []);

  const save = async () => {
    if (!text || !prefs || !desk) return;
    const list = (key: keyof Exclusions) => [
      ...new Set(text[key].split(/[\n,]/).map((l) => clean(key, l)).filter(Boolean)),
    ];
    try {
      const proxy = { ...prefs.proxy, host: prefs.proxy.host.trim(), bypass: bypass.split(/[\s,;]+/).filter(Boolean) };
      await api.setDeskOptions(desk);
      await api.setPrefs({ ...prefs, proxy }, !changedPassword);
      if (JSON.stringify(logins) !== saved.current) {
        const sites = logins.map((l) => ({ ...l, site: l.site.trim().toLowerCase().replace(/^[a-z]+:\/\//, "").replace(/[/?#].*$/, "") }));
        await api.setLogins(sites.filter((l) => l.site));
      }
      await api.setExclusions({
        video_sites: list("video_sites"),
        download_sites: list("download_sites"),
        file_types: list("file_types"),
      });
      saveView(view);
      applyLanguage(language);
      onClose();
    } catch (e) {
      setError(String(e));
    }
  };

  const set = (part: Partial<Prefs>) => prefs && setPrefs({ ...prefs, ...part });
  const proxy = (part: Partial<Prefs["proxy"]>) => prefs && setPrefs({ ...prefs, proxy: { ...prefs.proxy, ...part } });

  const login = (at: number, part: Partial<Login>) => setLogins(logins.map((l, i) => (i === at ? { ...l, ...part } : l)));
  const option = (part: Partial<DeskOptions>) => desk && setDesk({ ...desk, ...part });
  const secrets = about.keychain
    ? t("Passwords are encrypted, with the key in this computer's keychain.")
    : t("No keychain was found on this computer, so passwords are saved without encryption, readable only by your account.");

  return (
    <dialog className="settings" ref={dialog} onClose={onClose}>
      <h2>{t("Settings")}</h2>
      <div className="tabs" role="tablist">
        {sections.map((s) => <button key={s} role="tab" aria-selected={section === s} onClick={() => setSection(s)}>{t(s)}</button>)}
      </div>
      <div className="body">
        {prefs && section === "General" && (
          <>
            <label className="check"><input type="checkbox" checked={prefs.show_window} onChange={(e) => set({ show_window: e.target.checked })} />{t("Open a window for each download that starts")}</label>
            <label>{t("Downloads at the same time")}<input type="number" min={1} max={32} value={prefs.at_once} onChange={(e) => set({ at_once: e.target.valueAsNumber || 1 })} /></label>
            <label>{t("Connections per file")}<input type="number" min={1} max={32} value={prefs.connections} onChange={(e) => set({ connections: e.target.valueAsNumber || 1 })} /></label>
            <p className="hint">{t("8 suits most sites. Some refuse more. A change applies to downloads started afterwards.")}</p>
            {desk && (
              <>
                <label className="check"><input type="checkbox" checked={desk.clipboard} onChange={(e) => option({ clipboard: e.target.checked })} />{t("Offer to download file links that I copy")}</label>
                <label>{t("Address to check for new versions, if any")}<input value={desk.updates} placeholder="https://example.com/swiftget.json" onChange={(e) => option({ updates: e.target.value })} /></label>
                <p className="hint">{t("This is version {version}. SwiftGet only tells you; you decide whether to install.", { version: about.version })}</p>
              </>
            )}
          </>
        )}
        {section === "View" && <ViewSettings view={view} setView={setView} language={language} setLanguage={setLanguage} />}
        {section === "Sign-ins" && (
          <>
            <p className="hint">{t("For servers that ask for a name and password in a box, such as company file servers and FTP.")} {secrets}</p>
            {logins.map((l, i) => (
              <fieldset className="login" key={i}>
                <div className="grid">
                  <label>{t("Server")}<input value={l.site} placeholder="files.example.com" onChange={(e) => login(i, { site: e.target.value })} /></label>
                  {!l.current && <label>{t("User name")}<input autoComplete="off" value={l.user} placeholder="OFFICE\maria" onChange={(e) => login(i, { user: e.target.value })} /></label>}
                  {!l.current && <label>{t("Password")}<input type="password" autoComplete="new-password" placeholder={l.user && saved.current.includes(JSON.stringify(l.user)) ? t("Unchanged") : ""} value={l.password} onChange={(e) => login(i, { password: e.target.value })} /></label>}
                </div>
                <div className="row spread">
                  <label className="check"><input type="checkbox" checked={l.current} onChange={(e) => login(i, { current: e.target.checked })} />{t("Use the account I am signed in to this computer with")}</label>
                  <button type="button" className="quiet" onClick={() => setLogins(logins.filter((_, at) => at !== i))}>{t("Remove")}</button>
                </div>
              </fieldset>
            ))}
            <button type="button" className="quiet" onClick={() => setLogins([...logins, { site: "", user: "", password: "", current: false }])}>{t("Add a sign-in")}</button>
          </>
        )}
        {desk && section === "Virus check" && (
          <>
            <label>
              {t("Check finished downloads")}
              <select value={desk.scan} onChange={(e) => option({ scan: e.target.value as DeskOptions["scan"] })}>
                <option value="off">{t("No")}</option>
                <option value="auto">{t("With Microsoft Defender or ClamAV")}</option>
                <option value="custom">{t("With another program")}</option>
              </select>
            </label>
            {desk.scan === "custom" && (
              <>
                <label>{t("Program")}<input value={desk.scan_program} onChange={(e) => option({ scan_program: e.target.value })} /></label>
                <label>{t("What to pass to it")}<input value={desk.scan_arguments} placeholder="/scan {file}" onChange={(e) => option({ scan_arguments: e.target.value })} /></label>
                <p className="hint">{t("The file takes the place of {file}. The program must end with code 0 for a clean file and 1 for a threat.")}</p>
              </>
            )}
            <p className="hint">{t("Files are never deleted. One with a threat is marked and will not be opened from here.")}</p>
          </>
        )}
        {prefs && section === "Speed" && (
          <>
            <label className="check"><input type="checkbox" checked={prefs.limited} onChange={(e) => set({ limited: e.target.checked })} />{t("Limit the speed of all downloads together")}</label>
            <label>{t("Highest speed (KB per second)")}<input type="number" min={1} value={Math.round(prefs.speed_limit / KB)} onChange={(e) => set({ speed_limit: Math.max(1, e.target.valueAsNumber || 1) * KB })} /></label>
            <label className="check"><input type="checkbox" checked={!!prefs.quota} onChange={(e) => set({ quota: e.target.checked ? { megabytes: 1000, hours: 5 } : null })} />{t("Limit how much is downloaded")}</label>
            {prefs.quota && (
              <div className="grid">
                <label>{t("No more than (MB)")}<input type="number" min={1} value={prefs.quota.megabytes} onChange={(e) => prefs.quota && set({ quota: { ...prefs.quota, megabytes: e.target.valueAsNumber || 1 } })} /></label>
                <label>{t("in this many hours")}<input type="number" min={1} value={prefs.quota.hours} onChange={(e) => prefs.quota && set({ quota: { ...prefs.quota, hours: e.target.valueAsNumber || 1 } })} /></label>
              </div>
            )}
            <p className="hint">{t("For plans with a fair-use limit. Downloads wait, then go on by themselves.")}</p>
          </>
        )}
        {prefs && section === "Proxy" && (
          <>
            <label>
              {t("Connect")}
              <select value={prefs.proxy.mode} onChange={(e) => proxy({ mode: e.target.value as Prefs["proxy"]["mode"] })}>
                <option value="system">{t("The way this computer is set up")}</option>
                <option value="direct">{t("Without a proxy")}</option>
                <option value="http">{t("Through an HTTP proxy")}</option>
                <option value="socks">{t("Through a SOCKS5 proxy")}</option>
              </select>
            </label>
            {(prefs.proxy.mode === "http" || prefs.proxy.mode === "socks") && (
              <>
                <div className="grid address">
                  <label>{t("Address")}<input value={prefs.proxy.host} placeholder="proxy.example.com" onChange={(e) => proxy({ host: e.target.value })} /></label>
                  <label>{t("Port")}<input type="number" min={1} max={65535} value={prefs.proxy.port || ""} onChange={(e) => proxy({ port: Math.min(65535, e.target.valueAsNumber || 0) })} /></label>
                </div>
                {prefs.proxy.mode === "http" && (
                  <label>
                    {t("How to sign in")}
                    <select value={prefs.proxy.auth} onChange={(e) => proxy({ auth: e.target.value as Prefs["proxy"]["auth"] })}>
                      <option value="basic">{t("With a name and password, if needed")}</option>
                      <option value="ntlm">{t("With a Windows account (NTLM)")}</option>
                      <option value="account">{t("With the account I am signed in to this computer with")}</option>
                    </select>
                  </label>
                )}
                {!(prefs.proxy.mode === "http" && prefs.proxy.auth === "account") && <div className="grid">
                  <label>{t("User name, if any")}<input autoComplete="off" value={prefs.proxy.user} onChange={(e) => proxy({ user: e.target.value })} /></label>
                  <label>{t("Password")}<input type="password" autoComplete="new-password" placeholder={prefs.proxy.user && !changedPassword ? t("Unchanged") : ""} value={prefs.proxy.password} onChange={(e) => { proxy({ password: e.target.value }); setChangedPassword(true); }} /></label>
                </div>}
                <label>{t("Sites to reach without it")}<input value={bypass} placeholder="example.com, 192.168.0.0/16" onChange={(e) => setBypass(e.target.value)} /></label>
              </>
            )}
            <p className="hint">{t("Used for files, FTP, videos and the site grabber. A change applies to downloads started afterwards.")} {secrets}</p>
          </>
        )}
        {text && section === "Exclusions" && (
          <>
            <p className="hint">Everything is on by default. Add one entry per line; subdomains are included.</p>
            {fields.map((f) => (
              <label key={f.key}>
                {t(f.label)}
                <textarea rows={2} placeholder={f.example} value={text[f.key]} onChange={(e) => setText({ ...text, [f.key]: e.target.value })} />
              </label>
            ))}
          </>
        )}
      </div>
      {error && <p className="error" role="alert">{error}</p>}
      <div className="row end">
        <button type="button" className="quiet" onClick={onClose}>{t("Cancel")}</button>
        <button className="primary" disabled={!text || !prefs || !desk} onClick={save}>{t("Save")}</button>
      </div>
    </dialog>
  );
}

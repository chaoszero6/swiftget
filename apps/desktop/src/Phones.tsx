import { useEffect, useRef, useState } from "react";
import { api, type Phone } from "./api";
import { t } from "../../ui/i18n";

export default function Phones({ onClose }: { onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [code, setCode] = useState("");
  const [phones, setPhones] = useState<Phone[]>([]);
  const [error, setError] = useState("");

  useEffect(() => {
    dialog.current?.showModal();
    api.phoneCode().then(setCode, (e) => setError(String(e)));
    const read = () => api.phones().then(setPhones, (e) => setError(String(e)));
    void read();
    const timer = setInterval(read, 1000);
    return () => {
      clearInterval(timer);
      // The code works only while this window is open.
      void api.closePhoneCode();
    };
  }, []);

  return (
    <dialog ref={dialog} onClose={onClose} onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <h2>{t("Phones")}</h2>
      <p className="hint">
        {t("In SwiftGet on your phone, open Settings, choose Pair a computer, and scan this code. Both must be on the same Wi-Fi. The code works once, for five minutes.")}
      </p>
      {code && <img className="qr" alt={t("Pairing code")} src={`data:image/svg+xml,${encodeURIComponent(code)}`} />}
      {phones.map((p) => (
        <div className="row spread" key={p.id}>
          <span>{p.name}</span>
          <button className="quiet" onClick={() => api.removePhone(p.id).then(() => api.phones()).then(setPhones, (e) => setError(String(e)))}>
            {t("Remove")}
          </button>
        </div>
      ))}
      {error && <p className="error" role="alert">{error}</p>}
      <div className="row end"><button className="quiet" onClick={onClose}>{t("Close")}</button></div>
    </dialog>
  );
}

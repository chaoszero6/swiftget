import { languages, t } from "../../ui/i18n";
import { columns, tools, type Column, type Tool, type View } from "./view";

interface Props {
  view: View;
  setView: (v: View) => void;
  language: string;
  setLanguage: (l: string) => void;
}

export default function ViewSettings({ view, setView, language, setLanguage }: Props) {
  const others = (Object.keys(columns) as Column[]).filter((c) => !view.columns.includes(c));
  const move = (from: number, by: number) => {
    const next = [...view.columns];
    const [column] = next.splice(from, 1);
    next.splice(from + by, 0, column);
    setView({ ...view, columns: next });
  };
  const flip = <T,>(list: T[], one: T) => (list.includes(one) ? list.filter((x) => x !== one) : [...list, one]);
  return (
    <>
      <div className="grid">
        <label>
          {t("Language")}
          <select value={language} onChange={(e) => setLanguage(e.target.value)}>
            <option value="">{t("Same as this device")}</option>
            {Object.entries(languages).map(([code, name]) => <option key={code} value={code}>{name}</option>)}
          </select>
        </label>
        <label>
          {t("Show downloads as")}
          <select value={view.layout} onChange={(e) => setView({ ...view, layout: e.target.value as View["layout"] })}>
            <option value="list">{t("A list")}</option>
            <option value="table">{t("A table with columns")}</option>
          </select>
        </label>
      </div>
      <fieldset>
        <legend>{t("Columns of the table")}</legend>
        <div className="picks">
          {[...view.columns, ...others].map((c, i) => (
            <div className="pick" key={c}>
              <label><input type="checkbox" disabled={c === "name"} checked={view.columns.includes(c)} onChange={() => setView({ ...view, columns: flip(view.columns, c) })} />{t(columns[c])}</label>
              {view.columns.includes(c) && (
                <>
                  <button type="button" className="tool" disabled={i === 0} aria-label={t("Move {name} earlier", { name: t(columns[c]) })} onClick={() => move(i, -1)}>↑</button>
                  <button type="button" className="tool" disabled={i === view.columns.length - 1} aria-label={t("Move {name} later", { name: t(columns[c]) })} onClick={() => move(i, 1)}>↓</button>
                </>
              )}
            </div>
          ))}
        </div>
      </fieldset>
      <fieldset>
        <legend>{t("Buttons at the top")}</legend>
        {(Object.keys(tools) as Tool[]).map((x) => (
          <label className="check" key={x}><input type="checkbox" checked={view.tools.includes(x)} onChange={() => setView({ ...view, tools: flip(view.tools, x) })} />{t(tools[x])}</label>
        ))}
      </fieldset>
    </>
  );
}

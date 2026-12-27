// The English text is the key, so a missing translation shows English.
import de from "./lang/de.json";
import es from "./lang/es.json";
import fr from "./lang/fr.json";
import hi from "./lang/hi.json";

const all: Record<string, Record<string, string>> = { en: {}, de, es, fr, hi };
export const languages: Record<string, string> = {
  en: "English", de: "Deutsch", es: "Español", fr: "Français", hi: "हिन्दी",
};
let words: Record<string, string> = {};

/** The chosen language, or "" for the one this device uses. */
export const readLanguage = () => {
  const chosen = localStorage.getItem("language") ?? "";
  return Object.hasOwn(all, chosen) ? chosen : "";
};

export function applyLanguage(chosen: string) {
  localStorage.setItem("language", chosen);
  const wanted = chosen ? [chosen] : navigator.languages.map((l) => l.slice(0, 2).toLowerCase());
  const language = wanted.find((l) => Object.hasOwn(all, l)) ?? "en";
  words = all[language];
  document.documentElement.lang = language;
}

export function t(text: string, values: Record<string, string | number> = {}): string {
  const found = Object.hasOwn(words, text) ? words[text] : text;
  return found.replace(/\{(\w+)\}/g, (whole, name) => String(values[name] ?? whole));
}

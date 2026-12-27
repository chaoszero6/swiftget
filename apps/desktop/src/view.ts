// How the main window looks, chosen by the user and kept on this computer.
export const columns = {
  name: "Name", size: "Size", progress: "Progress", speed: "Speed", left: "Time left", status: "Status",
  connections: "Connections", site: "Site", folder: "Folder", queue: "Queue",
};
export type Column = keyof typeof columns;
export const tools = {
  speed: "Total speed", limit: "Speed limit", pause: "Pause all and Resume all", clear: "Clear finished downloads",
  layout: "Switch between list and table", theme: "Light and dark colours",
};
export type Tool = keyof typeof tools;

export interface View {
  layout: "list" | "table";
  columns: Column[];
  tools: Tool[];
  group: "types" | "sites";
  sort: { by: Column; down: boolean } | null;
}
const first: View = {
  layout: "list", columns: ["name", "size", "progress", "speed", "left", "status"],
  tools: ["speed", "limit", "pause", "layout", "theme"], group: "types", sort: null,
};

export function readView(): View {
  try {
    const saved = { ...first, ...(JSON.parse(localStorage.getItem("view") ?? "{}") as Partial<View>) };
    const known = saved.columns.filter((c) => Object.hasOwn(columns, c));
    // Without names the table would be of no use.
    if (!known.includes("name")) known.unshift("name");
    return { ...saved, columns: known, tools: saved.tools.filter((x) => Object.hasOwn(tools, x)) };
  } catch {
    return first;
  }
}
export const saveView = (v: View) => localStorage.setItem("view", JSON.stringify(v));

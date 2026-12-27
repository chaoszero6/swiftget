export function bytes(n: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i === 0 || n >= 100 ? 0 : 1)} ${units[i]}`;
}

export function duration(seconds: number): string {
  if (!Number.isFinite(seconds)) return "";
  const s = Math.ceil(seconds);
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60} s`;
  return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`;
}

const groups: Record<string, string[]> = {
  Video: ["mp4", "mkv", "webm", "avi", "mov", "m4v", "ts"],
  Music: ["mp3", "m4a", "flac", "wav", "ogg", "opus", "aac"],
  Pictures: ["jpg", "jpeg", "png", "gif", "webp", "svg", "bmp", "tif", "tiff"],
  Documents: ["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "epub", "csv"],
  Compressed: ["zip", "rar", "7z", "gz", "xz", "bz2", "tar", "zst"],
  Programs: ["exe", "msi", "deb", "rpm", "appimage", "apk", "iso", "dmg"],
};
export const extensions = (group: string) => groups[group] ?? [];
export const categories = [...Object.keys(groups), "Other"];

export function category(name: string): string {
  const ext = name.split(".").pop()!.toLowerCase();
  return Object.keys(groups).find((g) => groups[g].includes(ext)) ?? "Other";
}

/** A video has no file ending in its name until it is complete. */
export function categoryOf(d: { name: string; video: boolean }): string {
  const kind = category(d.name);
  return kind === "Other" && d.video ? "Video" : kind;
}

// Pure decisions, kept apart from browser calls so they can be tested directly.
export const noExclusions = { download_sites: [], video_sites: [], file_types: [] };

export function siteMatches(url, sites) {
  let host;
  try {
    host = new URL(url).hostname.toLowerCase();
  } catch {
    return false;
  }
  return sites.some((s) => host === s || host.endsWith(`.${s}`));
}

export function extension(name) {
  return /\.([a-z0-9]{1,10})$/i.exec(name)?.[1].toLowerCase() ?? "";
}

function fileName(url) {
  try {
    return new URL(url).pathname;
  } catch {
    return "";
  }
}

export function shouldCatch(item, exclusions) {
  const url = item.finalUrl || item.url;
  if (item.state !== "in_progress" || !/^(https?|ftp):/i.test(url)) return false;
  if ([url, item.url, item.referrer].some((u) => u && siteMatches(u, exclusions.download_sites))) return false;
  const types = [extension(item.filename || ""), extension(fileName(url))];
  return !types.some((t) => t && exclusions.file_types.includes(t));
}

export function streamKind(url, contentType = "") {
  const path = fileName(url).toLowerCase();
  if (path.endsWith(".m3u8") || /mpegurl/i.test(contentType)) return "stream";
  if (path.endsWith(".mpd") || /dash\+xml/i.test(contentType)) return "stream";
  return null;
}

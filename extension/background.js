import { noExclusions, shouldCatch, streamKind } from "./rules.js";

const HOST = "app.swiftget.host";
let port = null;
let nextId = 1;
const waiting = new Map();

function connect() {
  if (port) return port;
  const p = chrome.runtime.connectNative(HOST);
  port = p;
  p.onMessage.addListener((m) => {
    if (m.type === "exclusions") {
      void chrome.storage.local.set({ exclusions: m.result });
      return;
    }
    const w = waiting.get(m.id);
    waiting.delete(m.id);
    if (!w) return;
    if (m.error) w.reject(new Error(m.error));
    else w.resolve(m.result);
  });
  p.onDisconnect.addListener((p) => {
    // Firefox reports the reason on the connection itself.
    const reason = chrome.runtime.lastError?.message ?? p.error?.message ?? "";
    if (port === p) port = null;
    const text = /not found|forbidden|no such native/i.test(reason)
      ? "SwiftGet is not installed, or has not been opened yet."
      : "SwiftGet is not running.";
    for (const w of waiting.values()) w.reject(new Error(text));
    waiting.clear();
  });
  return p;
}

function ask(message) {
  return new Promise((resolve, reject) => {
    const p = connect();
    const id = nextId++;
    waiting.set(id, { resolve, reject });
    p.postMessage({ ...message, id });
  });
}

async function exclusions() {
  return (await chrome.storage.local.get({ exclusions: noExclusions })).exclusions;
}

async function refresh() {
  try {
    await chrome.storage.local.set({ exclusions: await ask({ type: "exclusions" }) });
  } catch {
    // The app is closed; the last known exclusions still apply.
  }
}

async function source(url, referer) {
  // Sent only to the app on this computer, so files behind a sign-in work.
  const cookies = await chrome.cookies.getAll({ url }).catch(() => []);
  return {
    url,
    referer: referer && /^https?:/.test(referer) ? referer : null,
    user_agent: navigator.userAgent,
    cookie: cookies.map((c) => `${c.name}=${c.value}`).join("; ") || null,
  };
}

/** Cookies for every address a video may need, in the form the app hands to its video tool. */
async function videoCookies(...urls) {
  const found = new Map();
  for (const url of urls) {
    if (!/^https?:/.test(url ?? "")) continue;
    for (const c of await chrome.cookies.getAll({ url }).catch(() => [])) {
      found.set(`${c.domain}|${c.path}|${c.name}`, {
        domain: c.domain,
        path: c.path,
        name: c.name,
        value: c.value,
        secure: c.secure,
        host_only: c.hostOnly,
        expires: Math.floor(c.expirationDate ?? 0),
      });
    }
  }
  return [...found.values()];
}

async function flash(ok) {
  await chrome.action.setBadgeBackgroundColor({ color: ok ? "#0b6b57" : "#a92b1d" });
  await chrome.action.setBadgeText({ text: ok ? "✓" : "!" });
  setTimeout(() => chrome.action.setBadgeText({ text: "" }), 3000);
}

async function send(url, referer) {
  try {
    await ask({ type: "download", source: await source(url, referer) });
    await flash(true);
  } catch (e) {
    await flash(false);
    throw e;
  }
}

chrome.downloads.onCreated.addListener(async (item) => {
  if (!shouldCatch(item, await exclusions())) return;
  // Paused, not cancelled, until the app has accepted it, so a download is never lost.
  try {
    await chrome.downloads.pause(item.id);
  } catch {
    return; // already finished
  }
  try {
    await send(item.finalUrl || item.url, item.referrer);
    await chrome.downloads.cancel(item.id);
    await chrome.downloads.erase({ id: item.id });
  } catch {
    await chrome.downloads.resume(item.id).catch(() => {});
  }
});

// Streams seen per tab, for players whose page yt-dlp does not know.
let saving = Promise.resolve();
function update(change) {
  saving = saving.then(async () => {
    const { streams } = await chrome.storage.session.get({ streams: {} });
    change(streams);
    await chrome.storage.session.set({ streams });
  });
  return saving;
}

chrome.webRequest.onHeadersReceived.addListener(
  (d) => {
    if (d.tabId < 0) return;
    if (d.type === "main_frame") {
      void update((s) => delete s[d.tabId]);
      return;
    }
    const type = d.responseHeaders?.find((h) => h.name.toLowerCase() === "content-type")?.value;
    if (!streamKind(d.url, type)) return;
    void update((s) => {
      s[d.tabId] = [...new Set([...(s[d.tabId] ?? []), d.url])].slice(0, 20);
    });
  },
  { urls: ["http://*/*", "https://*/*"] },
  ["responseHeaders"],
);
chrome.tabs.onRemoved.addListener((id) => void update((s) => delete s[id]));

/** Finds what a player offers: the page first, then streams it loaded, then the plain file. */
async function findVideo({ page, file, loaded }, tab) {
  await saving;
  const { streams } = await chrome.storage.session.get({ streams: {} });
  const pages = [...new Set([page, tab.url])].map((url) => ({ url, referer: null }));
  // The first stream a player loads is normally the master list with every quality.
  const urls = [...new Set([...loaded, ...(streams[tab.id] ?? [])])];
  const seen = urls.slice(0, 3).map((url) => ({ url, referer: page }));
  let problem = null;
  const look = async (c) => {
    try {
      const cookies = await videoCookies(c.url, c.referer);
      const src = { ...c, user_agent: navigator.userAgent, cookies };
      const video = await ask({ type: "inspect", source: src });
      const title = seen.includes(c) ? tab.title || video.title : video.title;
      return { ...video, title, source: { ...src, title } };
    } catch (e) {
      // "Protected" explains more than a later "nothing found".
      if (!problem || /DRM/.test(e.message)) problem = e;
      return null;
    }
  };
  // Streams answer almost at once, so the slower page lookup runs only without them.
  for (const group of [seen, pages]) {
    const found = (await Promise.all(group.map(look))).filter(Boolean);
    found.sort((a, b) => b.choices.length - a.choices.length);
    if (found.length) return found[0];
  }
  if (file) {
    const src = await source(file, page);
    return { title: tab.title, source: src, choices: [{ format: null, label: "Original file", size: null }] };
  }
  throw problem;
}

const handlers = {
  find: async (m, sender) => {
    const { source, ...video } = await findVideo(m, sender.tab);
    const ticket = crypto.randomUUID();
    await chrome.storage.session.set({ [`video-${ticket}`]: source });
    return { ...video, ticket };
  },
  get: async (m) => {
    const key = `video-${m.ticket}`;
    const saved = (await chrome.storage.session.get(key))[key];
    if (!saved) throw new Error("Please press the video button again.");
    const src = { ...saved, format: m.format };
    await ask({ type: "download", source: src });
    await flash(true);
  },
  links: async (m) => {
    for (const url of m.urls) await send(url, m.page);
  },
  status: async () => {
    await refresh();
    await ask({ type: "exclusions" });
  },
};

chrome.runtime.onMessage.addListener((m, sender, reply) => {
  const handler = Object.hasOwn(handlers, m.type) ? handlers[m.type] : null;
  if (!handler) return;
  handler(m, sender).then(
    (result) => reply({ result }),
    (e) => reply({ error: e.message }),
  );
  return true;
});

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    const add = (id, title, contexts) => chrome.contextMenus.create({ id, title, contexts });
    add("one", "Download with SwiftGet", ["link", "image", "video", "audio"]);
    add("selected", "Download selected links with SwiftGet", ["selection"]);
    add("all", "Download all links with SwiftGet", ["page"]);
  });
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId === "one") {
    await send(info.linkUrl || info.srcUrl, info.pageUrl).catch(() => {});
    return;
  }
  await pickLinks(tab, info.menuItemId === "selected");
});

async function pickLinks(tab, selectedOnly) {
  const [{ result }] = await chrome.scripting.executeScript({
    target: { tabId: tab.id },
    args: [selectedOnly],
    func: (only) => {
      const selection = getSelection();
      const links = [...document.links].filter((a) => !only || selection.containsNode(a, true));
      return links.map((a) => ({ url: a.href, text: a.textContent.trim().slice(0, 120) }));
    },
  });
  const seen = new Set();
  const links = result.filter((l) => /^(https?|ftp):/.test(l.url) && !seen.has(l.url) && seen.add(l.url));
  await chrome.storage.session.set({ picked: { page: tab.url, links } });
  await chrome.tabs.create({ url: "links.html", openerTabId: tab.id });
}

chrome.runtime.onStartup.addListener(refresh);
void refresh();

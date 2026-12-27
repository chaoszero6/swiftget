// Puts a download button over every video large enough to be a real player.
(() => {
  const buttons = new Map();
  let excluded = false;

  const host = document.createElement("div");
  host.style.cssText = "position:fixed;inset:0;z-index:2147483647;pointer-events:none;";
  // Closed, so the page cannot read or press our controls.
  const root = host.attachShadow({ mode: "closed" });
  const style = document.createElement("style");
  style.textContent = `
    .box { position: fixed; pointer-events: auto; font: 13px/1.4 system-ui, sans-serif; text-align: left; }
    .ribbon { display: flex; width: max-content; border-radius: 8px; overflow: hidden; box-shadow: 0 2px 10px #0005; }
    .ribbon button { border-radius: 0; }
    .ribbon .close { padding: 7px 10px; border-left: 1px solid #ffffff40; }
    button { font: inherit; cursor: pointer; border: 0; color: #fff; background: #0b6b57; padding: 7px 11px; border-radius: 6px; }
    button:hover, button:focus-visible { background: #095444; outline: 2px solid #9fe3cf; }
    .menu { margin-top: 4px; min-width: 210px; max-height: 260px; overflow: auto; background: #fff; color: #1b211f;
            border-radius: 6px; box-shadow: 0 4px 18px #0006; padding: 4px; }
    .menu button { display: flex; justify-content: space-between; gap: 16px; width: 100%; background: none; color: inherit; }
    .menu button:hover, .menu button:focus-visible { background: #e4f1ed; }
    .menu p { margin: 8px 10px; max-width: 260px; }
    small { color: #5a6562; }`;
  root.append(style);

  function megabytes(n) {
    return n >= 1e9 ? `${(n / 1073741824).toFixed(1)} GB` : `${Math.max(0.1, n / 1048576).toFixed(1)} MB`;
  }

  async function ask(message) {
    const answer = await chrome.runtime.sendMessage(message);
    if (answer?.error) throw new Error(answer.error);
    return answer?.result;
  }

  // Remembered for a while, and started as soon as the pointer reaches the button.
  const answers = new Map();
  function find(video) {
    const file = /^https?:/.test(video.currentSrc) ? video.currentSrc : null;
    const key = `${location.href} ${video.currentSrc}`;
    const old = answers.get(key);
    if (old && Date.now() - old.at < 300_000) return old.answer;
    // Also covers streams loaded before the plugin was watching this tab.
    const loaded = performance
      .getEntriesByType("resource")
      .map((e) => e.name)
      .filter((u) => /^https?:[^?#]*\.(m3u8|mpd)([?#]|$)/i.test(u));
    const answer = ask({ type: "find", page: location.href, file, loaded: loaded.slice(0, 20) });
    answers.set(key, { at: Date.now(), answer });
    answer.catch(() => answers.delete(key));
    return answer;
  }

  // Videos whose button was closed, with the page it was closed on.
  const closed = new WeakMap();
  const closeMenus = () => root.querySelectorAll(".menu").forEach((m) => (m.hidden = true));

  function create(video) {
    const box = document.createElement("div");
    box.className = "box";
    const main = document.createElement("button");
    main.textContent = "Download this video";
    const menu = document.createElement("div");
    menu.className = "menu";
    menu.hidden = true;
    const say = (text) => {
      const p = document.createElement("p");
      p.textContent = text;
      menu.replaceChildren(p);
      menu.hidden = false;
    };
    main.addEventListener("click", async () => {
      if (!menu.hidden) {
        menu.hidden = true;
        return;
      }
      say("Finding available qualities…");
      try {
        const found = await find(video);
        menu.replaceChildren(
          ...found.choices.map((c) => {
            const b = document.createElement("button");
            const size = document.createElement("small");
            size.textContent = c.size ? `about ${megabytes(c.size)}` : "";
            b.append(c.label, size);
            b.addEventListener("click", async () => {
              try {
                await ask({ type: "get", ticket: found.ticket, format: c.format });
                say(`${c.label} was sent to SwiftGet.`);
              } catch (e) {
                say(e.message);
              }
            });
            return b;
          }),
        );
      } catch (e) {
        say(e.message);
      }
    });
    main.addEventListener("pointerenter", () => void find(video).catch(() => {}));
    const close = document.createElement("button");
    close.className = "close";
    close.textContent = "✕";
    close.title = "Hide until this page is reloaded";
    close.setAttribute("aria-label", close.title);
    close.addEventListener("click", () => {
      closed.set(video, location.href);
      place();
    });
    const ribbon = document.createElement("div");
    ribbon.className = "ribbon";
    ribbon.append(main, close);
    box.append(ribbon, menu);
    root.append(box);
    return box;
  }

  function place() {
    const videos = excluded ? [] : [...document.querySelectorAll("video")];
    for (const [video, box] of buttons) {
      if (!videos.includes(video)) {
        box.remove();
        buttons.delete(video);
      }
    }
    if (videos.length && !host.isConnected) document.documentElement.append(host);
    for (const video of videos) {
      const r = video.getBoundingClientRect();
      const visible = closed.get(video) !== location.href && r.width >= 200 && r.height >= 110 && r.bottom > 0 && r.top < innerHeight;
      if (visible && !buttons.has(video)) buttons.set(video, create(video));
      const box = buttons.get(video);
      if (!box) continue;
      box.hidden = !visible;
      box.style.display = visible ? "" : "none";
      box.style.top = `${Math.max(8, r.top + 8)}px`;
      box.style.left = `${Math.max(8, r.left + 8)}px`;
    }
  }

  async function readExclusions() {
    const { exclusions } = await chrome.storage.local.get("exclusions");
    const name = location.hostname.toLowerCase();
    excluded = (exclusions?.video_sites ?? []).some((s) => name === s || name.endsWith(`.${s}`));
    place();
  }

  chrome.storage.onChanged.addListener((c, area) => {
    if (area === "local" && c.exclusions) void readExclusions();
  });
  // Our own clicks are reported as coming from `host`.
  addEventListener("pointerdown", (e) => e.target !== host && closeMenus(), { capture: true });
  addEventListener("keydown", (e) => e.key === "Escape" && closeMenus(), { capture: true });
  addEventListener("blur", closeMenus);
  addEventListener("scroll", place, { passive: true, capture: true });
  addEventListener("resize", place);
  setInterval(() => document.visibilityState === "visible" && place(), 1000);
  void readExclusions();
})();

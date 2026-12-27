// Runs inside the test container; see run.sh.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";

const root = process.cwd();
const home = process.env.HOME;
const app = path.join(root, "target/desktop/debug/swiftget-desktop");
const data = path.join(home, ".local/share/app.swiftget.desktop");
const www = path.join(home, "www");
const config = path.join(home, ".config/chromium");
for (const d of [www, config]) fs.mkdirSync(d, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, f, ms = 15000) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try {
      const v = await f();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    await sleep(100);
  }
  throw new Error(`timed out: ${what}${last ? ` (${last.message})` : ""}`);
}

// --- a site with a file behind a cookie, and a player with two resolutions
const zip = Buffer.alloc(3_000_000, "swiftget");
execFileSync("ffmpeg", (
  "-v error -f lavfi -i testsrc2=s=640x360:r=10:d=4 -f lavfi -i sine=d=4 " +
  "-filter_complex [0:v]split[a][b0];[b0]scale=320:180[b] -map [a] -map [b] -map 1:a " +
  "-c:v libx264 -preset ultrafast -g 10 -c:a aac -b:v:0 400k -b:v:1 100k " +
  "-f hls -hls_time 1 -hls_playlist_type vod -master_pl_name master.m3u8 -var_stream_map"
).split(" ").concat("v:0,agroup:s v:1,agroup:s a:0,agroup:s,default:yes", "s%v.m3u8"), { cwd: www });
const page = `<!doctype html><title>Test clip</title><body style="margin:0">
<video id=v width=640 height=360 style="background:#234;display:block"></video>
<a id=file href="/private.zip" download>file</a><script>fetch("/master.m3u8")</script>`;
let refused = 0;
const server = http.createServer((q, r) => {
  const name = new URL(q.url, "http://x").pathname;
  if (name === "/") return r.setHeader("set-cookie", "session=abc; HttpOnly").setHeader("content-type", "text/html").end(page);
  if (name === "/private.zip") {
    if (!/session=abc/.test(q.headers.cookie ?? "")) return refused++, r.writeHead(403).end();
    r.setHeader("content-disposition", 'attachment; filename="private.zip"');
    const m = /bytes=(\d+)-(\d*)/.exec(q.headers.range ?? "");
    if (!m) return r.setHeader("content-length", zip.length).end(zip);
    const from = +m[1], to = m[2] ? Math.min(+m[2], zip.length - 1) : zip.length - 1;
    return r.writeHead(206, { "content-range": `bytes ${from}-${to}/${zip.length}`, "content-length": to - from + 1 }).end(zip.subarray(from, to + 1));
  }
  if (!/session=abc/.test(q.headers.cookie ?? "")) return r.writeHead(403).end();
  const f = path.join(www, name === "/play" ? "master.m3u8" : path.basename(name));
  if (!fs.existsSync(f)) return r.writeHead(404).end();
  r.setHeader("content-type", /m3u8$/.test(f) ? "application/vnd.apple.mpegurl" : "video/mp2t").end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(8080, "127.0.0.1", r));
const site = "http://127.0.0.1:8080/";

// --- first launch registers the app with the browser
const log = fs.openSync("/out/app.log", "w");
const startApp = () => spawn(app, [], { stdio: ["ignore", log, log] });
let running = startApp();
const manifest = path.join(config, "NativeMessagingHosts/app.swiftget.host.json");
await until("app registers with the browser", () => fs.existsSync(manifest) && fs.existsSync(path.join(data, "bridge.json")));
console.log("ok  app registers itself with the browser");
const profile = path.join(home, "profile");
fs.mkdirSync(profile);
fs.symlinkSync(path.dirname(manifest), path.join(profile, "NativeMessagingHosts"));

const chrome = spawn("chromium", [
  "--no-sandbox", "--no-first-run", "--disable-gpu", "--remote-debugging-port=9333", `--user-data-dir=${profile}`,
  "--disable-features=DisableLoadExtensionCommandLineSwitch", `--load-extension=${root}/extension`,
  "--window-size=1000,700", "--window-position=0,0", site,
], { stdio: ["ignore", fs.openSync("/out/chromium.log", "w"), fs.openSync("/out/chromium.log", "a")] });

const targets = async () => (await fetch("http://127.0.0.1:9333/json")).json();
async function attach(find) {
  const t = await until("browser target", async () => (await targets()).find(find), 20000);
  const ws = new WebSocket(t.webSocketDebuggerUrl);
  await new Promise((ok, no) => ((ws.onopen = ok), (ws.onerror = no)));
  let id = 0;
  const pending = new Map();
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    pending.get(m.id)?.(m);
  };
  const call = (method, params = {}) =>
    new Promise((ok, no) => {
      pending.set(++id, (m) => (m.error ? no(new Error(m.error.message)) : ok(m.result)));
      ws.send(JSON.stringify({ id, method, params }));
    });
  const run = async (expression) => {
    const r = await call("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? "script failed");
    return r.result.value;
  };
  return { call, run, close: () => ws.close() };
}
const click = async (t, x, y) => {
  for (const type of ["mousePressed", "mouseReleased"]) {
    await t.call("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
  }
};
const shot = async (t, name) => fs.writeFileSync(`/out/${name}.png`, Buffer.from((await t.call("Page.captureScreenshot")).data, "base64"));
const list = () => JSON.parse(execFileSync("python3", ["-c", `
import json, sqlite3, sys
c = sqlite3.connect("file:" + sys.argv[1] + "?mode=ro", uri=True)
print(json.dumps([dict(zip(("target", "status", "error"), r)) for r in c.execute("SELECT target,status,error FROM downloads ORDER BY id")]))
`, path.join(data, "downloads.db")]).toString());

let failed = false;
try {
  const tab = await attach((t) => t.type === "page" && t.url === site);
  await until("page is ready", () => tab.run("document.readyState === 'complete'"));
  await sleep(1500); // the content script checks for players once a second

  await tab.run("document.getElementById('file').click()");
  const file = await until("caught download finishes", () => list().find((d) => d.status === "done"));
  assert.ok(fs.readFileSync(file.target).equals(zip));
  assert.equal(refused, 0, "the sign-in cookie was not passed on");
  console.log("ok  a clicked download goes to the app, with its sign-in cookie");

  const worker = await attach((t) => t.type === "service_worker" && t.url.includes("aopojgcmgmldckoncdolianpnpaekiee"));
  await tab.run("fetch('/play').then((r) => r.text()).then(() => true)");
  await until("a stream without a telling name is noticed", async () =>
    (await worker.run("chrome.storage.session.get('streams').then((s) => JSON.stringify(s))")).includes("/play"), 5000);
  console.log("ok  streams are recognised by type as well as by name");

  await tab.call("Input.dispatchMouseEvent", { type: "mouseMoved", x: 60, y: 24 });
  await click(tab, 60, 24);
  await sleep(700);
  await shot(tab, "qualities");
  await click(tab, 800, 500);
  await sleep(200);
  await shot(tab, "outside");
  const same0 = list().length;
  await click(tab, 60, 66);
  await sleep(500);
  assert.equal(list().length, same0, "the menu stayed open after a click outside");
  console.log("ok  the menu closes on a click outside");
  await click(tab, 60, 24);
  await sleep(200);
  const before = list().length;
  // The menu is private to the plugin, so choose the first entry by position once it is filled.
  await until("a quality is chosen", async () => {
    await click(tab, 60, 66);
    await sleep(400);
    return list().length > before;
  }, 12000);
  await shot(tab, "menu");
  const video = await until("video finishes", () => {
    const d = list()[before];
    if (d.status === "failed") throw new Error(d.error);
    return d.status === "done" && d;
  }, 30000);
  const info = execFileSync("ffprobe", ["-v", "error", "-show_entries", "stream=codec_type,height", "-of", "csv=p=0", video.target]).toString();
  assert.match(info, /video,360/);
  assert.match(info, /audio/);
  assert.match(path.basename(video.target), /^Test clip \[360p\]/);
  console.log("ok  the video button offers 360p behind a sign-in and saves it with sound:", path.basename(video.target));

  await click(tab, 800, 500);
  await click(tab, 175, 24);
  await sleep(300);
  await shot(tab, "closed");
  const same1 = list().length;
  await click(tab, 60, 24);
  await sleep(700);
  await click(tab, 60, 66);
  await sleep(500);
  assert.equal(list().length, same1, "the closed button still worked");
  await tab.call("Page.reload");
  await sleep(2500);
  await shot(tab, "reloaded");
  console.log("ok  the button can be closed, and returns after a reload");

  // Close the app, exclude the site, and let the plugin start the app again by itself.
  running.kill();
  await new Promise((r) => running.once("exit", r));
  execFileSync("python3", ["-c", `
import json, sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("INSERT OR REPLACE INTO settings VALUES('exclusions',?)", [json.dumps({"video_sites": ["127.0.0.1"], "download_sites": [], "file_types": []})])
c.commit()`, path.join(data, "downloads.db")]);
  await fetch("http://127.0.0.1:9333/json/new?chrome-extension://aopojgcmgmldckoncdolianpnpaekiee/popup.html", { method: "PUT" });
  const popup = await attach((t) => t.type === "page" && t.url.endsWith("popup.html"));
  await until("plugin restarts the app", () => popup.run("document.getElementById('state').textContent === 'Connected to the app.'"));
  await until("plugin reads the exclusion", async () =>
    (await popup.run("chrome.storage.local.get('exclusions').then((s) => JSON.stringify(s))")).includes("127.0.0.1"), 5000);
  await tab.call("Page.bringToFront");
  console.log("ok  the plugin starts the app when it is closed");
  await sleep(1500);
  const layer = "[...document.documentElement.children].find((e) => e.style.zIndex === '2147483647')";
  const same = list().length;
  await click(tab, 60, 24);
  await sleep(1500);
  await click(tab, 60, 66);
  await sleep(500);
  await shot(tab, "excluded");
  assert.ok(await tab.run(`!!${layer}`));
  assert.equal(list().length, same, "the button still worked on an excluded site");
  console.log("ok  an excluded site has no video button (see excluded.png)");
} catch (e) {
  failed = true;
  console.log("FAILED", e.message);
  try {
    console.log(JSON.stringify(list()));
    const tab = await attach((t) => t.type === "page");
    await shot(tab, "failure");
    console.log((await targets()).map((t) => `${t.type} ${t.url}`).join("\n"));
  } catch {}
}
chrome.kill();
running.kill();
process.exit(failed ? 1 : 0);

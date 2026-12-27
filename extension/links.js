const $ = (id) => document.getElementById(id);
const { picked } = await chrome.storage.session.get({ picked: { page: "", links: [] } });

const rows = picked.links.map((l) => {
  const li = document.createElement("li");
  const label = document.createElement("label");
  const box = document.createElement("input");
  box.type = "checkbox";
  const url = document.createElement("small");
  url.textContent = l.url;
  label.append(box, l.text || l.url, url);
  li.append(label);
  return { li, box, url: l.url, text: `${l.text} ${l.url}`.toLowerCase() };
});
$("list").append(...rows.map((r) => r.li));

const count = () => {
  $("state").textContent = `${rows.filter((r) => r.box.checked).length} of ${rows.length} selected`;
};
$("filter").addEventListener("input", () => {
  const f = $("filter").value.toLowerCase();
  for (const r of rows) r.li.hidden = !r.text.includes(f);
});
$("toggle").addEventListener("click", () => {
  const shown = rows.filter((r) => !r.li.hidden);
  const on = !shown.every((r) => r.box.checked);
  for (const r of shown) r.box.checked = on;
  count();
});
$("list").addEventListener("change", count);
$("go").addEventListener("click", async () => {
  const urls = rows.filter((r) => r.box.checked).map((r) => r.url);
  if (!urls.length) return;
  const answer = await chrome.runtime.sendMessage({ type: "links", urls, page: picked.page });
  $("state").textContent = answer.error ?? `${urls.length} sent to SwiftGet.`;
});
count();

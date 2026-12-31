// Opens the page through a WebDriver server and prints what it posts.
//   node webdriver.mjs <root> <driver port> <capabilities JSON>
import { serve } from "./serve.mjs";
const [root, port, caps] = process.argv.slice(2);
const wd = async (method, path, body) => {
  const r = await fetch(`http://127.0.0.1:${port}${path}`, { method, headers: { "content-type": "application/json" }, body: body && JSON.stringify(body) });
  const j = await r.json(); if (!r.ok) throw new Error(JSON.stringify(j)); return j.value;
};
const s = await serve(root);
const { sessionId, capabilities: c } = await wd("POST", "/session", { capabilities: { alwaysMatch: JSON.parse(caps) } });
let code = 1;
try {
  console.log("BROWSER", c.browserName, c.browserVersion, c.platformName, JSON.stringify(c["safari:platformVersion"] ?? ""));
  await wd("POST", `/session/${sessionId}/url`, { url: `http://127.0.0.1:${s.port}/` });
  const r = await Promise.race([s.next.result, new Promise((r) => setTimeout(r, 240000))]);
  if (!r) console.log("TIMEOUT", await wd("POST", `/session/${sessionId}/execute/sync`, { script: "return document.querySelector('#log').textContent", args: [] }));
  else {
    console.log(r.ua);
    for (const [k, v] of Object.entries(r.steps)) console.log("STEP", k, "|", v, "|", r.ms[k], "ms |", r.digests[k] ?? "");
    code = Object.values(r.steps).every((v) => v === "ok") ? 0 : 1;
  }
} finally { await wd("DELETE", `/session/${sessionId}`).catch(() => {}); }
process.exit(code);

// Opens each page in the booted simulator's Safari and prints what it posts.
import { execFileSync } from "node:child_process";
import { serve } from "./serve.mjs";
const [root, ...pages] = process.argv.slice(2); let bad = 0;
const s = await serve(root);
for (const page of pages) {
  s.reset(); let r;
  for (let i = 0; i < 3 && !r; i++) {
    try { execFileSync("xcrun", ["simctl", "openurl", "booted", `http://127.0.0.1:${s.port}/${page}`], { stdio: "inherit", timeout: 90000 }); } catch (e) { console.log(String(e)); continue; }
    r = await Promise.race([s.next.result, new Promise((r) => setTimeout(r, 150000))]);
  }
  if (!r) { console.log(page, "TIMEOUT"); bad++; continue; }
  console.log("PAGE", page, r.ua);
  for (const [k, v] of Object.entries(r.steps)) { console.log("STEP", k, "|", v, "|", r.digests?.[k] ?? ""); if (!v.startsWith("ok")) bad++; }
}
process.exit(bad ? 1 : 0);

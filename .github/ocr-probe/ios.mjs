// Opens the page in the booted iOS simulator's Safari and prints what it posts.
import { execFileSync } from "node:child_process";
import { serve } from "./serve.mjs";
const s = await serve(process.argv[2]);
let r;
for (let i = 0; i < 3 && !r; i++) {
  try { execFileSync("xcrun", ["simctl", "openurl", "booted", `http://127.0.0.1:${s.port}/`], { stdio: "inherit", timeout: 60000 }); } catch (e) { console.log(String(e)); continue; }
  r = await Promise.race([s.next.result, new Promise((r) => setTimeout(r, 150000))]);
}
if (!r) { console.log("TIMEOUT"); process.exit(1); }
console.log("BROWSER", r.ua);
for (const [k, v] of Object.entries(r.steps)) console.log("STEP", k, "|", v, "|", r.ms[k], "ms |", r.digests[k] ?? "");
process.exit(Object.values(r.steps).every((v) => v === "ok") ? 0 : 1);

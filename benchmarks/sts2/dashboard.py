#!/usr/bin/env python3
"""A small live dashboard for an STS2 training run.

    python3 benchmarks/sts2/dashboard.py RUN_DIR [--host HOST] [--port PORT] [--unit UNIT]

Serves one page with the run's progress, the win rate per ascension over the
whole run, and the current curriculum mix. It reads RUN_DIR/metrics.jsonl,
RUN_DIR/curriculum.json and RUN_DIR.log, and only ever reads them.
"""

import argparse
import json
import os
import sqlite3
import re
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIN = 100  # updates per plotted point
WINDOW = 1000  # updates behind the "current" win rates, as in curriculum.py
LEVELS = list(range(11))


class Run:
    def __init__(self, run_dir, unit, parity_dir=None, autofix_dir=None):
        self.autofix_dir = autofix_dir
        self.parity_dir = parity_dir
        self.run_dir = run_dir.rstrip("/")
        self.unit = unit
        self.lock = threading.Lock()
        self.offset = 0
        self.rows = []  # one compact tuple per update

    def _read_new(self):
        path = os.path.join(self.run_dir, "metrics.jsonl")
        with open(path, "rb") as f:
            f.seek(self.offset)
            data = f.read()
        end = data.rfind(b"\n")
        if end < 0:
            return
        self.offset += end + 1
        for line in data[:end].split(b"\n"):
            try:
                d = json.loads(line)
            except ValueError:
                continue
            per = {}
            for key, v in d.get("by_settings", {}).items():
                try:
                    parts = dict(part.split("=", 1) for part in key.split(","))
                    level = int(parts["ascension"])
                except (ValueError, KeyError):
                    continue
                n = v.get("n", 0)
                for slot in (level, parts.get("character", "").strip('"')):
                    if slot != "":
                        old = per.get(slot, (0, 0.0))
                        per[slot] = (old[0] + n, old[1] + v.get("win_rate", 0.0) * n)
            self.rows.append((
                d.get("version", 0),
                d.get("games_total", 0),
                d.get("time", 0.0),
                d.get("trained_steps_per_s", 0.0),
                d.get("scalars", {}).get("floor", 0.0),
                d.get("games", 0),
                per,
            ))

    @staticmethod
    def _rates(rows, keys=LEVELS):
        out = {}
        for a in keys:
            n = sum(r[6].get(a, (0, 0))[0] for r in rows)
            w = sum(r[6].get(a, (0, 0))[1] for r in rows)
            out[a] = {"n": n, "rate": (w / n) if n else None}
        return out

    def _log_facts(self):
        mix, exits = None, []
        try:
            with open(self.run_dir + ".log", errors="replace") as f:
                prev = ""
                for line in f:
                    line = line.strip()
                    if line.startswith("curriculum "):
                        m = re.search(r"(\[[\d,\s]+\])\s*$", line)
                        if m:
                            mix = json.loads(m.group(1))
                    elif line.startswith("trainer exited at "):
                        exits.append({"when": line[len("trainer exited at "):], "why": prev[:160]})
                    elif line and "trained steps/s" not in line:
                        prev = line
        except OSError:
            pass
        return mix, exits

    def _parity(self):
        d = self.parity_dir
        if not d or not os.path.isdir(d):
            return None
        history = []
        try:
            with open(os.path.join(d, "history.jsonl")) as f:
                history = [json.loads(line) for line in f if line.strip()]
        except (OSError, ValueError):
            pass
        total = {a: {"act1": 0, "act2": 0, "act3": 0, "won": 0} for a in LEVELS}
        for h in history:
            for a, cells in h.get("matched_grid", {}).items():
                for k, v in cells.items():
                    total[int(a)][k] += v
        latest = running = None
        if history:
            try:
                with open(os.path.join(d, history[-1]["tag"], "summary.json")) as f:
                    latest = json.load(f)
            except (OSError, ValueError):
                latest = history[-1]
        try:
            with open(os.path.join(d, "running.json")) as f:
                running = json.load(f)
        except (OSError, ValueError):
            pass
        keep = ("tag", "time", "version", "verified", "matched", "mismatched", "unsupported",
                "wins_verified", "wins_mismatched", "past_verified", "past_mismatched", "alarm")
        fixes = []
        if self.autofix_dir:
            try:
                db = sqlite3.connect("file:" + os.path.join(self.autofix_dir, "issues.db") + "?mode=ro", uri=True)
                rows = db.execute("SELECT id, kind, status, reason, games, fixed, started FROM issues "
                                  "ORDER BY started DESC LIMIT 30").fetchall()
                db.close()
                keys = ("id", "kind", "status", "reason", "games", "fixed", "started")
                fixes = [dict(zip(keys, r)) for r in reversed(rows)]
            except sqlite3.Error:
                pass
        return {"latest": latest, "running": running, "coverage": total, "fixes": fixes,
                "history": [{k: h.get(k) for k in keep} for h in history[-12:]]}

    def snapshot(self):
        with self.lock:
            self._read_new()
            rows = self.rows
            if not rows:
                return {"empty": True}
            bins = []
            for i in range(0, len(rows) - BIN + 1, BIN):  # full bins only: a partial one is mostly noise
                chunk = rows[i:i + BIN]
                games = sum(r[5] for r in chunk) or 1
                bins.append({
                    "games": chunk[-1][1],
                    "version": chunk[-1][0],
                    "floor": sum(r[4] * r[5] for r in chunk) / games,
                    "rates": {a: v["rate"] for a, v in self._rates(chunk).items()},
                    "n": {a: v["n"] for a, v in self._rates(chunk).items()},
                })
            last = rows[-1]
            recent = rows[-20:]
            current = self._rates(rows[-WINDOW:])
            names = sorted({k for r in rows[-WINDOW:] for k in r[6] if isinstance(k, str)})
            characters = self._rates(rows[-WINDOW:], names)
        mix, exits = self._log_facts()
        try:
            with open(os.path.join(self.run_dir, "curriculum.json")) as f:
                frontier = json.load(f).get("frontier")
        except (OSError, ValueError):
            frontier = None
        try:
            active = subprocess.run(["systemctl", "--user", "is-active", self.unit],
                                    capture_output=True, text=True, timeout=5).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            active = "unknown"
        try:
            with open(os.path.join(self.run_dir, "STOP")) as f:
                stop = f.read().strip() or "stop requested"
        except OSError:
            stop = None
        shares = {a: (mix.count(a) / len(mix) if mix else None) for a in LEVELS}
        return {
            "now": time.time(),
            "version": last[0],
            "games": last[1],
            "last_update": last[2],
            "steps_per_s": sum(r[3] for r in recent) / len(recent),
            "games_per_hour": (recent[-1][1] - recent[0][1]) / max(recent[-1][2] - recent[0][2], 1) * 3600,
            "floor": sum(r[4] for r in recent) / len(recent),
            "service": active,
            "stop": stop,
            "parity": self._parity(),
            "frontier": frontier,
            "current": current,
            "characters": characters,
            "shares": shares,
            "exits": exits[-5:],
            "exit_count": len(exits),
            "bins": bins,
            "bin_updates": BIN,
            "window": WINDOW,
        }


PAGE = r"""<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>STS2 training</title>
<style>
:root{--plane:#f9f9f9;--surface:#fff;--ink:#191919;--ink2:#666;--grid:#e6e6e6;--line:#257de0;--good:#0aac23;--crit:#dc3c3d;--warn:#fbb315}
@media (prefers-color-scheme:dark){:root{--plane:#0b0b0b;--surface:#191919;--ink:#efefef;--ink2:#9c9c9c;--grid:#303030;--line:#338ced}}
*{box-sizing:border-box}
body{margin:0;background:var(--plane);color:var(--ink);font:15px/1.4 system-ui,sans-serif;padding:14px;max-width:1100px;margin:auto}
h1{font-size:19px;margin:0 0 2px}h2{font-size:15px;margin:22px 0 8px}
.sub{color:var(--ink2);font-size:13px;margin-bottom:12px}
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:8px}
.tile,.panel,.card{background:var(--surface);border-radius:10px;padding:10px 12px}
.tile .k{color:var(--ink2);font-size:12px}.tile .v{font-size:22px;font-weight:600;font-variant-numeric:tabular-nums}
.tile .s{color:var(--ink2);font-size:12px}
.dot{display:inline-block;width:9px;height:9px;border-radius:50%;margin-right:6px}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(165px,1fr));gap:8px}
.panel{position:relative;padding-bottom:6px}
.panel .h{display:flex;justify-content:space-between;align-items:baseline}
.panel .a{font-weight:600}.panel .r{font-variant-numeric:tabular-nums;font-weight:600}
.panel .m{color:var(--ink2);font-size:11.5px}
svg{display:block;width:100%;height:auto;touch-action:pan-y}
svg text{fill:var(--ink2);font-size:10px}
.tip{position:absolute;pointer-events:none;background:var(--ink);color:var(--surface);font-size:12px;padding:4px 7px;border-radius:6px;white-space:nowrap;display:none;z-index:2}
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}
th,td{text-align:right;padding:5px 8px;border-bottom:1px solid var(--grid)}
th:first-child,td:first-child{text-align:left}th{color:var(--ink2);font-weight:500;font-size:12.5px}
.card{overflow-x:auto}.thin{color:var(--ink2)}.thin::after{content:" thin";font-size:11px}
.alarm{background:var(--surface);border-left:4px solid var(--crit);border-radius:10px;padding:10px 12px;margin-bottom:8px}
.fld{font-family:ui-monospace,monospace;font-size:12px}.ex{font-size:13px;margin:4px 0}.ex span{color:var(--ink2)}
</style></head><body>
<h1>STS2 training</h1><div class="sub" id="sub">Loading…</div>
<div class="tiles" id="tiles"></div>
<h2>Win rate by ascension over the run</h2>
<div class="sub" id="chartsub"></div>
<div class="grid" id="grid"></div>
<h2>Now</h2><div class="card"><table id="tbl"></table></div>
<div id="chars"></div>
<h2>Trainer restarts</h2><div class="card" id="exits"></div>
<h2>Parity with the real game</h2><div class="sub" id="psub"></div>
<div id="palarm"></div><div class="tiles" id="ptiles"></div>
<h2>Verified games by how far they got</h2>
<div class="sub">Games that matched the real game from start to finish, all cycles added up. Cells under 50 are marked thin.</div>
<div class="card"><table id="pcov"></table></div>
<h2>Differences in the last cycle</h2><div class="card" id="pmis"></div>
<h2>Automatic fixes</h2><div class="sub">One agent per kind of difference. A fix is merged only if it builds, passes the tests, fixes its game, and breaks no other game of the cycle.</div>
<div class="card"><table id="pfix"></table></div>
<h2>Recent cycles</h2><div class="card"><table id="phist"></table></div>
<script>
const $=id=>document.getElementById(id);
const pct=(x,d=1)=>x==null?"–":(100*x).toFixed(d)+"%";
const M=x=>(x/1e6).toFixed(2)+"M";
const ago=s=>s<90?Math.round(s)+"s ago":s<5400?Math.round(s/60)+" min ago":(s/3600).toFixed(1)+" h ago";
function tile(k,v,s){return `<div class="tile"><div class="k">${k}</div><div class="v">${v}</div><div class="s">${s||""}</div></div>`}
function niceMax(x){const steps=[.02,.05,.1,.2,.3,.5,.75,1];return steps.find(s=>s>=x)||1}
function panel(d,a,ymax){
  const W=220,H=96,L=4,R=6,T=6,B=14,pw=W-L-R,ph=H-T-B,gmax=d.games;
  const pts=d.bins.filter(b=>b.rates[a]!=null).map(b=>({g:b.games,r:b.rates[a],n:b.n[a],
    x:L+pw*b.games/gmax,y:T+ph*(1-Math.min(b.rates[a],ymax)/ymax)}));
  const path=pts.map((p,i)=>(i?"L":"M")+p.x.toFixed(1)+" "+p.y.toFixed(1)).join("");
  const end=pts[pts.length-1],cur=d.current[a],sh=d.shares[a];
  const el=document.createElement("div");el.className="panel";
  el.innerHTML=`<div class="h"><span class="a">A${a}${d.frontier===a?" · frontier":""}</span><span class="r">${pct(cur.rate,cur.rate>=.1?1:2)}</span></div>
  <div class="m">${sh==null?"":pct(sh)+" of games"}</div>
  <svg viewBox="0 0 ${W} ${H}" role="img" aria-label="A${a} win rate over games played">
   <line x1="${L}" x2="${W-R}" y1="${T}" y2="${T}" stroke="var(--grid)"/>
   <line x1="${L}" x2="${W-R}" y1="${T+ph/2}" y2="${T+ph/2}" stroke="var(--grid)"/>
   <line x1="${L}" x2="${W-R}" y1="${T+ph}" y2="${T+ph}" stroke="var(--grid)"/>
   <text x="${L}" y="${T+9}">${pct(ymax,0)}</text>
   <text x="${L}" y="${H-3}">0</text><text x="${W-R}" y="${H-3}" text-anchor="end">${M(gmax)} games</text>
   <path d="${path}" fill="none" stroke="var(--line)" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>
   ${end?`<circle cx="${end.x}" cy="${end.y}" r="4" fill="var(--line)" stroke="var(--surface)" stroke-width="2"/>`:""}
   <line class="ch" y1="${T}" y2="${T+ph}" stroke="var(--ink2)" stroke-width="1" visibility="hidden"/>
   <circle class="cd" r="4" fill="var(--line)" stroke="var(--surface)" stroke-width="2" visibility="hidden"/>
  </svg><div class="tip"></div>`;
  const svg=el.querySelector("svg"),tip=el.querySelector(".tip"),ch=el.querySelector(".ch"),cd=el.querySelector(".cd");
  const move=e=>{if(!pts.length)return;const b=svg.getBoundingClientRect(),x=(e.clientX-b.left)/b.width*W;
    let p=pts[0];for(const q of pts)if(Math.abs(q.x-x)<Math.abs(p.x-x))p=q;
    ch.setAttribute("x1",p.x);ch.setAttribute("x2",p.x);ch.setAttribute("visibility","visible");
    cd.setAttribute("cx",p.x);cd.setAttribute("cy",p.y);cd.setAttribute("visibility","visible");
    tip.textContent=`${pct(p.r,2)} at ${M(p.g)} games (${p.n} games)`;tip.style.display="block";
    const pb=el.getBoundingClientRect();tip.style.top=(b.top-pb.top-4)+"px";
    tip.style.left=Math.max(4,Math.min(pb.width-tip.offsetWidth-4,(p.x/W)*b.width-tip.offsetWidth/2+12))+"px"};
  const out=()=>{tip.style.display="none";ch.setAttribute("visibility","hidden");cd.setAttribute("visibility","hidden")};
  svg.addEventListener("pointermove",move);svg.addEventListener("pointerdown",move);svg.addEventListener("pointerleave",out);
  return el}
let first=/*INIT*/null;
const esc=s=>String(s).replace(/&/g,"&amp;").replace(/</g,"&lt;");
function parity(d){
  const p=d.parity;if(!p){$("psub").textContent="No parity cycles yet.";return}
  const L=p.latest,run=p.running;
  $("psub").textContent=(run?`Cycle ${run.tag} is running on model version ${run.version}, started ${ago(d.now-run.started)}. `:"")+
    "Recorded games are replayed step by step on the real game; any difference is a simulator bug.";
  if(!L){$("ptiles").innerHTML="";return}
  $("palarm").innerHTML=L.alarm?`<div class="alarm"><span class="dot" style="background:var(--crit)"></span><b>Alarm:</b> ${esc(L.alarm)}</div>`:"";
  const checked=L.verified-L.unsupported;
  $("ptiles").innerHTML=
    tile("Last cycle",L.tag,ago(d.now-L.time)+" · model version "+L.version)+
    tile("Games matching",`${L.matched.toLocaleString()} of ${checked.toLocaleString()}`,`${L.played.toLocaleString()} played, ${L.unsupported} the host could not replay`)+
    tile("Wins matching",`${L.wins_verified-L.wins_mismatched} of ${L.wins_verified}`,"wins replayed in the latest cycle")+
    tile("Differences found",L.mismatched,L.groups.length+" kinds");
  const cols=[["act1","Act 1"],["act2","Act 2"],["act3","Act 3"],["won","Won"]];
  $("pcov").innerHTML="<tr><th>Ascension</th>"+cols.map(c=>`<th>${c[1]}</th>`).join("")+"</tr>"+
    Object.keys(p.coverage).map(a=>`<tr><td>A${a}</td>`+cols.map(c=>{const v=p.coverage[a][c[0]];return `<td${v<50?' class="thin"':""}>${v.toLocaleString()}</td>`}).join("")+"</tr>").join("");
  $("pmis").innerHTML=(L.mismatches||[]).length?L.mismatches.map(m=>`<div class="ex">${m.won?"<b>Win</b> · ":""}A${m.ascension} floor ${m.floor} · seed ${esc(m.seed)} · case ${m.case}<br><span class="fld">${esc(m.field)}</span><br><span>game ${esc(m.game)}<br>rust ${esc(m.rust)}</span></div>`).join(""):"None.";
  $("pfix").innerHTML=p.fixes.length?"<tr><th>Attempt</th><th>Kind</th><th>Games</th><th>Status</th></tr>"+
    p.fixes.slice().reverse().map(f=>`<tr><td>${esc(f.id)}</td><td class="fld" style="text-align:left">${esc(f.kind)}</td><td>${f.status==="merged"?f.fixed+" of "+f.games+" fixed":f.games}</td><td style="text-align:left">${f.status==="merged"?'<span class="dot" style="background:var(--good)"></span>Merged':esc(f.status[0].toUpperCase()+f.status.slice(1))+(f.reason?": "+esc(f.reason):"")}</td></tr>`).join(""):"<tr><td>No automatic fixes attempted yet.</td></tr>";
  $("phist").innerHTML="<tr><th>Cycle</th><th>Model</th><th>Matching</th><th>Differences</th><th>Wins matching</th><th>Earlier games matching</th></tr>"+
    p.history.slice().reverse().map(h=>`<tr><td>${h.tag}${h.alarm?" · alarm":""}</td><td>${h.version}</td><td>${h.matched} of ${h.verified-h.unsupported}</td><td>${h.mismatched}</td><td>${h.wins_verified-h.wins_mismatched} of ${h.wins_verified}</td><td>${h.past_verified==null?"":(h.past_verified-h.past_mismatched)+" of "+h.past_verified}</td></tr>`).join("");
}
async function load(){
  let d=first;first=null;if(!d)try{d=await (await fetch("data.json",{cache:"no-store"})).json()}catch(e){$("sub").textContent="Cannot reach the dashboard server.";return}
  if(d.empty){$("sub").textContent="No metrics yet.";return}
  parity(d);
  const stale=d.now-d.last_update,ok=d.service==="active"&&stale<300;
  $("sub").textContent=`Page refreshed ${new Date().toLocaleTimeString()} · reloads every minute`;
  $("tiles").innerHTML=
    tile("Trainer",`<span class="dot" style="background:var(${ok?"--good":"--crit"})"></span>${ok?"Running":d.service==="active"?"Stalled":d.stop?"Paused":"Stopped"}`,d.stop&&!ok?esc(d.stop):"last update "+ago(stale))+
    tile("Games played",M(d.games),"model version "+d.version)+
    tile("Speed",Math.round(d.steps_per_s).toLocaleString()+" steps/s",Math.round(d.games_per_hour/1000)+"k games an hour")+
    tile("Average floor reached",d.floor.toFixed(1),"last 20 updates, all ascensions")+
    tile("Curriculum frontier",d.frontier==null?"–":"A"+d.frontier,"moves up at 20% win rate")+
    tile("Restarts after a crash",d.exit_count,"since the run began logging");
  let top=0;for(const b of d.bins)for(const a in b.rates)if(b.rates[a]>top)top=b.rates[a];
  const ymax=niceMax(top);
  $("chartsub").textContent=`Each point is ${d.bin_updates} updates. All panels share one scale, 0 to ${pct(ymax,0)}. The figure in each panel is the win rate over the last ${d.window} updates.`;
  const g=$("grid");g.replaceChildren(...Object.keys(d.current).map(a=>panel(d,+a,ymax)));
  $("tbl").innerHTML="<tr><th>Ascension</th><th>Win rate</th><th>Games in window</th><th>Share of games</th></tr>"+
    Object.keys(d.current).map(a=>`<tr><td>A${a}</td><td>${pct(d.current[a].rate,2)}</td><td>${d.current[a].n.toLocaleString()}</td><td>${pct(d.shares[a])}</td></tr>`).join("");
  const cn=Object.keys(d.characters||{});
  $("chars").innerHTML=cn.length?"<h2>By character</h2><div class=\"card\"><table><tr><th>Character</th><th>Win rate</th><th>Games in window</th></tr>"+
    cn.map(c=>`<tr><td>${esc(c[0]+c.slice(1).toLowerCase())}</td><td>${pct(d.characters[c].rate,2)}</td><td>${d.characters[c].n.toLocaleString()}</td></tr>`).join("")+"</table></div>":"";
  $("exits").innerHTML=d.exits.length?d.exits.slice().reverse().map(e=>`<div class="ex">${e.when}<br><span>${e.why.replace(/</g,"&lt;")}</span></div>`).join(""):"None recorded.";
}
load();setInterval(load,60000);
</script></body></html>
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run_dir")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=8377)
    ap.add_argument("--unit", default="sts2-train")
    ap.add_argument("--parity", help="directory written by parity.py")
    ap.add_argument("--autofix", help="directory written by autofix.py")
    args = ap.parse_args()
    run = Run(args.run_dir, args.unit, args.parity, args.autofix)

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split("?")[0]
            if path in ("/", "/index.html"):
                init = json.dumps(run.snapshot()).replace("</", "<\\/")
                body, kind = PAGE.replace("/*INIT*/null", init).encode(), "text/html; charset=utf-8"
            elif path == "/data.json":
                body, kind = json.dumps(run.snapshot()).encode(), "application/json"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):
            pass

    ThreadingHTTPServer((args.host, args.port), Handler).serve_forever()


if __name__ == "__main__":
    main()

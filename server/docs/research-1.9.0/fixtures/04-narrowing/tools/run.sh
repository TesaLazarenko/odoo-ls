#!/bin/bash
# Runs the server binary B on fixtures/04-narrowing/addons and prints the diagnostics of the fixture.
# usage: B=<server binary> PY=<python> tools/run.sh [odoo version]   (run from anywhere; cwd is set to server/)
F=$(cd "$(dirname "$0")/.." && pwd)
V=${1:-18.0}
O=~/odoo_linter/.odoo-src/$V
OUT=$(mktemp -d)
cd "$F/../../../.." || exit 1   # server/
XDG_CACHE_HOME=$OUT/xdg timeout 600 "$B" -p -c $O -a $O/addons -a "$F/addons" -t "$F/addons" -o $OUT/out.json \
   --python "$PY" --log-level error >/dev/null 2>&1
python3 -c "import json,sys;last={}
for e in json.load(open('$OUT/out.json'))['events']:
    if e.get('type')=='diagnostic' and '$F/addons' in e['uri']: last[e['uri']]=e['diagnostics']
for u,ds in sorted(last.items()):
    for x in sorted(ds,key=lambda x:x['range']['start']['line']): print(u.split('/')[-1], x['range']['start']['line']+1, x.get('code'), x['message'][:120])"
rm -rf "$OUT"

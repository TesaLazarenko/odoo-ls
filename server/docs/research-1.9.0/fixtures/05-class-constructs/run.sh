#!/bin/bash
# Diagnostics of the fixture modules rc05 and rc05_imp with the server binary B.
# usage: B=<odoo_ls_server> OUT=<scratch dir> run.sh [odoo_version]   (run from anywhere; cwd is set to server/)
F=$(cd "$(dirname "$0")" && pwd)
V=${1:-18.0}
O=${ODOO_SRC:-~/odoo_linter/.odoo-src}/$V
OUT=${OUT:-${TMPDIR:-/tmp}/ols-05}
PY=${PY:-/usr/bin/python3}
mkdir -p "$OUT"
cd "$F/../../../.." || exit 1   # server/
rm -f "$OUT/out.json"
XDG_CACHE_HOME=$OUT/xdg timeout 600 "$B" -p -c "$O" -a "$O/addons" -a "$F/addons" -t "$F/addons" -o "$OUT/out.json" \
   --python "$PY" --log-level error >/dev/null 2>&1
python3 -c "import json;last={}
for e in json.load(open('$OUT/out.json'))['events']:
    if e.get('type')=='diagnostic' and '$F/addons' in e['uri']: last[e['uri']]=e['diagnostics']
for u,ds in sorted(last.items()):
    for x in sorted(ds, key=lambda x:x['range']['start']['line']):
        L=open(u[7:]).read().split(chr(10))[x['range']['start']['line']].strip()[:60]
        print(u.split('/')[-1], x['range']['start']['line']+1, x.get('code'), x['message'][:90].replace('/' + '$O'.replace('/', '.'), '/<ODOO_SRC>.$V'), ' | ', L)"

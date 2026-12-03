#!/bin/bash
# run.sh <odoo version> : --parse of W/addons with Odoo <version>, prints the diagnostics of W's files
W=${W:-${OLS_SCRATCH:-/tmp/ols-research}/research/w07}
B=${B:?set B to the odoo_ls_server binary built from 94248334}
O=$HOME/odoo_linter/.odoo-src/$1
rm -rf $W/addons; mkdir -p $W/addons; cp -r "$(cd "$(dirname "$0")/.." && pwd)/addons/"* $W/addons/
cd "$(dirname "$0")/../../../../.."   # server/
XDG_CACHE_HOME=$W/xdg timeout 600 $B -p -c $O -a $O/addons -a $W/addons -t $W/addons -o $W/out.json \
   --python ${PY:-python3} --log-level error >/dev/null 2>&1
echo "exit $?"
python3 -c "import json;last={}
for e in json.load(open('$W/out.json'))['events']:
    if e.get('type')=='diagnostic' and '$W' in e['uri']: last[e['uri']]=e['diagnostics']
for u,ds in sorted(last.items()):
    for x in ds: print(u.split('/')[-1], x['range']['start']['line']+1, x.get('code'), x['message'][:110])"

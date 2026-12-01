#!/bin/bash
# usage: run.sh <odoo version> <tag>
W=${W:-${OLS_SCRATCH:-/tmp/ols-research}/research/w01}
B=${B:?set B to the odoo_ls_server binary built from 94248334}
FX=/home/whoami/odoo-ls/server/docs/research-1.9.0/fixtures/01-type-checking
O=~/odoo_linter/.odoo-src/$1
rm -rf $W/addons; mkdir -p $W/addons; cp -r $FX/tc_probe $W/addons/
cd /home/whoami/odoo-ls/server
XDG_CACHE_HOME=$W/xdg timeout 600 $B -p -c $O -a $O/addons -a $W/addons -t $W/addons -o $W/out-$2.json \
   --python ${PY:-python3} --log-level error >/dev/null 2>&1
echo "exit $?"
python3 -c "import json;last={}
for e in json.load(open('$W/out-$2.json'))['events']:
    if e.get('type')=='diagnostic' and '/addons/' in e['uri'] and '$W' in e['uri']: last[e['uri']]=e['diagnostics']
for u,ds in sorted(last.items()):
    for x in sorted(ds, key=lambda x: x['range']['start']['line']): print(u.split('/')[-1], x['range']['start']['line']+1, x.get('code'), x['message'][:110])"

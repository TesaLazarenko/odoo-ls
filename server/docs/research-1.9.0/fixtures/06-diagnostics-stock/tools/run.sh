#!/bin/bash
# run.sh <fixture addons dir> <odoo version>
cd "$(dirname "$0")/../../../../.."   # server/
S=${OLS_SCRATCH:-/tmp/ols-research}
B=${B:?set B to the odoo_ls_server binary built from 94248334}
W=$S/research/w06
A=$1; O=~/odoo_linter/.odoo-src/${2:-18.0}
XDG_CACHE_HOME=$W/xdg timeout 600 $B -p -c $O -a $O/addons -a $A -t $A -o $W/out.json \
   --python ${PY:-python3} --log-level error >/dev/null 2>&1
python3 -c "import json;last={}
for e in json.load(open('$W/out.json'))['events']:
    if e.get('type')=='diagnostic' and '$A' in e['uri']: last[e['uri']]=e['diagnostics']
for u,ds in sorted(last.items()):
    for x in sorted(ds,key=lambda x:x['range']['start']['line']):
        print(u.split('/')[-1], x['range']['start']['line']+1, x.get('code'), x['message'][:120])"

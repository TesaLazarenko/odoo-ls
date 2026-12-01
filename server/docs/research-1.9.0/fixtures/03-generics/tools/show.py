# usage: python3 show.py <out.json> <fixture dir>  -- last diagnostics of the fixture files, with the source line
import json, os, sys
out, root = sys.argv[1], sys.argv[2]
last = {}
for e in json.load(open(out))['events']:
    if e.get('type') == 'diagnostic' and root in e['uri']:
        last[e['uri']] = e['diagnostics']
for u, ds in sorted(last.items()):
    p = u.replace('file://', '')
    src = open(p).read().split('\n')
    for x in sorted(ds, key=lambda x: x['range']['start']['line']):
        l = x['range']['start']['line']
        print(f"{os.path.basename(p)}:{l + 1} {x.get('code')} {x['message'][:90]}  ||  {src[l].strip()[:70]}")

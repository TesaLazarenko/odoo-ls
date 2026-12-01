import json, sys, os, re
W, V, F = sys.argv[1], sys.argv[2], sys.argv[3]
last = {}
for e in json.load(open(f'{W}/out-{V}.json'))['events']:
    if e.get('type') == 'diagnostic' and W in e['uri']:
        last[e['uri']] = e['diagnostics']
diag = {}
for u, ds in last.items():
    for x in ds:
        diag.setdefault((u.split('/')[-1], x['range']['start']['line'] + 1), []).append(f"{x.get('code')} {x['message'][:70]}")
# print every marked line of the fixtures with its diagnostics
for fn in sorted(os.listdir(F)):
    if not fn.endswith('.py') or fn.startswith('__'): continue
    for i, line in enumerate(open(os.path.join(F, fn)), 1):
        d = diag.pop((fn, i), [])
        if '# L' in line or d:
            print(f"{fn[:3]}:{i:<3} {line.rstrip()[:95]:95} => {' ; '.join(d) or '-'}")
for k, v in diag.items(): print('OTHER', k, v)

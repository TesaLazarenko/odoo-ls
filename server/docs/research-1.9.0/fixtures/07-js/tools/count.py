import json,sys,collections
res={}
for v in ['18.0','19.0','20.0']:
    last={}
    for e in json.load(open(f'whole-{v}-star.json'))['events']:
        if e.get('type')=='diagnostic': last[e['uri']]=e['diagnostics']
    c=collections.Counter(); files=collections.defaultdict(set); allcodes=collections.Counter()
    for u,ds in last.items():
        if not u.endswith('.js'): continue
        for x in ds:
            code=str(x.get('code'))
            allcodes[code.split('(')[0] if code.startswith('oxc') else code]+=1
            if code.startswith('oxc_') and code!='oxc_syntax':
                c[code]+=1; files[code].add(u)
    res[v]=(c,allcodes)
    json.dump({k:sorted(s) for k,s in files.items()}, open(f'research/w07/files-{v}.json','w'))
keys=set()
for v in res: keys|=set(res[v][0])
for k in sorted(keys,key=lambda k:-sum(res[v][0][k] for v in res)):
    print(k, *[res[v][0][k] for v in res])
print('TOTAL', *[sum(res[v][0].values()) for v in res])
for v in res: print(v, res[v][1].most_common(30))

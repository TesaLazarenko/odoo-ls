import json,sys,urllib.parse
v=sys.argv[1]
last={}
for e in json.load(open(f'whole-{v}-star.json'))['events']:
    if e.get('type')=='diagnostic': last[e['uri']]=e['diagnostics']
items=[]
for u,ds in last.items():
    if not u.endswith('.js'): continue
    p=urllib.parse.unquote(u[len('file://'):])
    for x in ds:
        c=str(x.get('code'))
        if c.startswith('oxc_') and c!='oxc_syntax':
            items.append({'path':p,'range':x['range'],'code':c,'message':x['message']})
json.dump(items,open(f'research/w07/items-{v}.json','w'))
print(v,len(items),items[0]['path'])

import json,sys,re,collections,os
S=os.environ.get('OLS_SCRATCH','/tmp/ols-research')  # holds whole-<v>-star.json (--parse of all of Odoo)
out={}
for v in ['18.0','19.0','20.0']:
    d=json.load(open(f'{S}/whole-{v}-star.json'))
    last={}
    for e in d['events']:
        if e.get('type')=='diagnostic': last[e['uri']]=e['diagnostics']
    rows=[]
    for u,ds in last.items():
        for x in ds:
            c=str(x.get('code'))
            if not c.startswith('OLS'): continue
            p=u.split(f'.odoo-src/{v}/')[-1]
            rows.append(dict(path=p,line=x['range']['start']['line']+1,col=x['range']['start']['character'],code=c,msg=x['message'],sev=x.get('severity')))
    out[v]=rows
    print(v,len(rows), list(d.keys()))
json.dump(out,open(f'{S}/research/w06/diags.json','w'),indent=0)

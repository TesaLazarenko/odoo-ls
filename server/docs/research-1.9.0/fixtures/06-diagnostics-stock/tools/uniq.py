import json,sys,os,collections
d=json.load(open(os.environ.get('OLS_SCRATCH','/tmp/ols-research')+'/research/w06/diags.json'))
code=sys.argv[1]
seen=collections.OrderedDict()
for v in ['18.0','19.0','20.0']:
    for r in d[v]:
        if r['code']!=code: continue
        p=os.path.expanduser(f'~/odoo_linter/.odoo-src/{v}/'+r['path'])
        try: L=open(p,errors='replace').read().split('\n'); t=L[r['line']-1].strip()[:150]
        except Exception: t='?'
        k=(r['path'],t,r['msg'][:100])
        seen.setdefault(k,[]).append(v[:2]+':'+str(r['line']))
for (p,t,m),vs in seen.items():
    print(f"{','.join(vs)} {p} | {m[:90]}\n      {t}")

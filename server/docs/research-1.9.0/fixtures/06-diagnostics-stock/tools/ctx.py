import json,sys,os
d=json.load(open(os.environ.get('OLS_SCRATCH','/tmp/ols-research')+'/research/w06/diags.json'))
code=sys.argv[1]; vers=sys.argv[2].split(','); n=int(sys.argv[3]) if len(sys.argv)>3 else 1
filt=sys.argv[4] if len(sys.argv)>4 else ''
for v in vers:
    for r in d[v]:
        if r['code']!=code or filt not in r['msg']+r['path']: continue
        p=os.path.expanduser(f'~/odoo_linter/.odoo-src/{v}/'+r['path'])
        try: L=open(p,errors='replace').read().split('\n')
        except Exception as e: L=[]
        print(f"== {v} {r['path']}:{r['line']}:{r['col']} {r['msg'][:140]}")
        for i in range(max(0,r['line']-1-n), min(len(L), r['line']+n)):
            print(('>' if i==r['line']-1 else ' ')+f"{i+1:5} {L[i][:200]}")

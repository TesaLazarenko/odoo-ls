"""bare_names.py <odoo src | addons dir>...: template expressions of OWL templates (static/src/**/*.xml with <templates)
starting with `this` vs with a bare name (true/false/null/undefined/not excluded)."""
import re, sys, glob, os
pat = re.compile(r'\s(t-(?:esc|out|if|elif|foreach|att-[\w-]+|props|component|value|on-[\w.-]+|key))="([^"]*)"')
for src in sys.argv[1:]:
    this = bare = 0
    for f in glob.glob(os.path.join(os.path.expanduser(src), '**/static/src/**/*.xml'), recursive=True):
        s = open(f, encoding='utf-8', errors='ignore').read()
        if '<templates' not in s: continue
        for _, e in pat.findall(s):
            e = e.strip()
            if re.match(r'this\b', e): this += 1
            elif re.match(r'[A-Za-z_$]', e) and not re.match(r'(true|false|null|undefined|not)\b', e): bare += 1
    print(src, 'this', this, 'bare', bare)

#!/bin/bash
# odoo_platform.sh <version> <out dir> [<file>:<line> ...]: in the Python of IMAGE (throwaway container), os.name and the
# Windows modules Odoo imports under `os.name == 'nt'`; for each <file>:<line> (relative to the sources of the version)
# holding `self.__class__(...)` in a class of its own, whether the call binds to that class's __init__
# (inspect.signature of Odoo's class, the arguments as written). Writes facts-platform.json. EXTRA_DEPS as odoo_facts.sh.
set -u
V=$1; OUT=$2; shift 2; IMAGE=${IMAGE:-odoo-bot18:18.0}
SRC=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/$V; EXTRA=${EXTRA_DEPS:-$OUT/no-extra}; mkdir -p "$OUT" "$EXTRA"; chmod 777 "$OUT"
PRE='mkdir -p /tmp/deps && for f in /usr/lib/python3/dist-packages/*; do [ "$(basename $f)" = odoo ] || ln -s $f /tmp/deps/; done'
docker run --rm -i -v "$SRC":/src:ro -v "$EXTRA":/extra:ro -v "$OUT":/work -e "CALLS=$*" --entrypoint sh "$IMAGE" -c "$PRE && python3 -" > "$OUT/log-platform.txt" 2>&1 <<'PY'
import ast, importlib, inspect, json, os, sys
out = {'os.name': os.name, 'imports': {}, 'binds': {}}
for m in ('win32api', 'win32service', 'win32serviceutil'):
    try:
        importlib.import_module(m); out['imports'][m] = True
    except ImportError:
        out['imports'][m] = False
calls = os.environ['CALLS'].split()
if calls:
    sys.path = ['/src', '/extra', '/tmp/deps'] + [p for p in sys.path if p and 'dist-packages' not in p]
    import odoo
    from odoo.tools import config
    config.parse_config(['--addons-path=/src/addons,/src/odoo/addons'])
    from odoo.modules import module as odoo_module
    odoo_module.initialize_sys_path()
    for spec in calls:
        path, line = spec.rsplit(':', 1); line = int(line)
        tree = ast.parse(open('/src/' + path).read())
        def find(node, classes):
            for child in ast.iter_child_nodes(node):
                if isinstance(child, ast.Call) and child.lineno == line and isinstance(child.func, ast.Attribute) and child.func.attr == '__class__':
                    return classes, child
                found = find(child, classes + [child.name] if isinstance(child, ast.ClassDef) else classes)
                if found: return found
        classes, call = find(tree, [])
        module = importlib.import_module('odoo.addons.' + path.split('/')[1] + '.' + '.'.join(path[:-3].split('/')[2:]))
        cls = module
        for name in classes: cls = getattr(cls, name)
        sig = inspect.signature(cls.__init__)
        try:
            sig.bind(object(), *[object()] * len(call.args), **{k.arg: object() for k in call.keywords})
            ok = True
        except TypeError as e:
            ok = f'TypeError: {e}'
        out['binds']['.'.join(classes)] = ok
        print('RESULT bind', spec, '.'.join(classes), str(sig), ok)
json.dump(out, open('/work/facts-platform.json', 'w'), indent=0)
print('RESULT platform', out['os.name'], out['imports'])
PY
grep RESULT "$OUT/log-platform.txt"

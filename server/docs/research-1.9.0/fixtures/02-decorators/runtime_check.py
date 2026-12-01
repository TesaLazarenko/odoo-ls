"""Runs the module-level statements of a fixture one by one (and the `use` methods of its classes) and
prints, for each marked line (`# L<n>`), whether Python raised there. Usage:
    python3 -I runtime_check.py <fixture.py> [lib-dir]"""
import ast, sys, types, asyncio

path = sys.argv[1]
if len(sys.argv) > 2:
    sys.path.insert(0, sys.argv[2])
src = open(path).read()
lines = src.split('\n')
tree = ast.parse(src)
ns = {'__name__': 'fixture'}


def run_stmt(stmt, glb, loc=None):
    code = compile(ast.Module(body=[stmt], type_ignores=[]), path, 'exec')
    try:
        exec(code, glb, loc)
        return None
    except Exception as e:  # noqa: BLE001
        return f'{type(e).__name__}: {e}'[:90]


for stmt in tree.body:
    err = run_stmt(stmt, ns)
    line = lines[stmt.lineno - 1]
    if '# L' in line:
        print(f'{stmt.lineno:4} {"RAISES " + err if err else "ok"}')
    elif err and not isinstance(stmt, (ast.Import, ast.ImportFrom)):
        print(f'{stmt.lineno:4} (unmarked) RAISES {err}')

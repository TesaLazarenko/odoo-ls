# guard_paths.py: what must hold for a line of a Python file to run, from the AST: the conditions with their polarity
# (an enclosing if/elif/else or while, an earlier if that stops, a skip decorator, the and/or/if-else around the
# expression), ensure_installed, skipTest, the try blocks around it and the try/except-skip blocks before it.
import ast

STOPS = (ast.Return, ast.Raise, ast.Continue, ast.Break)

def is_skip(stmt):
    if isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call):
        f = stmt.value.func
        return isinstance(f, ast.Attribute) and f.attr == 'skipTest'
    if isinstance(stmt, ast.Raise) and stmt.exc is not None:
        e = stmt.exc.func if isinstance(stmt.exc, ast.Call) else stmt.exc
        return (isinstance(e, ast.Name) and e.id == 'SkipTest') or (isinstance(e, ast.Attribute) and e.attr == 'SkipTest')
    return False

def stops(body, in_tests):
    last = body[-1] if body else None
    return isinstance(last, STOPS) or (in_tests and last is not None and is_skip(last))

def installs(body):
    """the module record a block installs at once (`<record>.button_immediate_install()`)"""
    for s in body:
        if isinstance(s, ast.Expr) and isinstance(s.value, ast.Call) and isinstance(s.value.func, ast.Attribute) and s.value.func.attr == 'button_immediate_install':
            return s.value.func.value
    return None

def contains(node, pos):
    if not hasattr(node, 'lineno'): return False
    start = (node.lineno, node.col_offset); end = (node.end_lineno, node.end_col_offset)
    return start <= pos < end or (pos[0] == node.lineno and node.lineno == node.end_lineno and start <= pos <= end)

class Path:
    def __init__(self, in_tests):
        self.in_tests = in_tests
        self.facts = []          # ('cond', expr, polarity) | ('ensure', module) | ('never', why) | ('try', handlers) | ('trycheck', body, handlers)
        self.assigned = {}       # name -> last value assigned before

def effects_before(stmt, path):
    """what a statement before the line (in the same or an enclosing block) makes true after it"""
    t = path.in_tests
    if isinstance(stmt, ast.Assign) and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name):
        path.assigned[stmt.targets[0].id] = stmt.value
    elif isinstance(stmt, ast.If) and not stmt.orelse and installs(stmt.body):
        # `if <module m not installed>: <module m>.button_immediate_install()`: installed after it either way (Odoo
        # swaps the registry of the environment: `assert self.env.registry is registry` in _button_immediate_function)
        path.facts.append(('installs', stmt.test, installs(stmt.body)))
    elif isinstance(stmt, ast.If):
        if stops(stmt.body, t) and not (stmt.orelse and stops(stmt.orelse, t)):
            if not stmt.orelse: path.facts.append(('cond', stmt.test, False))
        elif stmt.orelse and stops(stmt.orelse, t) and not stops(stmt.body, t):
            path.facts.append(('cond', stmt.test, True))
    elif t and is_skip(stmt):
        path.facts.append(('never', 'skip before'))
    elif t and isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call) and isinstance(stmt.value.func, ast.Attribute) and stmt.value.func.attr == 'ensure_installed':
        for a in stmt.value.args:
            if isinstance(a, ast.Constant) and isinstance(a.value, str): path.facts.append(('ensure', a.value))
    elif t and isinstance(stmt, ast.Try) and any(any(is_skip(s) for s in h.body) for h in stmt.handlers):
        path.facts.append(('trycheck', stmt.body, stmt.handlers))

def decorators(decos, path):
    if not path.in_tests: return
    for d in decos:
        f = d.func if isinstance(d, ast.Call) else d
        name = f.attr if isinstance(f, ast.Attribute) else getattr(f, 'id', None)
        arg = d.args[0] if isinstance(d, ast.Call) and d.args else None
        if name == 'skip': path.facts.append(('never', 'skip decorator'))
        elif name == 'skipUnless' and arg is not None: path.facts.append(('cond', arg, True))
        elif name == 'skipIf' and arg is not None: path.facts.append(('cond', arg, False))

def walk(stmts, pos, path):
    for stmt in stmts:
        if contains(stmt, pos):
            descend(stmt, pos, path); return True
        effects_before(stmt, path)
    return False

def descend(stmt, pos, path):
    if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
        decorators(stmt.decorator_list, path); walk(stmt.body, pos, path)
    elif isinstance(stmt, ast.ClassDef):
        decorators(stmt.decorator_list, path)
        for s in stmt.body:
            if isinstance(s, (ast.FunctionDef, ast.AsyncFunctionDef)) and s.name in ('setUp', 'setUpClass') and not contains(s, pos):
                sub = Path(path.in_tests); sub.assigned = dict(path.assigned)
                for x in s.body: effects_before(x, sub)
                path.facts += [f for f in sub.facts if f[0] != 'never' or True]
        walk(stmt.body, pos, path)
    elif isinstance(stmt, ast.If):
        if any(contains(s, pos) for s in stmt.body):
            path.facts.append(('cond', stmt.test, True)); walk(stmt.body, pos, path)
        elif any(contains(s, pos) for s in stmt.orelse):
            path.facts.append(('cond', stmt.test, False)); walk(stmt.orelse, pos, path)
        else: expression(stmt.test, pos, path)
    elif isinstance(stmt, ast.While):
        if any(contains(s, pos) for s in stmt.body): path.facts.append(('cond', stmt.test, True)); walk(stmt.body, pos, path)
        elif any(contains(s, pos) for s in stmt.orelse): walk(stmt.orelse, pos, path)
        else: expression(stmt.test, pos, path)
    elif isinstance(stmt, (ast.For, ast.AsyncFor)):
        if not (walk(stmt.body, pos, path) or walk(stmt.orelse, pos, path)): expression(stmt.iter, pos, path)
    elif isinstance(stmt, (ast.With, ast.AsyncWith)):
        if not walk(stmt.body, pos, path):
            for it in stmt.items: expression(it.context_expr, pos, path)
    elif isinstance(stmt, ast.Try) or type(stmt).__name__ == 'TryStar':
        if any(contains(s, pos) for s in stmt.body):
            path.facts.append(('try', stmt.handlers)); walk(stmt.body, pos, path)
        else:
            for h in stmt.handlers:
                if contains(h, pos): walk(h.body, pos, path); return
            walk(stmt.orelse, pos, path) or walk(stmt.finalbody, pos, path)
    else:
        expression(stmt, pos, path)

def expression(node, pos, path):
    """the conditions inside an expression: `a and <pos>`, `a or <pos>`, `<pos> if c else x`, comprehension ifs"""
    for child in ast.iter_child_nodes(node):
        if not contains(child, pos): continue
        if isinstance(node, ast.BoolOp):
            for v in node.values:
                if contains(v, pos): break
                path.facts.append(('cond', v, isinstance(node.op, ast.And)))
        elif isinstance(node, ast.IfExp):
            if child is node.body: path.facts.append(('cond', node.test, True))
            elif child is node.orelse: path.facts.append(('cond', node.test, False))
        elif isinstance(node, (ast.ListComp, ast.SetComp, ast.GeneratorExp, ast.DictComp)) and child is not node.generators:
            for g in node.generators:
                for c in g.ifs: path.facts.append(('cond', c, True))
        expression(child, pos, path)
        return

def guard_path(source, line, col, in_tests):
    tree = ast.parse(source)
    path = Path(in_tests)
    walk(tree.body, (line, col), path)
    return path

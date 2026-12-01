"""Count narrowing / flow patterns in Python sources. Usage: python3 -I count.py <dir>..."""
import ast
import collections
import os
import sys

C = collections.Counter()
EX = collections.defaultdict(list)
CHECKED = {'search', 'search_count', 'filtered_domain', 'write', 'create', 'read', 'search_read',
           'read_group', '_read_group', 'search_fetch', '_search', 'name_search', 'mapped', 'filtered', 'sorted', 'grouped'}
BASEMODEL = {'BaseModel', 'Model', 'AbstractModel', 'TransientModel'}


def dotted(e):
    if isinstance(e, ast.Name):
        return e.id
    if isinstance(e, ast.Attribute):
        d = dotted(e.value)
        return d + '.' + e.attr if d else None
    return None


def type_names(e):
    if isinstance(e, ast.Tuple):
        return [n for x in e.elts for n in type_names(x)]
    if isinstance(e, ast.BinOp) and isinstance(e.op, ast.BitOr):
        return type_names(e.left) + type_names(e.right)
    d = dotted(e)
    return [d or '?']


def isinstance_call(e):
    if isinstance(e, ast.Call) and isinstance(e.func, ast.Name) and e.func.id == 'isinstance' and len(e.args) == 2:
        return e
    return None


def exits(body):
    last = body[-1]
    if isinstance(last, (ast.Return, ast.Raise)):
        return 'return/raise'
    if isinstance(last, ast.Continue):
        return 'continue'
    if isinstance(last, ast.Break):
        return 'break'
    if isinstance(last, ast.Expr) and isinstance(last.value, ast.Call):
        d = dotted(last.value.func) or ''
        if d in ('sys.exit', 'exit', 'os._exit', 'quit') or d.endswith('.exit'):
            return 'sys.exit'
    if isinstance(last, ast.If) and last.orelse and exits(last.body) and exits(last.orelse):
        return 'nested'
    return None


def uses_checked_method(nodes, name):
    for n in nodes:
        for sub in ast.walk(n):
            if isinstance(sub, ast.Call) and isinstance(sub.func, ast.Attribute) and sub.func.attr in CHECKED:
                base = sub.func.value
                while isinstance(base, ast.Call) and isinstance(base.func, ast.Attribute):
                    base = base.func.value
                if dotted(base) == name:
                    return True
    return False


def walk(path, tree, src):
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            d = dotted(node.func)
            if d == 'isinstance' and len(node.args) == 2:
                C['isinstance'] += 1
                t = node.args[0]
                if isinstance(t, ast.Name):
                    C['isinstance: target name'] += 1
                elif isinstance(t, ast.Attribute):
                    C['isinstance: target attribute (self.x, a.b)'] += 1
                elif isinstance(t, ast.Call):
                    C['isinstance: target call'] += 1
                elif isinstance(t, ast.Subscript):
                    C['isinstance: target subscript'] += 1
                else:
                    C['isinstance: target other'] += 1
                if isinstance(node.args[1], ast.Tuple):
                    C['isinstance: tuple of classes'] += 1
                tn = type_names(node.args[1])
                if any(n.split('.')[-1] in BASEMODEL for n in tn):
                    C['isinstance: BaseModel/Model'] += 1
            elif d in ('hasattr',):
                C['hasattr'] += 1
            elif d == 'callable':
                C['callable'] += 1
            elif d in ('sys.exit', 'os._exit'):
                C['sys.exit/os._exit'] += 1
        if isinstance(node, ast.Compare) and len(node.ops) == 1:
            l, op, r = node.left, node.ops[0], node.comparators[0]
            if isinstance(l, ast.Call) and dotted(l.func) == 'type' and isinstance(op, (ast.Is, ast.IsNot, ast.Eq, ast.NotEq)):
                C['type(x) is/== C'] += 1
            if isinstance(op, (ast.Is, ast.IsNot)) and isinstance(r, ast.Constant) and r.value is None:
                C['x is (not) None'] += 1
            if isinstance(op, (ast.In, ast.NotIn)) and isinstance(r, ast.Attribute) and r.attr == '_fields' and isinstance(l, ast.Constant):
                C["'f' in X._fields"] += 1
            if isinstance(l, ast.Attribute) and l.attr == '_name' and isinstance(op, (ast.Eq, ast.NotEq, ast.In, ast.NotIn)):
                C['X._name ==/in ...'] += 1
        if isinstance(node, ast.If):
            test = node.test
            neg = isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not)
            inner = test.operand if neg else test
            ic = isinstance_call(inner)
            if ic and neg:
                kind = exits(node.body)
                C[f'if not isinstance: {kind}'] += 1
            if ic and not neg and isinstance(ic.args[0], ast.Name):
                tn = type_names(ic.args[1])
                if any(n.split('.')[-1] in BASEMODEL for n in tn) and uses_checked_method(node.body, ic.args[0].id):
                    C['isinstance BaseModel + checked method on it in body'] += 1
                    EX['basemodel'].append(f'{path}:{node.lineno}')
            if ic and not neg and node.orelse:
                C['if isinstance ... else (negative narrowing used)'] += 1
            # field presence guards
            for sub in ast.walk(test):
                if isinstance(sub, ast.Compare) and len(sub.ops) == 1 and isinstance(sub.comparators[0], ast.Attribute) and sub.comparators[0].attr == '_fields' and isinstance(sub.left, ast.Constant):
                    C["if ... 'f' in X._fields"] += 1
            kind = exits(node.body) if node.body else None
            if kind:
                C[f'if-body exits by {kind}'] += 1
        if isinstance(node, ast.Assert):
            if isinstance_call(node.test):
                C['assert isinstance'] += 1
        if isinstance(node, ast.Match):
            C['match'] += 1
            for case in node.cases:
                p = case.pattern
                if isinstance(p, ast.MatchClass):
                    C['match: class pattern'] += 1
                elif isinstance(p, ast.MatchValue):
                    C['match: value pattern'] += 1
        if isinstance(node, ast.NamedExpr):
            C['walrus :='] += 1
        if isinstance(node, ast.ExceptHandler) and node.name:
            C['except ... as e'] += 1
        if isinstance(node, ast.TryStar):
            C['except*'] += 1
        if isinstance(node, (ast.Global,)):
            C['global'] += 1
        if isinstance(node, ast.Nonlocal):
            C['nonlocal'] += 1
        if isinstance(node, ast.Delete):
            C['del'] += 1
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.returns is not None:
            r = dotted(node.returns) or (ast.unparse(node.returns) if node.returns else '')
            if r.split('.')[-1] in ('NoReturn', 'Never'):
                C['def -> NoReturn/Never'] += 1
            if 'TypeGuard' in ast.unparse(node.returns) or 'TypeIs' in ast.unparse(node.returns):
                C['def -> TypeGuard/TypeIs'] += 1
        if isinstance(node, ast.While) and isinstance(node.test, ast.Constant) and node.test.value in (True, 1):
            C['while True'] += 1


def main():
    files = 0
    for root in sys.argv[1:]:
        for dp, dn, fn in os.walk(root):
            dn[:] = [d for d in dn if d not in ('node_modules', '.git', '__pycache__')]
            for f in fn:
                if not f.endswith('.py'):
                    continue
                p = os.path.join(dp, f)
                try:
                    src = open(p, encoding='utf-8').read()
                    tree = ast.parse(src)
                except Exception:
                    C['parse errors'] += 1
                    continue
                files += 1
                walk(p, tree, src)
    print('files', files)
    for k, v in sorted(C.items()):
        print(f'{v:7d}  {k}')
    for k, v in EX.items():
        print(k, len(v))
        for x in v[:40]:
            print('   ', x)


main()

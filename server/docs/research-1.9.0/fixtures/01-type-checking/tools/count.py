"""Count TYPE_CHECKING blocks and string annotations in a source tree.

usage: python3 -I count.py <root> [--examples N] [--files]
"""
import ast
import os
import sys
from collections import Counter, defaultdict

root = sys.argv[1]
show_examples = int(sys.argv[sys.argv.index('--examples') + 1]) if '--examples' in sys.argv else 0
show_files = '--files' in sys.argv

c = Counter()
examples = defaultdict(list)
tc_names_freq = Counter()
str_ann_target = Counter()
files_tc = []


def is_tc(test):
    if isinstance(test, ast.Name) and test.id == 'TYPE_CHECKING':
        return 'TYPE_CHECKING'
    if isinstance(test, ast.Attribute) and test.attr == 'TYPE_CHECKING':
        return 'X.TYPE_CHECKING'
    if isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not) and is_tc(test.operand):
        return 'not'
    if isinstance(test, ast.BoolOp) and any(is_tc(v) for v in test.values):
        return 'boolop'
    return None


def defined_names(stmts, kind_counter, path):
    names = {}
    for s in stmts:
        if isinstance(s, ast.ImportFrom):
            for a in s.names:
                names[a.asname or a.name] = 'import'
                kind_counter['tc_def_import'] += 1
        elif isinstance(s, ast.Import):
            for a in s.names:
                names[(a.asname or a.name).split('.')[0]] = 'import'
                kind_counter['tc_def_import'] += 1
        elif isinstance(s, (ast.Assign, ast.AnnAssign)):
            targets = s.targets if isinstance(s, ast.Assign) else [s.target]
            val = s.value
            kind = 'assign'
            if isinstance(val, ast.Call) and isinstance(val.func, (ast.Name, ast.Attribute)):
                fname = val.func.id if isinstance(val.func, ast.Name) else val.func.attr
                if fname in ('TypeVar', 'ParamSpec', 'TypeVarTuple'):
                    kind = 'typevar'
                elif fname == 'NewType':
                    kind = 'newtype'
            if isinstance(s, ast.AnnAssign) and isinstance(s.annotation, (ast.Name, ast.Attribute)) and \
                    (getattr(s.annotation, 'id', None) == 'TypeAlias' or getattr(s.annotation, 'attr', None) == 'TypeAlias'):
                kind = 'typealias'
            for t in targets:
                if isinstance(t, ast.Name):
                    names[t.id] = kind
                    kind_counter['tc_def_' + kind] += 1
        elif isinstance(s, ast.TypeAlias):
            names[s.name.id] = 'typealias'
            kind_counter['tc_def_typealias'] += 1
        elif isinstance(s, ast.ClassDef):
            names[s.name] = 'class'
            kind_counter['tc_def_class'] += 1
        elif isinstance(s, (ast.FunctionDef, ast.AsyncFunctionDef)):
            names[s.name] = 'def'
            kind_counter['tc_def_def'] += 1
        elif isinstance(s, ast.If):
            names.update(defined_names(s.body, kind_counter, path))
            for o in [s.orelse]:
                names.update(defined_names(o, kind_counter, path))
        elif isinstance(s, ast.Try):
            names.update(defined_names(s.body, kind_counter, path))
        else:
            kind_counter['tc_def_other_stmt'] += 1
    return names


def str_kind(text):
    try:
        e = ast.parse(text, mode='eval').body
    except SyntaxError:
        return 'syntax-error', None
    if isinstance(e, ast.Name):
        return 'name', e
    if isinstance(e, ast.Attribute):
        return 'attribute', e
    if isinstance(e, ast.Subscript):
        return 'subscript', e
    if isinstance(e, ast.BinOp) and isinstance(e.op, ast.BitOr):
        return 'union-text', e
    return 'other:' + type(e).__name__, e


def names_in(e):
    out = set()
    for n in ast.walk(e):
        if isinstance(n, ast.Name):
            out.add(n.id)
        elif isinstance(n, ast.Constant) and isinstance(n.value, str):
            try:
                sub = ast.parse(n.value, mode='eval').body
                out |= names_in(sub)
            except SyntaxError:
                pass
    return out


def visit_file(path):
    try:
        src = open(path, encoding='utf-8').read()
        tree = ast.parse(src)
    except Exception:
        c['parse_error'] += 1
        return
    c['files'] += 1
    future = any(isinstance(s, ast.ImportFrom) and s.module == '__future__' and any(a.name == 'annotations' for a in s.names) for s in tree.body)
    if future:
        c['files_future_annotations'] += 1
    # TYPE_CHECKING blocks, anywhere
    tc_names = {}
    tc_ranges = []
    has_tc = False
    for node in ast.walk(tree):
        if isinstance(node, ast.If) and (k := is_tc(node.test)):
            has_tc = True
            c['tc_blocks'] += 1
            c['tc_test_' + k] += 1
            if node.orelse:
                c['tc_blocks_with_else'] += 1
                if show_examples and len(examples['tc_else']) < show_examples:
                    examples['tc_else'].append(f'{path}:{node.lineno}')
            body = node.orelse if k == 'not' else node.body
            if k != 'not':
                tc_names.update(defined_names(body, c, path))
            tc_ranges.append((node.lineno, node.end_lineno))
    if has_tc:
        c['files_tc'] += 1
        files_tc.append(path)
    tc_set = set(tc_names)
    for n, k in tc_names.items():
        tc_names_freq[n] += 1

    def in_tc(lineno):
        return any(a <= lineno <= b for a, b in tc_ranges)

    # annotations: collect nodes that are annotations
    ann_nodes = []  # (annotation expr, where)
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            a = node.args
            for arg in a.posonlyargs + a.args + a.kwonlyargs + ([a.vararg] if a.vararg else []) + ([a.kwarg] if a.kwarg else []):
                if arg.annotation is not None:
                    ann_nodes.append((arg.annotation, 'param'))
            if node.returns is not None:
                ann_nodes.append((node.returns, 'return'))
    # AnnAssign: where (module/class/local)
    def walk_scope(stmts, where):
        for s in stmts:
            if isinstance(s, ast.AnnAssign):
                ann_nodes.append((s.annotation, 'var-' + where))
            if isinstance(s, (ast.FunctionDef, ast.AsyncFunctionDef)):
                walk_scope(s.body, 'local')
            elif isinstance(s, ast.ClassDef):
                walk_scope(s.body, 'class')
            else:
                for field in ('body', 'orelse', 'finalbody', 'handlers'):
                    sub = getattr(s, field, None)
                    if isinstance(sub, list):
                        walk_scope([x for x in sub if isinstance(x, ast.stmt)] + [y for h in sub if isinstance(h, ast.ExceptHandler) for y in h.body], where)
                if isinstance(s, ast.Match):
                    for case in s.cases:
                        walk_scope(case.body, where)
    walk_scope(tree.body, 'module')
    ann_ids = set()
    for ann, where in ann_nodes:
        c['annotations'] += 1
        for n in ast.walk(ann):
            ann_ids.add(id(n))
        if isinstance(ann, ast.Constant) and isinstance(ann.value, str):
            c['ann_string_whole'] += 1
            c['ann_string_whole_' + where.split('-')[0]] += 1
            kind, e = str_kind(ann.value)
            c['ann_string_kind_' + kind] += 1
            if e is not None and names_in(e) & tc_set:
                c['ann_string_uses_tc_name'] += 1
            if e is not None:
                for nm in names_in(e):
                    str_ann_target[nm] += 1
            if show_examples and len(examples['str_' + kind]) < show_examples:
                examples['str_' + kind].append(f'{path}:{ann.lineno}: {ann.value!r}')
        else:
            inner = [n for n in ast.walk(ann) if isinstance(n, ast.Constant) and isinstance(n.value, str)]
            # ignore Literal["x"]
            literal_ids = set()
            for n in ast.walk(ann):
                if isinstance(n, ast.Subscript) and ((isinstance(n.value, ast.Name) and n.value.id == 'Literal') or (isinstance(n.value, ast.Attribute) and n.value.attr == 'Literal')):
                    for m in ast.walk(n.slice):
                        literal_ids.add(id(m))
            inner = [n for n in inner if id(n) not in literal_ids]
            if inner:
                c['ann_string_inner'] += 1
                # form
                is_union = any(isinstance(n, ast.BinOp) and isinstance(n.op, ast.BitOr) and (n.left in inner or n.right in inner) for n in ast.walk(ann))
                form = 'union-op' if is_union else 'type-arg'
                if isinstance(ann, ast.Subscript) and ((isinstance(ann.value, ast.Name) and ann.value.id == 'Optional') or (isinstance(ann.value, ast.Attribute) and ann.value.attr == 'Optional')):
                    form = 'Optional'
                c['ann_string_inner_' + form] += 1
                if any(names_in(n) & tc_set for n in inner):
                    c['ann_string_inner_uses_tc_name'] += 1
                for n in inner:
                    for nm in names_in(n):
                        str_ann_target[nm] += 1
                if show_examples and len(examples['inner_' + form]) < show_examples:
                    examples['inner_' + form].append(f'{path}:{ann.lineno}: {ast.unparse(ann)}')
            uses = {n.id for n in ast.walk(ann) if isinstance(n, ast.Name)} & tc_set
            if uses:
                c['ann_unquoted_uses_tc_name'] += 1
                key = 'ann_unquoted_tc_' + where + ('_future' if future else '_nofuture')
                c[key] += 1
                if show_examples and not future and where in ('param', 'return', 'var-module', 'var-class') and len(examples['unquoted_tc_nofuture_' + where]) < show_examples:
                    examples['unquoted_tc_nofuture_' + where].append(f'{path}:{ann.lineno}: {ast.unparse(ann)}')
    # runtime uses of TYPE_CHECKING names: Name(Load) not in annotations, not inside a TYPE_CHECKING block
    runtime_bound = set()
    for node in ast.walk(tree):
        ln = getattr(node, 'lineno', None)
        if ln is None or in_tc(ln):
            continue
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store):
            runtime_bound.add(node.id)
        elif isinstance(node, (ast.Import, ast.ImportFrom)):
            for a in node.names:
                runtime_bound.add((a.asname or a.name).split('.')[0])
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            runtime_bound.add(node.name)
        elif isinstance(node, ast.arg):
            runtime_bound.add(node.arg)
    # else branches of TYPE_CHECKING ifs are runtime
    for node in ast.walk(tree):
        if isinstance(node, ast.If) and is_tc(node.test) and node.orelse:
            runtime_bound |= set(defined_names(node.orelse, Counter(), path))
    tc_only = tc_set - runtime_bound
    c['tc_names_also_runtime_bound'] += len(tc_set & runtime_bound)
    if tc_set:
        for node in ast.walk(tree):
            if isinstance(node, ast.Call):
                f = node.func
                if (isinstance(f, ast.Name) and f.id == 'cast') or (isinstance(f, ast.Attribute) and f.attr == 'cast' and isinstance(f.value, ast.Name) and f.value.id == 'typing'):
                    if node.args:
                        a0 = node.args[0]
                        if isinstance(a0, ast.Constant) and isinstance(a0.value, str):
                            c['cast_string'] += 1
                        elif {n.id for n in ast.walk(a0) if isinstance(n, ast.Name)} & tc_only:
                            c['cast_unquoted_tc'] += 1
                            if show_examples and len(examples['cast_unquoted_tc']) < show_examples:
                                examples['cast_unquoted_tc'].append(f'{path}:{node.lineno}: {ast.unparse(node)[:100]}')
        for node in ast.walk(tree):
            if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load) and node.id in tc_only and id(node) not in ann_ids and not in_tc(node.lineno):
                c['runtime_use_tc_name'] += 1
                if show_examples and len(examples['runtime_use']) < show_examples:
                    examples['runtime_use'].append(f'{path}:{node.lineno}: {node.id}')


for dirpath, dirnames, filenames in os.walk(root):
    dirnames[:] = [d for d in dirnames if d not in ('.git', 'node_modules', '__pycache__')]
    for f in filenames:
        if f.endswith('.py') or f.endswith('.pyi'):
            visit_file(os.path.join(dirpath, f))

for k in sorted(c):
    print(f'{k}: {c[k]}')
print('top TYPE_CHECKING names:', tc_names_freq.most_common(25))
print('top names in string annotations:', str_ann_target.most_common(25))
for k, v in examples.items():
    print('--', k)
    for x in v:
        print('  ', x)
if show_files:
    for f in files_tc:
        print('TCFILE', f)

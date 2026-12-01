import ast, os, sys, collections
root = sys.argv[1]
C = collections.Counter()
REC_ITER = {'enumerate', 'zip', 'sorted', 'max', 'min', 'list', 'reversed', 'next', 'iter', 'tuple', 'set', 'filter', 'map', 'any', 'all', 'sum'}
def recish(e):
    # heuristic: self, self.x_ids, records, recs, *_ids attributes
    if isinstance(e, ast.Name):
        return e.id in ('self', 'records', 'recs', 'lines', 'moves', 'partners', 'orders', 'invoices') or e.id.endswith('_ids')
    if isinstance(e, ast.Attribute):
        return e.attr.endswith('_ids') or e.attr.endswith('_id')
    if isinstance(e, ast.Call) and isinstance(e.func, ast.Attribute):
        return e.func.attr in ('filtered', 'sorted', 'search', 'browse', 'mapped', 'sudo', 'with_context', 'exists', 'filtered_domain', 'with_company')
    return False
def is_lit(e):
    return isinstance(e, ast.Constant) or (isinstance(e, ast.UnaryOp) and isinstance(e.operand, ast.Constant))
nfiles = 0
for dp, dn, fn in os.walk(root):
    dn[:] = [d for d in dn if d not in ('node_modules', '.git', 'static', 'lib')]
    for f in fn:
        if not f.endswith('.py'): continue
        p = os.path.join(dp, f)
        try:
            src = open(p, encoding='utf-8').read(); t = ast.parse(src)
        except Exception:
            C['parse_error'] += 1; continue
        nfiles += 1
        for n in ast.walk(t):
            if isinstance(n, ast.BinOp) and isinstance(n.op, (ast.BitOr, ast.Add, ast.BitAnd, ast.Sub)):
                if recish(n.left) or recish(n.right):
                    C['binop_rec_' + type(n.op).__name__] += 1
            if isinstance(n, ast.AugAssign) and isinstance(n.op, (ast.BitOr, ast.Add, ast.BitAnd, ast.Sub)) and recish(n.value):
                C['augassign_rec'] += 1
            if isinstance(n, (ast.Assign,)) and isinstance(n.value, ast.BoolOp):
                C['assign_boolop'] += 1
                if any(recish(v) for v in n.value.values): C['assign_boolop_rec'] += 1
            if isinstance(n, ast.BoolOp):
                C['boolop_all'] += 1
            if isinstance(n, ast.ListComp): C['listcomp'] += 1
            if isinstance(n, ast.SetComp): C['setcomp'] += 1
            if isinstance(n, ast.DictComp): C['dictcomp'] += 1
            if isinstance(n, ast.GeneratorExp): C['genexp'] += 1
            if isinstance(n, (ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)):
                if any(recish(g.iter) for g in n.generators): C['comp_over_rec'] += 1
            if isinstance(n, ast.Call):
                fnm = n.func.attr if isinstance(n.func, ast.Attribute) else (n.func.id if isinstance(n.func, ast.Name) else None)
                if isinstance(n.func, ast.Attribute) and fnm in ('filtered', 'sorted', 'mapped', 'grouped', 'filtered_domain', 'sorted') and any(isinstance(a, ast.Lambda) for a in list(n.args) + [k.value for k in n.keywords]):
                    C['lambda_in_recordset_' + fnm] += 1
                if isinstance(n.func, ast.Name) and fnm in REC_ITER and n.args and recish(n.args[0]):
                    C['builtin_on_rec_' + fnm] += 1
                if isinstance(n.func, ast.Name) and fnm in ('sorted', 'max', 'min') and any(k.arg == 'key' and isinstance(k.value, ast.Lambda) for k in n.keywords):
                    C['builtin_key_lambda'] += 1
                if any(isinstance(a, ast.Starred) for a in n.args): C['call_star_args'] += 1
                if any(k.arg is None for k in n.keywords): C['call_star_kwargs'] += 1
                if isinstance(n.func, ast.Name) and fnm == 'open':
                    mode = None
                    if len(n.args) > 1 and isinstance(n.args[1], ast.Constant): mode = n.args[1].value
                    for k in n.keywords:
                        if k.arg == 'mode' and isinstance(k.value, ast.Constant): mode = k.value.value
                    C['open_mode_' + ('b' if mode and 'b' in str(mode) else 'text')] += 1
                if isinstance(n.func, ast.Name) and fnm == 'cls': C['cls_call'] += 1
                if isinstance(n.func, ast.Call) and isinstance(n.func.func, ast.Name) and n.func.func.id == 'type': C['type_self_call'] += 1
                if isinstance(n.func, ast.Attribute) and n.func.attr == '__class__': C['dunder_class_call'] += 1
                if isinstance(n.func, ast.Name) and fnm == 'NewType': C['NewType'] += 1
            if isinstance(n, ast.Subscript) and isinstance(n.value, ast.Attribute) and n.value.attr == 'env' and isinstance(n.ctx, ast.Load):
                s = n.slice
                if isinstance(s, ast.Constant): C['env_const'] += 1
                elif isinstance(s, ast.Attribute) and s.attr == '_name': C['env_dot_name'] += 1
                elif isinstance(s, ast.Name): C['env_name_var'] += 1
                elif isinstance(s, ast.Attribute): C['env_attr_other'] += 1
                else: C['env_other_' + type(s).__name__] += 1
            if isinstance(n, ast.Assign) and len(n.targets) == 1 and isinstance(n.targets[0], (ast.Tuple, ast.List)):
                if isinstance(n.value, (ast.Tuple, ast.List)): C['unpack_assign_literal'] += 1
                else: C['unpack_assign_nonliteral'] += 1
            if isinstance(n, ast.With) or isinstance(n, ast.AsyncWith):
                for it in n.items:
                    if it.optional_vars is None: C['with_noas'] += 1
                    elif isinstance(it.context_expr, ast.Call): C['with_as_call'] += 1
                    else: C['with_as_' + type(it.context_expr).__name__] += 1
            if isinstance(n, ast.AsyncFunctionDef): C['async_def'] += 1
            if isinstance(n, ast.Await): C['await'] += 1
            if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)):
                has_yield = any(isinstance(x, (ast.Yield, ast.YieldFrom)) for x in ast.walk(n) if x is not n)
                if has_yield:
                    C['generator_def'] += 1
                    if n.returns is None: C['generator_def_unannotated'] += 1
            if hasattr(ast, 'TypeAlias') and isinstance(n, ast.TypeAlias): C['pep695_type_alias'] += 1
            if isinstance(n, ast.Name) and n.id in ('TypeGuard', 'TypeIs', 'TypeAlias', 'Final', 'ClassVar', 'Annotated', 'NoReturn', 'Never', 'Self', 'overload', 'Protocol', 'Callable', 'TypeVar', 'Generic'):
                C['name_' + n.id] += 1
            if isinstance(n, ast.Attribute) and n.attr in ('TypeGuard', 'TypeIs', 'TypeAlias', 'Final', 'ClassVar', 'Annotated', 'NoReturn', 'Never', 'Self', 'overload', 'Protocol', 'Callable', 'TypeVar', 'Generic') and isinstance(n.value, ast.Name) and n.value.id in ('typing', 't', 'typing_extensions'):
                C['name_' + n.attr] += 1
            if isinstance(n, ast.For) and isinstance(n.iter, ast.Call) and isinstance(n.iter.func, ast.Name) and n.iter.func.id in ('enumerate', 'zip') and any(recish(a) for a in n.iter.args):
                C['for_enum_zip_rec'] += 1
C['files'] = nfiles
for k in sorted(C): print(f'{k}\t{C[k]}')

"""Count class/module constructs that synthesize members. usage: python3 -I count.py ROOT [ROOT...] [--files KEY]"""
import ast, os, sys, collections

C = collections.Counter()
F = collections.defaultdict(set)

def name_of(e):
    if isinstance(e, ast.Name): return e.id
    if isinstance(e, ast.Attribute): return name_of(e.value) + "." + e.attr if name_of(e.value) else e.attr
    if isinstance(e, ast.Call): return name_of(e.func) + "()"
    if isinstance(e, ast.Subscript): return name_of(e.value) + "[]"
    return ""

ENUMS = {"Enum", "IntEnum", "StrEnum", "Flag", "IntFlag", "enum.Enum", "enum.IntEnum", "enum.StrEnum", "enum.Flag", "enum.IntFlag"}
MODEL_BASES = ("Model", "AbstractModel", "TransientModel", "BaseModel")

def hit(key, path):
    C[key] += 1
    F[key].add(path)

def is_model_class(cls):
    for b in cls.bases:
        n = name_of(b)
        if n.split(".")[-1] in MODEL_BASES: return True
    for st in cls.body:
        if isinstance(st, ast.Assign) and any(isinstance(t, ast.Name) and t.id in ("_name", "_inherit") for t in st.targets):
            return True
    return False

def visit(tree, path):
    parents = {}
    for node in ast.walk(tree):
        for ch in ast.iter_child_nodes(node):
            parents[ch] = node
    def in_func(n):
        p = parents.get(n)
        while p is not None:
            if isinstance(p, (ast.FunctionDef, ast.AsyncFunctionDef)): return True
            p = parents.get(p)
        return False
    for node in ast.walk(tree):
        if isinstance(node, ast.ClassDef):
            for d in node.decorator_list:
                n = name_of(d)
                if n.split("(")[0] in ("dataclass", "dataclasses.dataclass"): hit("dataclass", path)
                if n.endswith("total_ordering"): hit("total_ordering", path)
                if n.split("(")[0].endswith(("attr.s", "attrs.define", "attr.define", "define", "frozen")): hit("attrs?", path)
            bn = [name_of(b) for b in node.bases]
            if any(b.split(".")[-1] == "NamedTuple" for b in bn): hit("NamedTuple class", path)
            if any(b.split(".")[-1] == "TypedDict" for b in bn): hit("TypedDict class", path)
            if any(b in ENUMS for b in bn): hit("Enum subclass", path)
            if any(b.endswith("()") for b in bn): hit("base is a call", path)
            if any(b.split(".")[-1] in ("BaseModel",) and "pydantic" in b for b in bn): hit("pydantic", path)
            if any(k.arg == "metaclass" for k in node.keywords): hit("metaclass=", path)
            if any(k.arg not in ("metaclass", None) for k in node.keywords): hit("class keyword (init_subclass)", path)
            if in_func(node):
                hit("class in function: model" if is_model_class(node) else "class in function: not a model", path)
            for st in node.body:
                if isinstance(st, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    if st.name in ("__getattr__", "__getattribute__"): hit("class " + st.name, path)
                    if st.name in ("__init_subclass__", "__class_getitem__", "__post_init__", "__set_name__"): hit(st.name, path)
                if isinstance(st, ast.Assign) and any(isinstance(t, ast.Name) and t.id == "__slots__" for t in st.targets): hit("__slots__", path)
                if isinstance(st, (ast.For, ast.While)):
                    for sub in ast.walk(st):
                        if isinstance(sub, ast.Subscript) and isinstance(sub.value, ast.Call) and name_of(sub.value.func) == "locals":
                            hit("locals()[..] in class body loop", path); break
                if isinstance(st, ast.Assign) and any(isinstance(t, ast.Subscript) and isinstance(t.value, ast.Call) and name_of(t.value.func) == "locals" for t in st.targets):
                    hit("locals()[..] in class body", path)
        elif isinstance(node, ast.FunctionDef) and node.name == "__getattr__" and parents.get(node) is tree:
            hit("module __getattr__ (PEP 562)", path)
        elif isinstance(node, ast.Call):
            n = name_of(node.func)
            last = n.split(".")[-1]
            if last == "namedtuple": hit("namedtuple()", path)
            if last == "NamedTuple" and node.args: hit("NamedTuple() functional", path)
            if last == "TypedDict" and node.args: hit("TypedDict() functional", path)
            if n in ENUMS and len(node.args) >= 2 and isinstance(node.args[0], ast.Constant) and isinstance(node.args[0].value, str): hit("Enum() functional", path)
            if n == "type" and len(node.args) == 3: hit("type(name, bases, ns)", path)
            if n == "exec": hit("exec()", path)
            if n == "setattr" and node.args:
                a0 = node.args[0]
                tgt = name_of(a0)
                if tgt and (tgt[:1].isupper() or tgt == "cls"): hit("setattr(Class/cls, ...)", path)
            if n.endswith("_add_field"): hit("_add_field()", path)
        elif isinstance(node, ast.Assign) and parents.get(node) is tree and any(isinstance(t, ast.Name) and t.id == "__all__" for t in node.targets):
            hit("__all__", path)

args = [a for a in sys.argv[1:] if not a.startswith("--")]
show = None
if "--files" in sys.argv:
    show = sys.argv[sys.argv.index("--files") + 1]; args.remove(show)
for root in args:
    for dp, dn, fn in os.walk(root):
        dn[:] = [d for d in dn if d not in ("node_modules", ".git", "static")]
        for f in fn:
            if f.endswith(".py"):
                p = os.path.join(dp, f)
                try:
                    tree = ast.parse(open(p, "rb").read())
                except Exception:
                    continue
                visit(tree, p)
if show:
    for p in sorted(F[show]): print(p)
else:
    for k, v in sorted(C.items()): print(f"{k:40s} {v:6d}  files={len(F[k])}")

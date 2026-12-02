class Item:
    def need(self, a): ...


class Other:
    def need(self, a, b): ...


def get_item() -> Item: ...


def ors(flag):
    a = get_item() or get_item()
    a.need() # OLS01007
    a.need(1)
    b = flag and get_item()
    b.need(1)
    c = get_item() or Other()
    c.need(1, 2, 3) # OLS01007
    c.need(1)
    return (get_item() or get_item()).need() # OLS01007


def narrowed(x: Item | Other):
    return isinstance(x, Item) and x.need() # OLS01007


# `LiteralString` is `str`: the overloads of the methods of `str` give `str`
def strs(p: str):
    p.strip().encode(1, 2, 3) # OLS01007
    p.lower().replace("a", "b").encode(1, 2, 3) # OLS01007
    p.split()[0].encode(1, 2, 3) # OLS01007
    p.strip().encode("utf-8")


class Third:
    def need(self, a, b, c): ...


def func_one(a): ...


def func_two(a, b): ...


# `a and b` is `b`, else a false `a`: what is true is of the type of the last operand
def ands(x: Item, y: Other, flag):
    z = x and y
    z.need(1, 2)
    z.need(1) # OLS01007
    f = func_one and func_two
    f(1, 2)
    w = flag and x or y
    w.need(1)
    w.need(1, 2)
    w.need(1, 2, 3) # OLS01007
    (flag and unknown_thing).need(1, 2, 3) # noqa
    last = x and flag
    last.need(1, 2, 3)


# an operand of an unknown type: the value may be of any
def unknown_operand(self, rec=None, unk=False, count=0, *args, kwonly=None, **kw):
    a = rec or Item()
    a.need(1, 2)
    b = unk or get_item()
    b.need(1, 2)
    c = get_item() or rec
    c.need(1, 2)
    again = rec
    d = again or get_item()
    d.need(1, 2)
    e = kwonly or get_item()
    e.need(1, 2)
    f = kw.get("k") or func_one
    f(1, 2)
    g = kw.pop("cls", None) or Item
    g().need(1, 2)
    h = getattr(self, "foo", None) or get_item()
    h.need(1, 2)
    i = args[0] or get_item()
    i.need(1, 2)
    li = unk or []
    li.index(1, 2, 3, 4)
    rec = rec or get_item()
    rec.need(1, 2)
    k = (rec and unk) or get_item()
    k.need(1, 2)


# `None` and `False` are never the result of an operand before the last one
def optional_operand(m: Item | None, n: Item = None):
    a = m or Item()
    a.need() # OLS01007
    a.need(1)
    b = None or get_item()
    b.need() # OLS01007
    c = n or get_item()
    c.need() # OLS01007
    d = False or m or get_item()
    d.need() # OLS01007


# the same type twice is one type
def same(a: Item, b: Item):
    (a or b).need() # OLS01007
    (a or b or get_item()).need() # OLS01007

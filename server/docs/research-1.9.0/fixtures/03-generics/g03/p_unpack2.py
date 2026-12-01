from .p_limits import Item, pair


def items() -> list[Item]: ...


for i1, x1 in enumerate(items()):
    x1.ping()                   # module: enumerate(list[Item])
for i2, x2 in enumerate([Item()]):
    x2.ping()                   # module: enumerate(list display)
lst = [Item()]
lst[0].ping()                   # module: list display indexed
ma, mb = pair()
mb.ping()                       # module: unpack


def f1():
    for i, x in enumerate(items()):
        x.ping()                # function: enumerate(list[Item])
    for y in items():
        y.ping()                # function: for over list[Item]
    for j, (k, z) in enumerate([(1, Item())]):
        z.ping()
    lst2 = [Item()]
    lst2[0].ping()              # function: list display indexed
    d = {"a": Item()}
    d["a"].ping()               # dict display
    s = {Item()}
    for q in s:
        q.ping()                # set display
    t = (1, Item())
    t[1].ping()                 # tuple display
    a, b = t
    b.ping()                    # tuple display unpack

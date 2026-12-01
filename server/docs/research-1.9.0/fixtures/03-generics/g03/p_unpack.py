from .p_limits import Item, pair


def u1():
    a, b = pair()
    b.ping()                    # unpack call result in function


def u2():
    p = pair()
    a, b = p
    b.ping()                    # unpack variable


(ma, mb) = pair()
mb.ping()                       # module level unpack


def u3():
    a, *rest = pair()
    rest[0].ping()              # star unpack (list[int | Item]) -> unknown ok


def u4(t: tuple[int, Item]):
    a, b = t
    b.ping()                    # param tuple unpack


def u5():
    for i, x in enumerate([Item()]):
        x.ping()                # enumerate list
    for i, (k, x) in enumerate([(1, Item())]):
        x.ping()                # nested enumerate unpack


def sanity():
    Item().ping()
    x = Item()
    x.ping()
    y = pair()[1]
    y.ping()

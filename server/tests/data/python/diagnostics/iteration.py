class Item:
    def need(self, a): ...


def items() -> list[Item]: ...
def mapping() -> dict[str, Item]: ...
def pair() -> tuple[int, Item]: ...
def pairs() -> list[tuple[str, Item]]: ...


def comprehensions():
    [x.need() for x in items()] # OLS01007
    {k: v.need() for k, v in mapping().items()} # OLS01007
    list(y.need() for y in items()) # OLS01007
    [x.need(1) for x in items()]
    [z.need() for w in [items()] for z in w]


def unpacking(param: tuple[int, Item]):
    a, b = pair()
    b.need() # OLS01007
    c, d = param
    d.need() # OLS01007
    first, second = items()
    second.need() # OLS01007
    b.need(1)


def nested_for():
    for i, (k, x) in enumerate(pairs()):
        x.need() # OLS01007
    for k2, x2 in pairs():
        x2.need() # OLS01007

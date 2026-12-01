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
    c.need(1) # OLS01009
    return (get_item() or get_item()).need() # OLS01007


def narrowed(x: Item | Other):
    return isinstance(x, Item) and x.need() # OLS01007


# `LiteralString` is `str`: the overloads of the methods of `str` give `str`
def strs(p: str):
    p.strip().encode(1, 2, 3) # OLS01007
    p.lower().replace("a", "b").encode(1, 2, 3) # OLS01007
    p.split()[0].encode(1, 2, 3) # OLS01007
    p.strip().encode("utf-8")

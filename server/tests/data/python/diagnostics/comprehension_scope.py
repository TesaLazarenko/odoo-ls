class Other:
    def ping(self, a, b): ...


class Item:
    def ping(self, a): ...


def items() -> list[Item]: ...


def shadow(rows):
    x = Other()
    [x.ping(1) for x in items()]
    {x.ping(1) for x in items()}
    {x: x.ping(1) for x in items()}
    list(x.ping(1) for x in items())
    [x.ping(1) for x in rows]
    [[x.ping(1) for x in items()] for y in rows]
    [x.ping(1) for y in rows] # OLS01007
    x.ping(1, 2)
    x.ping(1) # OLS01007
    return [z for z in rows if (w := z)], w


x = Other()
[x.ping(1) for x in items()]
x.ping(1) # OLS01007

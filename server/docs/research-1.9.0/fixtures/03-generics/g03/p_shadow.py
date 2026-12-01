from .p_limits import Item, Other


def items() -> list[Item]: ...


def shadow():
    x = Other()
    [x.ping(1) for x in items()]               # correct Python: x is Item here
    {x.ping(1) for x in items()}
    {1: x.ping(1) for x in items()}
    list(x.ping(1) for x in items())
    x.ping(1, 2)                                # outer x is still Other


def shadow_untyped(rows):
    x = Other()
    [x.ping(1) for x in rows]                   # x of unknown type: must be silent


def shadow_nested(rows):
    y = Other()
    [[y.ping(1) for y in r] for r in rows]


z = Other()
module_level = [z.ping(1) for z in items()]


class C:
    w = Other()
    attr = [w for w in items()]

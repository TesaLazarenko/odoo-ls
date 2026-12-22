import re


def posonly(a, /, b, *args, c, **kwargs):
    if (m := re.match("x", "x")) and m.group(0):
        pass
    elif (n := len("ab")) > 1:
        pass
    while (chunk := posonly(1, 2, c=3)) is None:
        break
    total = sum(y for x in [1, 2] if (y := x * 2))
    adder = lambda: (hidden := 1)
    match total:
        case [first, *rest]:
            pass
        case {"key": value, **others}:
            pass
        case Point(x=px) | Other(px) if (g := px):
            pass
        case str() as text:
            pass
    return m, n, chunk, total, adder, first, rest, value, others, px, g, text


class Point:
    x = 0


class Other:
    __match_args__ = ("x",)


def branches(flag):
    if flag:
        left = 1
    else:
        left = 2
        right = 3
    return left, right

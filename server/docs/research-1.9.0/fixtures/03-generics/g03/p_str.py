import os


def f(p: str):
    p.encode(1, 2, 3, 4)                # sanity: str known
    p.strip().encode(1, 2, 3, 4)        # LiteralString overload
    p.lower().encode(1, 2, 3, 4)
    p.replace("a", "b").encode(1, 2, 3, 4)
    ",".join([p]).encode(1, 2, 3, 4)
    p.format().encode(1, 2, 3, 4)
    p.split()[0].encode(1, 2, 3, 4)
    p.upper(1)                          # arity of an overloaded method
    os.path.join(p, p).encode(1, 2, 3, 4)
    os.path.basename(p).encode(1, 2, 3, 4)
    str(p).encode(1, 2, 3, 4)
    p.removeprefix("a").encode(1, 2, 3, 4)


def maybe_none(p: str):
    import re
    m = re.match("a", p)
    m.group(1).encode(1, 2, 3, 4)       # AnyStr | MaybeNone: open union, not checked
    m.end(1, 2, 3)                      # Match known: end takes <= 1 argument

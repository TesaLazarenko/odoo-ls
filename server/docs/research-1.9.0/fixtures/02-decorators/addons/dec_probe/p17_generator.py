# 17. Generators: the yield type is not inferred, `return <value>` is taken as the result of the call
from contextlib import contextmanager


class Res:
    def one(self, x): ...


def gen(c):
    if c:
        return Res()
    yield 1


@contextmanager
def cm():
    yield Res()


def use():
    gen(1).send(None)            # L21 correct: silent
    gen(1).one()                 # L22 wrong at runtime (AttributeError: a generator has no `one`); the server checks it as Res.one
    for item in gen(0):
        item.bit_length(1)       # L24 probe: OLS01007 if the yield type (int) is known
    with cm() as r:
        r.one()                  # L26 probe: OLS01007 if the yield type (Res) is known

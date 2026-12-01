from .p_limits import Item
from .p_more import Bag, Base, gen3, fetch


def s():
    "a".upper(1)
    b"".decode(1, 2, 3, 4)
    [1].append()
    Item().no_attr
    x = "a"
    x.upper(1)
    y = b"x"
    y.decode(1, 2, 3, 4)


def w(b: Bag):
    with b as it:
        it.ping()
    bb = b
    with bb as it3:
        it3.ping()
    b.__enter__().ping()


class K(Base):
    @classmethod
    def mk(cls):
        cls().ping()
        return cls()

    def other(self):
        type(self)().ping()
        self.__class__().ping()


def g():
    r = gen3()
    r.ping()                    # what does an unannotated generator return? (should be generator)
    fetch().close()             # coroutine.close is fine in Python


def lam():
    f = lambda: Item().ping()
    [Item().ping() for _ in range(3)]
    "a".encode(1, 2, 3, 4)
    ("a" + "b").encode(1, 2, 3, 4)
    ("a" * 2).encode(1, 2, 3, 4)
    f"{1}".encode(1, 2, 3, 4)
    ("%s" % 1).encode(1, 2, 3, 4)
    (not 1).bit_length(1)
    (1 < 2).bit_length(1)

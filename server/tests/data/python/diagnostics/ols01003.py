if input():
    class A:
        def m(self): pass
else:
    class A:
        def m(self): pass

class Test(A):
    pass

class Test2(Test):
    pass

Test2().m(1)

from typing import TYPE_CHECKING

class Item:
    def __init__(self, conn): pass
    def need(self, a): pass

if TYPE_CHECKING:
    _Protocol = Item
else:
    _Protocol = object

class Derived(_Protocol):
    pass

Derived().need()

class Runtime(_Protocol):
    def __init__(self):
        # at run time, the base is `object`: `super()` is not checked against `Item`
        super().__init__()

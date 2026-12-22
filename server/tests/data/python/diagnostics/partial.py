from collections import OrderedDict
from functools import partial, partialmethod


def make(a, b, c) -> OrderedDict:
    return OrderedDict()


p = partial(make, 1)
p(2, 3)
p(2, 3).move_to_end()  # OLS01007
p(2, 3, 4, 5)
p.func
p.args


class A:
    def _set(self, state, flag=False) -> OrderedDict:
        return OrderedDict()

    set_done = partialmethod(_set, 'done')
    set_flag = partialmethod(_set, 'done', flag=True)

    def use(self):
        self.set_done()
        self.set_done().move_to_end()  # OLS01007
        self.set_flag()


A().set_done().move_to_end()  # OLS01007

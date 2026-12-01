# 07. functools.partial / partialmethod
from collections import OrderedDict
from functools import partial, partialmethod


def make(a, b, c) -> OrderedDict:
    return OrderedDict()


p = partial(make, 1)
p(2, 3)                      # L11 correct: silent
p(2, 3).move_to_end()        # L12 probe (partial[OrderedDict])
p(2, 3, 4, 5)                # L13 real error: not expected (partial.__call__ takes *args)
p.func                       # L14 correct
p.args                       # L15 correct


class A:
    def _set(self, state, flag=False) -> OrderedDict:
        return OrderedDict()

    set_done = partialmethod(_set, 'done')
    set_flag = partialmethod(_set, 'done', flag=True)

    def use(self):
        self.set_done()                  # L26 correct: silent
        self.set_done().move_to_end()    # L27 probe
        self.set_flag()                  # L28 correct: silent


A().set_done()                       # L31 correct: silent


# partial as a decorator factory
def tagged(f, tag=None):
    f.tag = tag
    return f


@partial(tagged, tag='x')
def four(a) -> OrderedDict:
    return OrderedDict()


four(1)                      # L45 correct: silent
four(1).move_to_end()        # L46 probe

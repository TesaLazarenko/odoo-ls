# 08. functools.singledispatch / singledispatchmethod
from collections import OrderedDict
from functools import singledispatch, singledispatchmethod


@singledispatch
def fmt(arg) -> OrderedDict:
    return OrderedDict()


@fmt.register
def _(arg: int) -> OrderedDict:
    return OrderedDict()


@fmt.register(list)
def _fmt_list(arg) -> OrderedDict:
    return OrderedDict()


fmt(1)                       # L21 correct: silent
fmt(1).move_to_end()         # L22 probe
fmt(1, 2)                    # L23 real error: checked against fmt?
fmt.dispatch(int)            # L24 correct: silent
fmt.registry                 # L25 correct: silent
_fmt_list([1])               # L26 correct: silent


class Fmt:
    @singledispatchmethod
    def show(self, arg) -> OrderedDict:
        return OrderedDict()

    @show.register
    def _(self, arg: int) -> OrderedDict:
        return OrderedDict()

    @show.register(list)
    def _show_list(self, arg) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self.show(1)                 # L43 correct: silent
        self.show(1).move_to_end()   # L44 probe
        self.show()                  # L45 real error: not expected


Fmt().show(1)                        # L48 correct: silent

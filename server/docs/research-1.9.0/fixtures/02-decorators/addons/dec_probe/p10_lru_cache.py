# 10. functools.lru_cache / cache on methods
import functools
from collections import OrderedDict


class A:
    @functools.lru_cache(maxsize=None)
    def m(self, x) -> OrderedDict:
        return OrderedDict()

    @functools.cache
    def n(self, x) -> OrderedDict:
        return OrderedDict()

    @functools.lru_cache
    def o(self, x) -> OrderedDict:
        return OrderedDict()

    @classmethod
    @functools.cache
    def c(cls, x) -> OrderedDict:
        return OrderedDict()

    @staticmethod
    @functools.lru_cache(maxsize=8)
    def s(x) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self.m(1)                    # L30 correct: silent
        self.m(1).move_to_end()      # L31 probe
        self.n(1)                    # L32 correct: silent
        self.n(1).move_to_end()      # L33 probe
        self.o(1)                    # L34 correct: silent
        self.o(1).move_to_end()      # L35 probe
        A.c(1)                       # L36 correct: silent
        A.c(1).move_to_end()         # L37 probe
        A.s(1)                       # L38 correct: silent
        A.s(1).move_to_end()         # L39 probe
        self.m.cache_clear()         # L40 correct: silent
        A.m(self, 1)                 # L41 correct: silent
        self.m()                     # L42 real error: expected OLS01007


@functools.lru_cache(maxsize=None)
def f(x) -> OrderedDict:
    return OrderedDict()


f(1).move_to_end()                   # L50 probe
f.cache_info()                       # L51 silent


@functools.lru_cache
def g(x) -> OrderedDict:
    return OrderedDict()


g(1).move_to_end()                   # L59 probe: bare @lru_cache on a function
g()                                  # L60 real error

# 11. staticmethod / classmethod over (and under) a custom decorator
import functools
from collections import OrderedDict


def logged(f):
    @functools.wraps(f)
    def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return wrapper


def fixed(f):
    def wrapper(a, b):
        return f(a, b)
    return wrapper


def ident(f):
    return f


class A:
    @staticmethod
    @logged
    def s1(a, b) -> OrderedDict:
        return OrderedDict()

    @classmethod
    @logged
    def c1(cls, a) -> OrderedDict:
        return OrderedDict()

    @classmethod
    @fixed
    def c2(cls, a) -> OrderedDict:
        return OrderedDict()

    @staticmethod
    @ident
    def s2(a) -> OrderedDict:
        return OrderedDict()

    # Order reversed: the custom decorator over staticmethod (Python >= 3.10: staticmethod is callable).
    @ident
    @staticmethod
    def s3(a) -> OrderedDict:
        return OrderedDict()

    @logged
    @classmethod
    def c3(cls, a) -> OrderedDict:
        return OrderedDict()

    def use(self):
        A.s1(1, 2)                   # L56 correct: silent
        A.s1(1, 2).move_to_end()     # L57 probe
        A.s1(1)                      # L58 real error
        A.c1(1)                      # L59 correct: silent
        A.c1(1).move_to_end()        # L60 probe
        A.c2(1)                      # L61 correct: silent (fixed(a, b) bound to cls)
        A.s2(1).move_to_end()        # L62 probe
        A.s3(1)                      # L63 correct: silent
        A.s3(1).move_to_end()        # L64 probe
        self.s3(1)                   # L65 correct: silent
        A.c3(1)                      # L66 correct? (logged(classmethod) -> wrapper calls classmethod object): runtime TypeError

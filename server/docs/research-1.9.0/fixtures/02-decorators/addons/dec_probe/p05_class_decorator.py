# 05. Class decorators
import dataclasses
import functools
from collections import OrderedDict


def to_instance(cls):
    return cls()


@to_instance
class Singleton:
    def get(self) -> OrderedDict:
        return OrderedDict()


Singleton.get()                  # L17 correct in Python (Singleton is an instance): must be silent
Singleton.get().move_to_end()    # L18 probe


def to_factory(cls):
    def make(x):
        return cls()
    return make


@to_factory
class Made:
    def __init__(self):
        pass


Made(1)                          # L33 correct in Python (make(x)): must be silent


@dataclasses.dataclass
class Point:
    x: int
    y: int = 0


Point(1)                         # L42 correct: silent
Point(1, 2, 3)                   # L43 real error: not expected (dataclass __init__ not synthesized)


@functools.total_ordering
class Ordered:
    def __init__(self, a):
        self.a = a

    def __lt__(self, other):
        return self.a < other.a

    def __eq__(self, other):
        return self.a == other.a


Ordered(1) <= Ordered(2)         # L58 silent

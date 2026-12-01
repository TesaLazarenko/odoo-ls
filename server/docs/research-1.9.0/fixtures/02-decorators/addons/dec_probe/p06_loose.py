# 06. Loose: a decorator giving an object or a callable type with other parameters
from collections import OrderedDict
from typing import Callable


def to_int(f) -> Callable[..., int]:
    ...


@to_int
def one(a, b):
    ...


one(1, 2, 3, 4)              # L15 any call accepted (Callable[..., int]): silent is right
one().bit_length()           # L16 correct: silent
one().bit_length(1)          # L17 probe: OLS01007 if the result int is known


def to_fixed(f) -> Callable[[int], OrderedDict]:
    ...


@to_fixed
def two(a, b):
    ...


two(1)                       # L29 correct: silent
two(1, 2)                    # L30 real error (Callable[[int], ...] takes 1): not checked
two(1).move_to_end()         # L31 probe


class Box:
    def __init__(self, f):
        self.f = f

    def __call__(self, x) -> OrderedDict:
        return OrderedDict()

    def extra(self):
        return 1


@Box
def three(a, b):
    ...


three(1)                     # L50 correct in Python (Box.__call__(x)): silent
three(1, 2)                  # L51 real error: not checked
three(1).move_to_end()       # L52 probe
three.extra()                # L53 correct: silent
three.f                      # L54 correct: silent

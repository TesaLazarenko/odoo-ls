from typing import Callable


def _plain(x):
    return x


class Registry:
    on_class = _plain

    def __init__(self, flag):
        self.unaccent = _plain if flag else (lambda x: x)
        self.on_close = lambda: None
        self.bound = self.method

    def method(self, a):
        return a


reg = Registry(True)
reg.unaccent("a")
reg.on_close()
reg.late = _plain
reg.late("a")
reg.bound(1)
reg.on_class()
reg.unaccent()
reg.method(1, 2)


class Guesser:
    guess: callable

    def use(self):
        return self.guess(b"x")


class Runner:
    def __init__(self, is_alive: Callable[[], bool] | None = None):
        self._is_alive = is_alive or (lambda: True)

    def alive(self):
        return self._is_alive()


class Defaults:
    def __init__(self, fn=lambda a: a, hl=_plain, *, kw=lambda: 1):
        self.fn = fn
        self.hl = hl
        self.kw = kw

    def use(self, log=lambda a: None):
        self.fn(1)
        self.hl(1)
        self.kw()
        x = self.fn
        x(1)
        self.log = log
        self.log(2)
        self.fn()

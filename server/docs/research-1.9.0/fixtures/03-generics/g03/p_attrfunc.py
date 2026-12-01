def _plain(x):
    return x


class Reg:
    def __init__(self, flag):
        self.unaccent = _plain if flag else (lambda x: x)
        self.only_func = _plain

    plain_cls_attr = _plain                 # class attribute: IS bound in Python


def use(r: Reg):
    r.unaccent(1)                           # correct Python: plain function in instance dict, not bound
    r.only_func(1)                          # correct
    r.plain_cls_attr()                      # correct: bound method, x = r
    r.plain_cls_attr(1)                     # real error: takes 1 but 2 given


class Closer:
    def __init__(self):
        self._when_closed = lambda: None

    def give_back(self):
        self._when_closed()                 # correct Python: instance lambda is not bound


class Cases:
    guess: callable                         # builtin function used as annotation: not a type

    def test(self):
        self.guess(b"x")                    # correct when a subclass sets guess = staticmethod(f)


class Concrete(Cases):
    guess = staticmethod(_plain)

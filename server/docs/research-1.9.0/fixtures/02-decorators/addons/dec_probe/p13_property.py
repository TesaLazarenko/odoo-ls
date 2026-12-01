# 13. property with a setter / deleter of its own; property() as a call
from collections import OrderedDict


class A:
    def __init__(self):
        self._v = OrderedDict()

    @property
    def v(self) -> OrderedDict:
        return self._v

    @v.setter
    def v(self, value):
        self._v = value

    @v.deleter
    def v(self):
        del self._v

    def _get_w(self) -> OrderedDict:
        return self._v

    def _set_w(self, value):
        self._v = value

    w = property(_get_w, _set_w)

    @property
    def only_get(self) -> OrderedDict:
        return self._v

    # setter under a different name (allowed: the property is the last name bound)
    def _get_x(self) -> OrderedDict:
        return self._v

    x = property(_get_x)

    @x.setter
    def x(self, value):
        self._v = value

    def use(self):
        self.v.move_to_end()             # L44 probe
        self.v = OrderedDict()           # L45 correct: silent
        del self.v                       # L46 correct: silent
        self.w.move_to_end()             # L47 probe
        self.w = OrderedDict()           # L48 correct: silent
        self.only_get.popitem()          # L49 silent
        self.x.move_to_end()             # L50 probe
        self.x = OrderedDict()           # L51 correct: silent
        self.v()                         # L52 real error (not callable)


A().v.move_to_end()                      # L55 probe

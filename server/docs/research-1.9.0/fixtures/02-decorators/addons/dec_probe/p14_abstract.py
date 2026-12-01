# 14. abc.abstractmethod and friends
import abc
from abc import ABC, abstractmethod
from collections import OrderedDict


class Base(ABC):
    @abstractmethod
    def m(self, x) -> OrderedDict:
        ...

    @property
    @abstractmethod
    def p(self) -> OrderedDict:
        ...

    @classmethod
    @abstractmethod
    def c(cls, x) -> OrderedDict:
        ...

    @staticmethod
    @abc.abstractmethod
    def s(x) -> OrderedDict:
        ...

    @abc.abstractproperty
    def old(self) -> OrderedDict:
        ...

    def use(self):
        self.m(1).move_to_end()          # L32 probe
        self.m()                         # L33 real error
        self.p.move_to_end()             # L34 probe
        self.c(1).move_to_end()          # L35 probe
        self.s(1).move_to_end()          # L36 probe
        self.old.move_to_end()           # L37 probe (abstractproperty is a property)
        self.old.popitem()               # L38 correct: silent

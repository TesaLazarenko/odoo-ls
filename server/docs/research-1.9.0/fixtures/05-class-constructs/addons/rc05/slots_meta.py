import abc
import functools
from .probe import Probe


class Slotted:
    __slots__ = ("a", "b")

    def __init__(self):
        self.a = Probe()


Slotted().a.m(1)                    # probe
Slotted().b                         # declared slot, not assigned


class Registry:
    registry = []

    def __init_subclass__(cls, key=None, **kwargs):
        super().__init_subclass__(**kwargs)
        cls.key = key
        Registry.registry.append(cls)


class Reg1(Registry, key="one"):    # class keyword given to __init_subclass__
    pass


Reg1.key                            # set in __init_subclass__


class Box:
    def __class_getitem__(cls, item):
        return cls


Box[int]
Box[int]().m


class Base(abc.ABC):
    @abc.abstractmethod
    def run(self):
        ...

    @property
    @abc.abstractmethod
    def kind(self):
        ...


class Impl(Base):
    def run(self):
        return Probe()

    kind = "impl"


Impl().run().m(1)                   # probe
Base.register(int)                  # ABCMeta.register


@functools.total_ordering
class Ord:
    def __init__(self, v):
        self.v = v

    def __eq__(self, other):
        return self.v == other.v

    def __lt__(self, other):
        return self.v < other.v


Ord(1) >= Ord(2)
Ord(1).__ge__(Ord(2))               # synthesized by total_ordering

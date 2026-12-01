# 09. contextlib.contextmanager / asynccontextmanager
from collections import OrderedDict
from contextlib import asynccontextmanager, contextmanager
from typing import AsyncIterator, Generator, Iterator


@contextmanager
def managed(x) -> Iterator[OrderedDict]:
    yield OrderedDict()


@contextmanager
def managed_gen(x) -> Generator[OrderedDict, None, None]:
    yield OrderedDict()


@contextmanager
def managed_plain(x):
    yield OrderedDict()


def use():
    with managed(1) as a:            # L23 silent
        a.move_to_end()              # L24 probe
    with managed_gen(1) as b:        # L25 silent
        b.move_to_end()              # L26 probe
    with managed_plain(1) as c:      # L27 silent
        c.move_to_end()              # L28 probe (unannotated generator)
    managed()                        # L29 real error: OLS01007


class A:
    @contextmanager
    def ctx(self, x) -> Iterator[OrderedDict]:
        yield OrderedDict()

    @classmethod
    @contextmanager
    def cctx(cls, x) -> Iterator[OrderedDict]:
        yield OrderedDict()

    @staticmethod
    @contextmanager
    def sctx(x) -> Iterator[OrderedDict]:
        yield OrderedDict()

    def use(self):
        with self.ctx(1) as d:       # L48 correct: silent
            d.move_to_end()          # L49 probe
        with A.cctx(1) as e:         # L50 correct: silent
            e.move_to_end()          # L51 probe
        with self.sctx(1) as f:      # L52 correct: silent
            f.move_to_end()          # L53 probe
        self.ctx()                   # L54 real error: OLS01007
        with self.cctx(1) as g:      # L55 correct: silent
            g.popitem()              # L56 silent


@asynccontextmanager
async def amanaged(x) -> AsyncIterator[OrderedDict]:
    yield OrderedDict()


async def ause():
    async with amanaged(1) as h:     # L65 silent
        h.move_to_end()              # L66 probe
    amanaged()                       # L67 real error

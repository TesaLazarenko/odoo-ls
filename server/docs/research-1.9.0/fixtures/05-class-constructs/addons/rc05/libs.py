# pydantic 1.10 and attrs 23.2 (the versions of the Odoo 18 container and of the host)
from typing import List, Optional

import attr
import attrs
from pydantic import BaseModel, parse_obj_as, validator

from .probe import Probe


class Status(BaseModel):
    name: str
    duration: Optional[int] = None
    items: List[str] = []

    class Config:
        arbitrary_types_allowed = True

    @validator("duration", pre=True)
    def _dur(cls, v):
        return v

    def own(self):
        return self.name


st = Status(name="x", duration=1)
st.own(1)                           # probe own method -> OLS01007 expected
st.name.upper()
Status.parse_obj({"name": "x"}).own(1)          # probe classmethod -> Self
st.copy(update={"name": "y"}).own(1)            # probe
parse_obj_as(List[Status], [])[0].own(1)        # probe generic function
st.dict()["name"]
Status(nme="typo")                  # pydantic v1 ignores extra by default: correct in Python


@attr.s(auto_attribs=True)
class A1:
    p: Probe
    n: int = 0


A1(Probe()).p.m(1)                  # probe


@attrs.define
class A2:
    p: Probe
    q: list = attrs.field(factory=list)


A2(Probe()).p.m(1)                  # probe
attrs.evolve(A2(Probe()), q=[]).p.m(1)   # probe: evolve -> same type


@attr.s
class A3:
    x = attr.ib()
    y = attr.ib(default=0)


A3(1).x                             # attr.ib(): attribute of the instance
A3.x                                # at class level: removed by attrs (AttributeError in Python)

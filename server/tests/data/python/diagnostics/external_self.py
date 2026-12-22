from typing import NamedTuple


class Probe:
    def m(self):
        ...


class Pair(NamedTuple):
    a: int
    b: Probe


pr = Pair(1, Probe())
pr._replace(a=2).b.m(1)  # OLS01007
Pair._make([1, Probe()]).b.m(1)  # OLS01007


from pydantic import BaseModel


class Status(BaseModel):
    name: str = "x"

    def own(self):
        ...


st = Status(name="x")
st.copy(update={"name": "y"}).own(1)  # OLS01007
Status.parse_obj({"name": "x"}).own(1)  # OLS01007

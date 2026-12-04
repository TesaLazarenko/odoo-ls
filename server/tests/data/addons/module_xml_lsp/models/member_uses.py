from . import member_cases
from .member_cases import Tank


def use_members(tank: Tank):
    tank.level = tank.level + 1
    tank.fill(1)
    member_cases.depth_of(1)
    return member_cases.width_of(2)

from . import models
from .models.name_places import places_hook


def init_place(env, place_flag=False):
    return init_helper(env, place_flag=place_flag)


def init_helper(env, place_flag=True):
    return place_flag

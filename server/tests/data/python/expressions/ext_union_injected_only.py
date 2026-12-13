import json


class First:
    pass


class Second:
    pass


def set_first():
    json.holder = First()


def set_second():
    json.holder = Second()


def set_none():
    json.maybe = None


def set_int():
    json.maybe = 1


def use():
    return json.holder, json.maybe

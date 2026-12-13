import datetime


class FakeDatetime(datetime.datetime):
    pass


real_datetime = datetime.datetime


def stop():
    datetime.datetime = real_datetime


def start():
    datetime.datetime = FakeDatetime


def use():
    return datetime.datetime


def use_import():
    from datetime import datetime as imported
    return imported


def complete():
    datetime.datet

import datetime


# The same two classes without any assignment to `datetime.datetime`.
class FakeDate(datetime.date):
    pass


class FakeDatetime(datetime.datetime, FakeDate):
    pass


def replace_tzinfo(e: FakeDatetime):
    return e.replace(tzinfo=datetime.UTC)  # valid


def replace_year(e: FakeDatetime):
    return e.replace(year=2000)  # valid


def wrong_keyword(e: FakeDatetime):
    return e.replace(nonexistent=1)  # wrong

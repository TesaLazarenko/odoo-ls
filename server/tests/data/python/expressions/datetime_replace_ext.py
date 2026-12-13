import datetime as dt


# Shaped like freezegun: a datetime subclass with two bases, one of them a subclass of `date`,
# and `datetime.datetime = FakeDatetime` assigned at run time.
class FakeDate(dt.date):
    pass


class FakeDatetime(dt.datetime, FakeDate):
    pass


def start():
    dt.datetime = FakeDatetime


# imported after the assignment is known (a project's file is built after freezegun is loaded)
from datetime import UTC, datetime  # noqa: E402


def astimezone_then_replace(day, tz):
    local = dt.datetime.combine(day, dt.time.min, tzinfo=tz)
    return local.astimezone(dt.UTC).replace(tzinfo=None)  # valid


def now_then_replace():
    return dt.datetime.now(dt.UTC).replace(tzinfo=None)  # valid


def constructor_then_replace(i, tz):
    local = datetime(i // 12, i % 12 + 1, 1, tzinfo=tz)
    return local.astimezone(UTC).replace(tzinfo=None)  # valid


def parameter_replace(e: datetime):
    return e.replace(tzinfo=UTC)  # valid


def wrong_keyword(e: datetime):
    return e.replace(nonexistent=1)  # wrong


def wrong_positional(e: datetime):
    return e.replace(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)  # wrong

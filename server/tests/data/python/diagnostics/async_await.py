import asyncio
from typing import AsyncIterator, Awaitable


class Item:
    def ping(self, a): ...


async def fetch() -> Item: ...
async def agen() -> AsyncIterator[Item]:
    yield Item()


def awaitable() -> Awaitable[Item]: ...


async def asyncs():
    (await fetch()).ping()  # OLS01007
    (await awaitable()).ping()  # OLS01007
    fetch().ping()  # OLS01013
    async for a in agen():
        a.ping()  # OLS01007
    t = asyncio.create_task(fetch())
    (await t).ping()  # OLS01007

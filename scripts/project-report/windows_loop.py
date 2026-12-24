"""Socket-free asyncio for local signing and verification in the Windows helper."""

import asyncio
import selectors
import threading


class LocalSelector(selectors.BaseSelector):
    # The default Windows loop opens a loopback TCP socket pair just to wake
    # up its scheduler. Only timers and async tasks are needed, never I/O.
    def __init__(self):
        self.ready = threading.Event()

    def select(self, timeout=None):
        self.ready.wait(timeout)
        self.ready.clear()
        return []

    def register(self, fileobj, events, data=None):
        raise PermissionError()

    def unregister(self, fileobj):
        raise KeyError(fileobj)

    def get_map(self):
        return {}


class LocalLoop(asyncio.SelectorEventLoop):
    def __init__(self):
        super().__init__(LocalSelector())

    def _make_self_pipe(self):
        pass

    def _close_self_pipe(self):
        pass

    def _write_to_self(self):
        if self._selector is not None:
            self._selector.ready.set()


class LocalPolicy(asyncio.WindowsSelectorEventLoopPolicy):
    def new_event_loop(self):
        return LocalLoop()


def install():
    asyncio.set_event_loop_policy(LocalPolicy())

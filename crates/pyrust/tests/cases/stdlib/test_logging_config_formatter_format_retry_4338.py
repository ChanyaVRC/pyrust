"""dictConfig retries a custom '()' formatter factory with 'fmt' when it rejects 'format' (#4338)."""

import logging
import logging.config

calls = []


class OldStyle(logging.Formatter):
    def __init__(self, fmt=None, datefmt=None):
        calls.append(("OldStyle", fmt, datefmt))
        super().__init__(fmt, datefmt)


def strict(format=None, other=None):
    calls.append(("strict", format, other))
    return logging.Formatter(format)


def broken(**kwargs):
    calls.append(("broken", sorted(kwargs)))
    raise TypeError("unrelated failure")


def mentions(**kwargs):
    calls.append(("mentions", sorted(kwargs)))
    raise TypeError("bad 'format' value")


def configure(factory, extra=None):
    formatter = {"()": factory, "format": "%(levelname)s|%(message)s"}
    formatter.update(extra or {})
    logging.config.dictConfig({"version": 1, "formatters": {"f": formatter}})


configure(OldStyle)
configure(OldStyle, {"datefmt": "%H"})
configure(strict, {"other": 1})
for factory in (broken, mentions):
    try:
        configure(factory)
    except ValueError as e:
        print(factory.__name__, type(e).__name__)
for call in calls:
    print(call)

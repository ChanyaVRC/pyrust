# CPython 3.12.3 parity for the native `dataclasses` port (issue #3554) under
# `from __future__ import annotations`: every annotation is a string, so
# ClassVar / InitVar / KW_ONLY are recognised through `_is_type`'s module
# lookup (bare names, module-qualified names, aliased modules) and the
# generated `__doc__` shows the quoted annotations.
from __future__ import annotations

import dataclasses
import dataclasses as dc
import typing
import typing as t
from dataclasses import KW_ONLY, InitVar, asdict, dataclass, field, fields, replace
from typing import ClassVar, List


@dataclass
class Config:
    name: str
    count: int = 0
    registry: ClassVar[dict] = {}
    qualified: typing.ClassVar[int] = 1
    aliased: t.ClassVar[int] = 2
    bare: ClassVar = 3
    seed: InitVar[int] = 7
    seed2: dataclasses.InitVar[int] = 8
    seed3: dc.InitVar[int] = 9
    items: List[int] = field(default_factory=list)
    _: KW_ONLY
    flag: bool = False

    def __post_init__(self, seed, seed2, seed3):
        self.seeds = (seed, seed2, seed3)


c = Config("app", 2, 1, 2, 3, [4], flag=True)
print(c, c.seeds)
print([f.name for f in fields(Config)])
print({name: f._field_type for name, f in Config.__dataclass_fields__.items()})
print({name: f.type for name, f in Config.__dataclass_fields__.items()})
print(Config.__doc__)
print(Config.__match_args__, Config.registry, Config.qualified, Config.aliased, Config.bare)
print(asdict(c), replace(c, count=5, seed=0, seed2=0, seed3=0))
print(Config.__init__.__annotations__)


@dataclass
class QualifiedKwOnly:
    a: int
    _: dataclasses.KW_ONLY
    b: int = 2


print(QualifiedKwOnly(1, b=3), QualifiedKwOnly.__match_args__, list(QualifiedKwOnly.__dataclass_fields__))


@dataclass
class AliasKwOnly:
    a: int
    _: dc.KW_ONLY
    b: int = 2


print(AliasKwOnly(1, b=3), AliasKwOnly.__doc__)


@dataclass
class NotAClassVar:
    # `typing` is not bound to this name here, so this is a regular field.
    x: notmodule.ClassVar[int] = 1  # noqa: F821
    y: Unknown = 2  # noqa: F821


print([f.name for f in fields(NotAClassVar)], NotAClassVar())

try:

    @dataclass
    class TwoMarkers:
        a: int
        _: KW_ONLY
        b: int = 0
        __: dataclasses.KW_ONLY

except TypeError as exc:
    print("TypeError:", exc)

try:

    @dataclass
    class StringClassVarFactory:
        x: ClassVar[list] = field(default_factory=list)

except TypeError as exc:
    print("TypeError:", exc)


@dataclass(frozen=True, order=True)
class Ranked:
    rank: int
    label: str = field(compare=False, default="")


print(sorted([Ranked(3, "c"), Ranked(1, "a"), Ranked(2, "b")]), Ranked.__doc__)
print("done")

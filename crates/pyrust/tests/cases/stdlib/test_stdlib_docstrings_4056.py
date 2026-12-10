"""CPython 3.12.3 differential parity for stdlib __doc__ gap closure (#4056)."""

import warnings

warnings.simplefilter("ignore", DeprecationWarning)

import _abc
import _asyncio
import _bisect
import _blake2
import _collections
import _collections_abc
import _contextvars
import _csv
import _datetime
import _decimal
import _frozen_importlib_external
import _functools
import _hashlib
import _heapq
import _io
import _json
import _opcode
import _operator
import _pydecimal
import _pyio
import _pylong
import _stat
import _statistics
import _struct
import _thread
import _threading_local
import _tokenize
import _typing
import _warnings
import _zoneinfo
import aifc
import ast
import asyncio.base_events
import asyncio.selector_events
import asyncio.subprocess
import audioop
import cgi
import cgitb
import chunk
import collections
import collections.abc
import csv
import ctypes._aix
import decimal
import email._header_value_parser
import encodings.ascii
import encodings.base64_codec
import encodings.charmap
import encodings.cp1252
import encodings.euc_jp
import encodings.gb18030
import encodings.hex_codec
import encodings.latin_1
import encodings.rot_13
import encodings.shift_jis
import encodings.undefined
import encodings.utf_16
import encodings.utf_32
import encodings.utf_8
import enum
import functools
import hashlib
import hmac
import importlib.abc
import importlib.machinery
import importlib.metadata
import importlib.resources.abc
import importlib.resources.simple
import json.encoder
import json.scanner
import mailcap
import multiprocessing
import multiprocessing.context
import nntplib
import os
import pipes
import pstats
import random
import re
import socket
import sqlite3
import ssl
import sunau
import sys
import telnetlib
import threading
import time
import tokenize
import types
import typing
import unittest
import urllib.request
import uu
import xdrlib
import xml.etree.ElementTree
import zoneinfo


def show(label, obj):
    doc = obj.__doc__
    print(f"{label}: {doc!r}")


# ── 1. Module-level __doc__ ──────────────────────────────────────────────────
print("== module __doc__ ==")
for name, mod in [
    ("encodings.utf_8", encodings.utf_8),
    ("encodings.ascii", encodings.ascii),
    ("encodings.latin_1", encodings.latin_1),
    ("encodings.cp1252", encodings.cp1252),
    ("encodings.base64_codec", encodings.base64_codec),
    ("encodings.hex_codec", encodings.hex_codec),
    ("encodings.rot_13", encodings.rot_13),
    ("encodings.utf_16", encodings.utf_16),
    ("encodings.utf_32", encodings.utf_32),
    ("encodings.charmap", encodings.charmap),
    ("encodings.undefined", encodings.undefined),
    ("encodings.shift_jis", encodings.shift_jis),
    ("aifc", aifc),
    ("audioop", audioop),
    ("cgi", cgi),
    ("cgitb", cgitb),
    ("chunk", chunk),
    ("mailcap", mailcap),
    ("nntplib", nntplib),
    ("pipes", pipes),
    ("sunau", sunau),
    ("telnetlib", telnetlib),
    ("uu", uu),
    ("xdrlib", xdrlib),
    ("_abc", _abc),
    ("_asyncio", _asyncio),
    ("_bisect", _bisect),
    ("_blake2", _blake2),
    ("_collections", _collections),
    ("_contextvars", _contextvars),
    ("_csv", _csv),
    ("_datetime", _datetime),
    ("_decimal", _decimal),
    ("_functools", _functools),
    ("_hashlib", _hashlib),
    ("_heapq", _heapq),
    ("_io", _io),
    ("_opcode", _opcode),
    ("_operator", _operator),
    ("_pydecimal", _pydecimal),
    ("_pyio", _pyio),
    ("_pylong", _pylong),
    ("_stat", _stat),
    ("_statistics", _statistics),
    ("_struct", _struct),
    ("_thread", _thread),
    ("_threading_local", _threading_local),
    ("_tokenize", _tokenize),
    ("_typing", _typing),
    ("_warnings", _warnings),
    ("_zoneinfo", _zoneinfo),
    ("ast", ast),
    ("csv", csv),
    ("ctypes._aix", ctypes._aix),
    ("email._header_value_parser", email._header_value_parser),
    ("hashlib", hashlib),
    ("hmac", hmac),
    ("sqlite3", sqlite3),
    ("tokenize", tokenize),
    ("unittest", unittest),
    ("xml.etree.ElementTree", xml.etree.ElementTree),
    ("zoneinfo", zoneinfo),
]:
    assert vars(mod)["__doc__"] == mod.__doc__, name
    show(f"mod:{name}", mod)

if sys.platform == "win32":
    import _msi
    import _wmi
    import encodings.mbcs
    import encodings.oem
    import msilib

    for name, mod in [
        ("encodings.mbcs", encodings.mbcs),
        ("encodings.oem", encodings.oem),
        ("_msi", _msi),
        ("msilib", msilib),
        ("_wmi", _wmi),
    ]:
        show(f"win_mod:{name}", mod)
    for label, obj in [
        ("_msi.OpenDatabase", _msi.OpenDatabase),
        ("msilib.Directory.add_file", msilib.Directory.add_file),
    ]:
        show(f"win:{label}", obj)

# ── 2. Public names, special forms, enums, and C descriptor types ────────────
print("== public names, special forms & enums ==")
for label, obj in [
    ("typing.Optional", typing.Optional),
    ("typing.Union", typing.Union),
    ("typing.Callable", typing.Callable),
    ("typing.ClassVar", typing.ClassVar),
    ("typing.Final", typing.Final),
    ("typing.Literal", typing.Literal),
    ("typing.List", typing.List),
    ("typing.Dict", typing.Dict),
    ("typing.Set", typing.Set),
    ("typing.FrozenSet", typing.FrozenSet),
    ("typing.Tuple", typing.Tuple),
    ("typing.Type", typing.Type),
    ("typing.TypeVar", typing.TypeVar),
    ("typing.ParamSpec", typing.ParamSpec),
    ("typing.ParamSpecArgs", typing.ParamSpecArgs),
    ("typing.ParamSpecKwargs", typing.ParamSpecKwargs),
    ("typing.TypeAliasType", typing.TypeAliasType),
    ("typing.TypeVarTuple", typing.TypeVarTuple),
    ("typing.AnyStr", typing.AnyStr),
    ("typing.T", typing.T),
    ("_typing.TypeVar", _typing.TypeVar),
    ("enum.global_str", enum.global_str),
    ("enum.global_enum_repr", enum.global_enum_repr),
    ("enum.global_flag_repr", enum.global_flag_repr),
    ("re.RegexFlag", re.RegexFlag),
    ("re.IGNORECASE", re.IGNORECASE),
    ("socket.AddressFamily", socket.AddressFamily),
    ("socket.AF_INET", socket.AF_INET),
    ("socket.SocketKind", socket.SocketKind),
    ("socket.MsgFlag", socket.MsgFlag),
    ("socket.AddressInfo", socket.AddressInfo),
    ("ssl.AlertDescription", ssl.AlertDescription),
    ("ssl.Options", ssl.Options),
    ("ssl.Purpose", ssl.Purpose),
    ("ssl.SSLErrorNumber", ssl.SSLErrorNumber),
    ("ssl.TLSVersion", ssl.TLSVersion),
    ("ssl.VerifyFlags", ssl.VerifyFlags),
    ("ssl.VerifyMode", ssl.VerifyMode),
    ("ssl.PROTOCOL_TLS_CLIENT", ssl.PROTOCOL_TLS_CLIENT),
    ("pstats.SortKey", pstats.SortKey),
    ("audioop.add", audioop.add),
    ("audioop.rms", audioop.rms),
    ("cgi.FieldStorage", cgi.FieldStorage),
    ("cgi.parse_header", cgi.parse_header),
    ("cgitb.enable", cgitb.enable),
    ("mailcap.getcaps", mailcap.getcaps),
    ("nntplib.NNTPError", nntplib.NNTPError),
    ("nntplib.decode_header", nntplib.decode_header),
    ("pipes.Template", pipes.Template),
    ("telnetlib.Telnet", telnetlib.Telnet),
    ("uu.encode", uu.encode),
    ("xdrlib.Packer", xdrlib.Packer),
    ("_hashlib.get_fips_mode", _hashlib.get_fips_mode),
    ("_opcode.get_specialization_stats", _opcode.get_specialization_stats),
    ("_thread.interrupt_main", _thread.interrupt_main),
    ("_thread.daemon_threads_allowed", _thread.daemon_threads_allowed),
    ("multiprocessing.get_all_start_methods", multiprocessing.get_all_start_methods),
    ("decimal.Clamped", decimal.Clamped),
    ("urllib.request.getproxies", urllib.request.getproxies),
    ("urllib.request.proxy_bypass", urllib.request.proxy_bypass),
]:
    show(label, obj)

print("== types descriptor classes ==")
for name in [
    "BuiltinFunctionType",
    "BuiltinMethodType",
    "ClassMethodDescriptorType",
    "GetSetDescriptorType",
    "MemberDescriptorType",
    "MethodDescriptorType",
    "MethodWrapperType",
    "WrapperDescriptorType",
]:
    cls = getattr(types, name)
    print(f"types.{name}: {type(cls.__doc__).__name__} {cls.__doc__!r}")

# ── 3. Class methods, properties, and structseq descriptors ──────────────────
print("== class methods & descriptors ==")
for label, obj in [
    ("cgi.FieldStorage.getvalue", cgi.FieldStorage.getvalue),
    ("cgi.FieldStorage.getfirst", cgi.FieldStorage.getfirst),
    ("cgi.FieldStorage.getlist", cgi.FieldStorage.getlist),
    ("cgi.FieldStorage.keys", cgi.FieldStorage.keys),
    ("chunk.Chunk.getname", chunk.Chunk.getname),
    ("chunk.Chunk.getsize", chunk.Chunk.getsize),
    ("chunk.Chunk.read", chunk.Chunk.read),
    ("chunk.Chunk.seek", chunk.Chunk.seek),
    ("chunk.Chunk.skip", chunk.Chunk.skip),
    ("collections.deque.maxlen", collections.deque.maxlen),
    ("collections.defaultdict.default_factory", collections.defaultdict.default_factory),
    ("collections.abc.AsyncGenerator.asend", collections.abc.AsyncGenerator.asend),
    ("collections.abc.Coroutine.send", collections.abc.Coroutine.send),
    ("collections.abc.Generator.send", collections.abc.Generator.send),
    ("collections.abc.MutableSequence.insert", collections.abc.MutableSequence.insert),
    ("collections.abc.MutableSet.add", collections.abc.MutableSet.add),
    ("collections.abc.MutableSet.discard", collections.abc.MutableSet.discard),
    ("_collections_abc.Generator.send", _collections_abc.Generator.send),
    ("importlib.abc.ExecutionLoader.get_filename", importlib.abc.ExecutionLoader.get_filename),
    ("importlib.abc.InspectLoader.get_source", importlib.abc.InspectLoader.get_source),
    ("importlib.abc.ResourceLoader.get_data", importlib.abc.ResourceLoader.get_data),
    ("importlib.resources.abc.ResourceReader.open_resource", importlib.resources.abc.ResourceReader.open_resource),
    ("importlib.resources.abc.Traversable.iterdir", importlib.resources.abc.Traversable.iterdir),
    ("importlib.resources.abc.Traversable.name", importlib.resources.abc.Traversable.name),
    ("importlib.resources.simple.SimpleReader.children", importlib.resources.simple.SimpleReader.children),
    ("importlib.resources.simple.SimpleReader.package", importlib.resources.simple.SimpleReader.package),
    ("importlib.metadata.DistributionFinder.Context", importlib.metadata.DistributionFinder.Context),
    ("_frozen_importlib_external.FileLoader.get_data", _frozen_importlib_external.FileLoader.get_data),
    ("_frozen_importlib_external.FileLoader.get_filename", _frozen_importlib_external.FileLoader.get_filename),
    ("_frozen_importlib_external.SourceLoader.get_code", _frozen_importlib_external.SourceLoader.get_code),
    ("_frozen_importlib_external.SourceLoader.get_source", _frozen_importlib_external.SourceLoader.get_source),
    ("importlib.machinery.SourceFileLoader.get_data", importlib.machinery.SourceFileLoader.get_data),
    ("asyncio.base_events.BaseEventLoop.sock_recv", asyncio.base_events.BaseEventLoop.sock_recv),
    ("asyncio.selector_events.BaseSelectorEventLoop.add_reader", asyncio.selector_events.BaseSelectorEventLoop.add_reader),
    ("asyncio.selector_events.BaseSelectorEventLoop.remove_reader", asyncio.selector_events.BaseSelectorEventLoop.remove_reader),
    ("asyncio.selector_events.BaseSelectorEventLoop.add_writer", asyncio.selector_events.BaseSelectorEventLoop.add_writer),
    ("asyncio.selector_events.BaseSelectorEventLoop.remove_writer", asyncio.selector_events.BaseSelectorEventLoop.remove_writer),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_recv", asyncio.selector_events.BaseSelectorEventLoop.sock_recv),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_recv_into", asyncio.selector_events.BaseSelectorEventLoop.sock_recv_into),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_sendall", asyncio.selector_events.BaseSelectorEventLoop.sock_sendall),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_connect", asyncio.selector_events.BaseSelectorEventLoop.sock_connect),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_accept", asyncio.selector_events.BaseSelectorEventLoop.sock_accept),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_recvfrom", asyncio.selector_events.BaseSelectorEventLoop.sock_recvfrom),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_recvfrom_into", asyncio.selector_events.BaseSelectorEventLoop.sock_recvfrom_into),
    ("asyncio.selector_events.BaseSelectorEventLoop.sock_sendto", asyncio.selector_events.BaseSelectorEventLoop.sock_sendto),
    ("asyncio.subprocess.Process.wait", asyncio.subprocess.Process.wait),
    ("encodings.shift_jis.Codec.encode", encodings.shift_jis.Codec.encode),
    ("encodings.shift_jis.Codec.decode", encodings.shift_jis.Codec.decode),
    ("encodings.euc_jp.Codec.encode", encodings.euc_jp.Codec.encode),
    ("encodings.gb18030.Codec.decode", encodings.gb18030.Codec.decode),
    ("nntplib.NNTP.article", nntplib.NNTP.article),
    ("nntplib.NNTP.capabilities", nntplib.NNTP.capabilities),
    ("nntplib.NNTP.group", nntplib.NNTP.group),
    ("telnetlib.Telnet.open", telnetlib.Telnet.open),
    ("telnetlib.Telnet.expect", telnetlib.Telnet.expect),
    ("telnetlib.Telnet.read_until", telnetlib.Telnet.read_until),
    ("pipes.Template.append", pipes.Template.append),
    ("pipes.Template.clone", pipes.Template.clone),
    ("os.stat_result.st_mode", os.stat_result.st_mode),
    ("os.stat_result.st_size", os.stat_result.st_size),
    ("os.stat_result.st_mtime", os.stat_result.st_mtime),
    ("os.terminal_size.columns", os.terminal_size.columns),
    ("time.struct_time.tm_year", time.struct_time.tm_year),
    ("time.struct_time.tm_mon", time.struct_time.tm_mon),
    ("threading.ExceptHookArgs.exc_type", threading.ExceptHookArgs.exc_type),
    ("typing.ParamSpec.args", typing.ParamSpec.args),
    ("typing.ParamSpec.kwargs", typing.ParamSpec.kwargs),
    ("ast.Constant.n", ast.Constant.n),
    ("ast.Constant.s", ast.Constant.s),
    ("ast.Tuple.dims", ast.Tuple.dims),
    ("json.encoder.c_make_encoder.default", json.encoder.c_make_encoder.default),
    ("json.scanner.c_make_scanner.strict", json.scanner.c_make_scanner.strict),
    ("_json.make_encoder.default", _json.make_encoder.default),
    ("_json.make_scanner.strict", _json.make_scanner.strict),
    ("_hashlib.HASH.update", _hashlib.HASH.update),
    ("_hashlib.HASH.digest", _hashlib.HASH.digest),
    ("_hashlib.HASH.hexdigest", _hashlib.HASH.hexdigest),
    ("_hashlib.HASH.copy", _hashlib.HASH.copy),
    ("_csv.Writer.writerow", _csv.Writer.writerow),
    ("_csv.Writer.writerows", _csv.Writer.writerows),
    ("random.SystemRandom.getstate", random.SystemRandom.getstate),
    ("random.SystemRandom.setstate", random.SystemRandom.setstate),
    ("functools.singledispatchmethod", functools.singledispatchmethod),
    ("functools.singledispatchmethod.register", functools.singledispatchmethod.register),
    ("functools.partialmethod", functools.partialmethod),
    ("multiprocessing.context.DefaultContext.get_all_start_methods", multiprocessing.context.DefaultContext.get_all_start_methods),
]:
    show(label, obj)

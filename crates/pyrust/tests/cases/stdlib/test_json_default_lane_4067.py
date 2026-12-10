"""CPython 3.12.3 parity suite for json.loads / json.dumps pristine-default lane (#4067)."""

from decimal import Decimal
import importlib
import json
import math
import sys


def expect_decode_err(label, s):
    try:
        json.loads(s)
    except json.JSONDecodeError as exc:
        print(
            label,
            type(exc).__name__,
            exc.msg,
            exc.pos,
            exc.lineno,
            exc.colno,
            str(exc),
        )
    else:
        raise AssertionError(f"expected JSONDecodeError for {label}")


def expect_exc(label, fn):
    try:
        fn()
    except Exception as exc:
        print(label, type(exc).__name__, str(exc))
    else:
        raise AssertionError(f"expected exception for {label}")


# 1. Warm up pristine default lane (loads + dumps + roundtrip).
sample = {"a": 1, "b": [2, 3, True, False, None, -0.0, 1.5], "c": "hello\n\t\"\\"}
dumped = json.dumps(sample)
print("default_dumps:", dumped)
loaded = json.loads(dumped)
print("default_loads:", loaded)
assert loaded == sample
print("default_dumps_str:", json.dumps("plain\u00e9\U0001f600"))
print("default_loads_str:", json.loads('"plain\\u00e9\\ud83d\\ude00"'))
print("default_kw_first_loads:", json.loads(s='{"k": 42}'))
print("default_kw_first_dumps:", json.dumps(obj={"k": 42}))

# 2. bytes / bytearray inputs across UTF-8, UTF-8-SIG, UTF-16, UTF-32.
for enc in ("utf-8", "utf-8-sig", "utf-16", "utf-16-le", "utf-16-be", "utf-32", "utf-32-le", "utf-32-be"):
    raw = '{"x": "é", "n": 7}'.encode(enc)
    print("bytes", enc, json.loads(raw))
    print("bytearray", enc, json.loads(bytearray(raw)))
expect_exc("loads_bad_type", lambda: json.loads(123))

# 3. BOM, Extra data, Expecting value, ASCII & non-ASCII whitespace, multi-byte positions.
expect_decode_err("bom", "\ufeff{}")
expect_decode_err("empty", "")
expect_decode_err("ws_only", " \t\n  ")
expect_decode_err("extra_ascii", '{"a": 1}  extra')
expect_decode_err("extra_multiline", '{"a": 1}\n  tail')
expect_decode_err("extra_utf8", '"é"\n  extra')
expect_decode_err("non_ascii_ws_lead", " \u00a0{}")
expect_decode_err("non_ascii_ws_trail", "{}\u00a0")
print("ascii_ws_ok:", json.loads(" \t\n\r{\"a\": 1, \"b\": [2, 3]} \n\r\t "))

# 4. Unrelated class mutation must not break pristine lane or behavior.
class _Unrelated:
    pass

_Unrelated.attr = 99
print("after_unrelated_class_mut:", json.loads('{"u": 1}'), json.dumps({"u": 1}))

# 5. Monkey-patching json._default_decoder (and restoring).
orig_default_decoder = json._default_decoder
try:
    json._default_decoder = json.JSONDecoder(object_hook=lambda d: ("hooked", sorted(d.items())))
    print("patched_default_decoder:", json.loads('{"b": 2, "a": 1}'))
finally:
    json._default_decoder = orig_default_decoder
print("restored_default_decoder:", json.loads('{"b": 2, "a": 1}'))

# 6. Monkey-patching JSONDecoder.decode and JSONDecoder.raw_decode (class stamp invalidation).
orig_cls_decode = json.JSONDecoder.decode
try:
    json.JSONDecoder.decode = lambda self, s: ("cls_decode", s)
    print("patched_cls_decode:", json.loads('{"x": 1}'))
finally:
    json.JSONDecoder.decode = orig_cls_decode
print("restored_cls_decode:", json.loads('{"x": 1}'))

orig_cls_raw_decode = json.JSONDecoder.raw_decode
try:
    json.JSONDecoder.raw_decode = lambda self, s, idx=0: (("cls_raw", s[idx:]), len(s))
    print("patched_cls_raw_decode:", json.loads(' {"x": 1}'))
finally:
    json.JSONDecoder.raw_decode = orig_cls_raw_decode
print("restored_cls_raw_decode:", json.loads(' {"x": 1}'))

# 7. Monkey-patching instance attributes on json._default_decoder (scan_once, decode, raw_decode).
orig_scan_once = json._default_decoder.scan_once
try:
    json._default_decoder.scan_once = lambda s, idx: (("inst_scan", s[idx:]), len(s))
    print("patched_inst_scan_once:", json.loads('{"z": 3}'))
finally:
    json._default_decoder.scan_once = orig_scan_once
print("restored_inst_scan_once:", json.loads('{"z": 3}'))

json._default_decoder.decode = lambda s: ("inst_decode", s)
try:
    print("patched_inst_decode:", json.loads('{"z": 4}'))
finally:
    del json._default_decoder.decode
print("restored_inst_decode:", json.loads('{"z": 4}'))

json._default_decoder.raw_decode = lambda s, idx=0: (("inst_raw", idx), len(s))
try:
    print("patched_inst_raw_decode:", json.loads('  {"z": 5}'))
finally:
    del json._default_decoder.raw_decode
print("restored_inst_raw_decode:", json.loads('  {"z": 5}'))

# 8. Monkey-patching json._default_encoder, JSONEncoder methods/class attrs, and every instance attr.
orig_default_encoder = json._default_encoder
try:
    json._default_encoder = json.JSONEncoder(sort_keys=True, separators=(",", ":"))
    print("patched_default_encoder:", json.dumps({"b": 1, "a": 2}))
finally:
    json._default_encoder = orig_default_encoder
print("restored_default_encoder:", json.dumps({"b": 1, "a": 2}))

orig_cls_encode = json.JSONEncoder.encode
try:
    json.JSONEncoder.encode = lambda self, o: f"CLS_ENC:{o!r}"
    print("patched_cls_encode:", json.dumps({"a": 1}))
finally:
    json.JSONEncoder.encode = orig_cls_encode
print("restored_cls_encode:", json.dumps({"a": 1}))

orig_cls_default = json.JSONEncoder.default
try:
    json.JSONEncoder.default = lambda self, o: f"CLS_DEF:{type(o).__name__}"
    print("patched_cls_default:", json.dumps({1, 2}))
finally:
    json.JSONEncoder.default = orig_cls_default
expect_exc("restored_cls_default", lambda: json.dumps({1, 2}))

orig_cls_item_sep = json.JSONEncoder.item_separator
orig_cls_key_sep = json.JSONEncoder.key_separator
try:
    json.JSONEncoder.item_separator = ","
    json.JSONEncoder.key_separator = "="
    print("patched_cls_seps:", json.dumps({"a": 1, "b": 2}))
finally:
    json.JSONEncoder.item_separator = orig_cls_item_sep
    json.JSONEncoder.key_separator = orig_cls_key_sep
print("restored_cls_seps:", json.dumps({"a": 1, "b": 2}))

# Mutate each attribute on json._default_encoder one by one and restore.
enc = json._default_encoder

enc.sort_keys = True
try:
    print("mut_sort_keys:", json.dumps({"b": 1, "a": 2}))
finally:
    enc.sort_keys = False
print("rest_sort_keys:", json.dumps({"b": 1, "a": 2}))

enc.ensure_ascii = False
try:
    print("mut_ensure_ascii:", json.dumps({"k": "é"}))
finally:
    enc.ensure_ascii = True
print("rest_ensure_ascii:", json.dumps({"k": "é"}))

enc.allow_nan = False
try:
    expect_exc("mut_allow_nan", lambda: json.dumps(float("nan")))
finally:
    enc.allow_nan = True
print("rest_allow_nan:", json.dumps(float("nan")))

enc.indent = 2
try:
    print("mut_indent:", repr(json.dumps({"a": [1, 2]})))
finally:
    enc.indent = None
print("rest_indent:", json.dumps({"a": [1, 2]}))

enc.skipkeys = True
try:
    print("mut_skipkeys:", json.dumps({(1, 2): "bad", "ok": 1}))
finally:
    enc.skipkeys = False
expect_exc("rest_skipkeys", lambda: json.dumps({(1, 2): "bad", "ok": 1}))

cyclic_list = []
cyclic_list.append(cyclic_list)
expect_exc("default_circular_list", lambda: json.dumps(cyclic_list))
cyclic_dict = {}
cyclic_dict["self"] = cyclic_dict
expect_exc("default_circular_dict", lambda: json.dumps(cyclic_dict))

enc.check_circular = False
try:
    try:
        json.dumps(cyclic_list)
    except RecursionError:
        print("mut_check_circular: RecursionError")
finally:
    enc.check_circular = True
expect_exc("rest_check_circular", lambda: json.dumps(cyclic_list))

enc.item_separator = ";"
try:
    print("mut_item_separator:", json.dumps([1, 2, 3]))
finally:
    del enc.item_separator
print("rest_item_separator:", json.dumps([1, 2, 3]))

enc.key_separator = "=>"
try:
    print("mut_key_separator:", json.dumps({"a": 1}))
finally:
    del enc.key_separator
print("rest_key_separator:", json.dumps({"a": 1}))

enc.default = lambda o: f"INST_DEF:{type(o).__name__}"
try:
    print("mut_inst_default:", json.dumps({1, 2}))
finally:
    del enc.default
expect_exc("rest_inst_default", lambda: json.dumps({1, 2}))

enc.encode = lambda o: f"INST_ENC:{o!r}"
try:
    print("mut_inst_encode:", json.dumps([1, 2]))
finally:
    del enc.encode
print("rest_inst_encode:", json.dumps([1, 2]))

# 9. Custom cls=, hooks, parse_float=Decimal, parse_int, parse_constant.
class CustomDecoder(json.JSONDecoder):
    def decode(self, s):
        return ("custom_dec", super().decode(s))

class CustomEncoder(json.JSONEncoder):
    def default(self, o):
        if isinstance(o, Decimal):
            return str(o)
        return super().default(o)

print("cls_decoder:", json.loads('{"a": 1}', cls=CustomDecoder))
print("cls_encoder:", json.dumps({"d": Decimal("1.25")}, cls=CustomEncoder))
print("object_pairs_hook:", json.loads('{"b": 1, "a": 2, "b": 3}', object_pairs_hook=list))
print("parse_float_decimal:", repr(json.loads("1.25", parse_float=Decimal)))
print("parse_int:", json.loads("42", parse_int=lambda s: int(s) * 10))
print("parse_constant:", json.loads("[NaN, Infinity, -Infinity]", parse_constant=lambda c: f"CONST:{c}"))

# 10. dumps keyword options (sort_keys, indent, default, ensure_ascii, allow_nan, check_circular, skipkeys).
print("kw_sort_keys:", json.dumps({"b": 1, "a": 2}, sort_keys=True))
print("kw_indent:", repr(json.dumps({"a": [1, 2]}, indent=2)))
print("kw_default:", json.dumps({1, 2}, default=lambda o: sorted(o)))
print("kw_ensure_ascii_false:", json.dumps({"k": "é"}, ensure_ascii=False))
expect_exc("kw_allow_nan_false_nan", lambda: json.dumps(float("nan"), allow_nan=False))
expect_exc("kw_allow_nan_false_inf", lambda: json.dumps(float("inf"), allow_nan=False))
expect_exc("kw_check_circular_true", lambda: json.dumps(cyclic_dict, check_circular=True))
print("kw_skipkeys_true:", json.dumps({(1, 2): 3, "a": 4}, skipkeys=True))
expect_exc("kw_skipkeys_false", lambda: json.dumps({(1, 2): 3, "a": 4}, skipkeys=False))

# 11. Subclasses of str, int, float + bool + special floats.
class MyStr(str):
    pass

class MyInt(int):
    pass

class MyFloat(float):
    pass

print("dumps_subclasses:", json.dumps([
    MyStr("hi"),
    MyInt(7),
    MyFloat(2.5),
    True,
    False,
    float("nan"),
    float("inf"),
    float("-inf"),
    -0.0,
    MyFloat(float("nan")),
]))
print("dumps_str_subclass_top:", json.dumps(MyStr("top\u00e9")))
print("loads_str_subclass:", json.loads(MyStr('{"sub": [1, 2]}')))
expect_decode_err("loads_str_subclass_err", MyStr('{"sub": 1} extra'))

# 12. Very deep nesting -> RecursionError parity (20000 exceeds both Windows and Linux C recursion limits).
deep_json = "[" * 20000 + "]" * 20000
try:
    json.loads(deep_json)
except RecursionError:
    print("deep_loads: RecursionError")
else:
    raise AssertionError("expected RecursionError on deep json.loads")

deep_list = []
cur = deep_list
for _ in range(20000):
    nxt = []
    cur.append(nxt)
    cur = nxt
try:
    json.dumps(deep_list)
except RecursionError:
    print("deep_dumps: RecursionError")
else:
    raise AssertionError("expected RecursionError on deep json.dumps")

# 13. Arity and keyword error wordings.
expect_exc("loads_0_args", lambda: json.loads())
expect_exc("loads_2_args", lambda: json.loads("1", "2"))
expect_exc("dumps_0_args", lambda: json.dumps())
expect_exc("dumps_2_args", lambda: json.dumps(1, 2))
expect_exc("loads_dup_kw", lambda: json.loads("1", s="2"))
expect_exc("dumps_dup_kw", lambda: json.dumps(1, obj=2))

# 14. Special float roundtrip check.
nan_val = json.loads("NaN")
print("loads_special_floats:", math.isnan(nan_val), json.loads("Infinity"), json.loads("-Infinity"))

# 15. importlib.reload(json) after warm-up & monkey-patch/restore.
reloaded = importlib.reload(json)
assert reloaded is json
print("post_reload_loads:", json.loads('{"reloaded": true, "n": [1, 2]}'))
print("post_reload_dumps:", json.dumps({"reloaded": True, "n": [1, 2]}))

orig_dec2 = json._default_decoder
try:
    json._default_decoder = json.JSONDecoder(object_hook=lambda d: ("post_reload_hook", d))
    print("post_reload_patched_dec:", json.loads('{"x": 1}'))
finally:
    json._default_decoder = orig_dec2
print("post_reload_restored_dec:", json.loads('{"x": 1}'))

# 16. Profile / trace hook smoke test (must not break return values).
prof_hits = 0
def _prof(frame, event, arg):
    global prof_hits
    prof_hits += 1

sys.setprofile(_prof)
try:
    p_load = json.loads('{"p": 1}')
    p_dump = json.dumps({"p": 1})
finally:
    sys.setprofile(None)
print("under_profile:", p_load, p_dump, prof_hits > 0)

"""codecs.decode accepts str for the *_escape decoders like CPython's buffer-protocol path (#4338)."""

import codecs


def show(label, thunk):
    try:
        print(label, ascii(thunk()))
    except Exception as e:
        print(label, type(e).__name__, ascii(str(e)))


show("ue-str", lambda: codecs.decode("a\\n", "unicode_escape"))
show("ue-bytes", lambda: codecs.decode(b"a\\n", "unicode_escape"))
show("ue-N", lambda: codecs.decode(r"\N{BYTE ORDER MARK}", "unicode_escape"))
show("ue-u", lambda: codecs.decode(r"\u00e9\x41\101", "unicode_escape"))
show("ue-nonascii", lambda: codecs.decode("é\\n", "unicode_escape"))
show("rue-str", lambda: codecs.decode("a\\n", "raw_unicode_escape"))
show("rue-u", lambda: codecs.decode(r"\u00e9\x41", "raw_unicode_escape"))
show("rue-nonascii", lambda: codecs.decode("é", "raw_unicode_escape"))
show("ue-bytearray", lambda: codecs.decode(bytearray(b"\\x41"), "unicode_escape"))
show("ue-int", lambda: codecs.decode(5, "unicode_escape"))
show("ue-bad", lambda: codecs.decode("\\xZ", "unicode_escape"))
show("ue-errors", lambda: codecs.decode("\\xZ", "unicode_escape", "ignore"))
show("str-direct", lambda: codecs.unicode_escape_decode("a\\n"))
show("raw-direct", lambda: codecs.raw_unicode_escape_decode("a\\n"))
show("escape_decode", lambda: codecs.escape_decode("a\\n"))
show("latin-str", lambda: codecs.decode("abc", "latin-1"))
show("utf8-str", lambda: codecs.decode("abc", "utf-8"))

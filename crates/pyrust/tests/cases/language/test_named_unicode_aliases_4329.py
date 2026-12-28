# \N{...} accepts Unicode name aliases (unicodedata.lookup parity), in string
# literals, f-strings, ast.literal_eval and the unicode_escape codec.
import ast
import codecs

for name in ["BYTE ORDER MARK", "LINE FEED", "NULL", "BEL", "NBSP", "ZWSP", "byte order mark", "Line Feed"]:
    s = eval('"\\N{%s}"' % name)
    print(name, ascii(s), ascii(eval('f"\\N{%s}"' % name)), ascii(ast.literal_eval('"\\N{%s}"' % name)))
    print(ascii(("\\N{%s}" % name).encode().decode("unicode_escape")))
    print(ascii(codecs.decode(("\\N{%s}" % name).encode(), "unicode_escape")))
print(ascii("\N{BYTE ORDER MARK}") == ascii("\ufeff"), "\N{LINE FEED}" == "\n")
print(ascii(b"\\N{BYTE ORDER MARK}".decode("unicode_escape")))

for src in [r'"\N{NO SUCH NAME}"', r'f"\N{NO SUCH NAME}"', r'"\N{NBS}"', r'"\N{BYTE_ORDER_MARK}"']:
    try:
        eval(src)
    except SyntaxError as e:
        print(e.msg)
for fn in (lambda: b"\\N{NO SUCH NAME}".decode("unicode_escape"), lambda: ast.literal_eval(r'"\N{NO SUCH NAME}"')):
    try:
        fn()
    except (UnicodeError, SyntaxError, ValueError) as e:
        print(type(e).__name__, e)

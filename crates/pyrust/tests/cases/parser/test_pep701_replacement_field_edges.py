# PEP 701: f-string replacement-field edge parity suite (T18, #4273)
import ast

# === Section 1: Same-quote reuse inside replacement fields ===
d = {"k": "val-k", "inner": {"leaf": 99}, "a'b": "sq", 'a"b': "dq"}
print("S1 single-in-double:", repr(f"{d['k']}"))
print("S1 double-in-double:", repr(f"{d["k"]}"))
print("S1 single-in-single:", repr(f'{d['k']}'))
print("S1 double-in-single:", repr(f'{d["k"]}'))
print("S1 triple-single reuse:", repr(f'''{d['''k''']}'''))
print("S1 triple-double reuse:", repr(f"""{d["""k"""]}"""))
print("S1 nested dict same-quote:", repr(f"{d["inner"]["leaf"]}"))
print("S1 mixed quotes keys:", repr(f"{d["a'b"]}|{d['a"b']}"))

# === Section 2: Deeply nested f-strings using identical quotes (depths 2..6) ===
x = "core"
print("S2 depth2 dq:", repr(f"{f"{x}"}"))
print("S2 depth2 sq:", repr(f'{f'{x}'}'))
print("S2 depth3 dq:", repr(f"{f"{f"{x}"}"}"))
print("S2 depth4 dq:", repr(f"{f"{f"{f"{x}"}"}"}"))
print("S2 depth5 dq:", repr(f"{f"{f"{f"{f"{x}"}"}"}"}"))
print("S2 depth6 dq:", repr(f"{f"{f"{f"{f"{f"{x}"}"}"}"}"}"))
print("S2 depth4 sq:", repr(f'{f'{f'{f'{x}'}'}'}'))
print("S2 depth3 triple:", repr(f"""{f"""{f"""{x}"""}"""}"""))
print("S2 nested with exprs:", repr(f"L1:{f"L2:{f"L3:{1 + 2}"}"}"))

# === Section 3: Multi-line replacement fields, comments, implicit line joining, comprehensions ===
print("S3 multiline comment dq:", repr(f"{1 + # comment with } and \" and '
2 + # another comment
3}"))
print("S3 multiline comment triple:", repr(f"""{
    10 # first operand }
    + 20 # second operand : !r =
}"""))
print("S3 implicit join:", repr(f"{(
    'alpha'
    'beta'
)}"))
print("S3 list comp:", repr(f"{[
    i * i # square
    for i in range(5)
    if i % 2 == 1 # odd only
]}"))
print("S3 dict comp:", repr(f"{ {
    k: k + 1 # bump
    for k in range(3)
} }"))
print("S3 set/gen join:", repr(f"{','.join(
    str(n) # stringify
    for n in [3, 1, 4]
)}"))

# === Section 4: Backslashes and \N{...} in expressions, literals, and format specs ===
words = ["one", "two", "three"]
print("S4 nl join:", repr(f"{'\n'.join(words)}"))
print("S4 tab join:", repr(f"{'\t'.join(words)}"))
print("S4 backslash:", repr(f"{'\\'.join(words)}"))
print("S4 escaped quotes:", repr(f"{'it\'s'}-{"say \"hi\""}"))
print("S4 hex+unicode expr:", repr(f"{'\x41\u03b1'}"))
print("S4 named expr:", repr(f"{'\N{GREEK SMALL LETTER ALPHA}\N{SNOWMAN}'}"))
print("S4 named literal:", repr(f"alpha=\N{GREEK SMALL LETTER ALPHA}, snow=\N{SNOWMAN}"))
print("S4 named format spec:", repr(f"{7:\N{SNOWMAN}>4}"))
print("S4 alpha format spec:", repr(f"{7:\N{GREEK SMALL LETTER ALPHA}^5}"))
print("S4 hex format spec:", repr(f"{42:\x30>5}"))
print("S4 line continuation expr:", repr(f"{10 + \
20 + \
30}"))

# Raw f-strings (rf"..." and fr"...")
SNOWMAN = "VAR_SNOW"
print("S4 raw literal:", repr(rf"a\nb\tc\\d"))
print("S4 raw named is field:", repr(rf"\N{SNOWMAN}"))
print("S4 raw expr with escapes:", repr(rf"{'\n'.join(['x', 'y'])}\t{fr'\N{SNOWMAN}'}"))
print("S4 raw format spec escape:", repr(rf"{1:\n>3}"))
print("S4 raw brace after bs:", repr(rf"\{1 + 1}\}}"))
print("S4 nested named:", repr(f"{f'\N{GREEK SMALL LETTER ALPHA}\N{SNOWMAN}'}"))

# === Section 5: Nested format specs & dynamic alignment/width/precision ===
val = 3.14159265
align, w, p = ">", 10, 3
print("S5 repr width.prec:", repr(f"{'hello'!r:{w}.{p}}"))
print("S5 float dynamic:", repr(f"{val:{align}{w}.{p}f}"))
print("S5 align fill dynamic:", repr(f"{42:{'*'}{'^'}{8}d}"))
print("S5 spec depth2:", repr(f"{42:{10:{2}}}"))
print("S5 spec nested fstring:", repr(f"{val:{f'{align}{w}.{p}f'}}"))
print("S5 spec nested fstring deep:", repr(f"{42:{f'{10:{2:{1}}}'}}"))
print("S5 spec expr with quotes:", repr(f"{'abc':{d['k'][0]}^7}"))
print("S5 conv+spec a/s/r:", repr(f"{'α'!a:>10}"), repr(f"{'α'!s:^5}"), repr(f"{'α'!r:<6}"))

# === Section 6: Debug `=` specifier with whitespace, conversions, and dynamic specs ===
num = 41
text = "hi\n"
print("S6 ws preserve:", repr(f"{ num + 1 = }"))
print("S6 no ws:", repr(f"{num+1=}"))
print("S6 leading/trailing:", repr(f"{  num + 1  =  }"))
print("S6 debug + !r:", repr(f"{text=!r}"))
print("S6 debug + !s:", repr(f"{text=!s}"))
print("S6 debug + !a:", repr(f"{'α'=!a}"))
print("S6 debug + spec:", repr(f"{ num + 1 = :05d}"))
print("S6 debug + !r + dyn spec:", repr(f"{ text = !r:>{w}}"))
print("S6 debug + !s + dyn spec:", repr(f"{ num + 1 = !s:*^{8}}"))
print("S6 debug multiline comment:", repr(f"""{ num + # add one
1 = !r:>6}"""))

# === Section 7: Lambdas, walrus `:=`, conditionals, dict literals, and slices ===
print("S7 paren lambda:", repr(f"{(lambda a: a + 1)(5)}"))
print("S7 paren lambda default+spec:", repr(f"{(lambda a, b=3: a * b)(4):04d}"))
print("S7 paren walrus:", repr(f"{(y := 3) + y}"), "y=", y)
print("S7 nested walrus:", repr(f"{(wa := (wb := 7)) + wa + wb}"), wa, wb)
print("S7 walrus in comp:", repr(f"{[last := i * 2 for i in range(4)]}"), last)

# Unparenthesized `:=` at top level splits on `:` as format spec!
z = 42
print("S7 unparen walrus is spec:", repr(f"{z := 5}"))
s_val = "abc"
try:
    _ = f"{s_val := 5}"
except ValueError as e:
    print("S7 unparen walrus str ValueError:", str(e))

print("S7 ternary:", repr(f"{'yes' if z > 10 else 'no'}"))
print("S7 nested ternary:", repr(f"{'a' if False else 'b' if True else 'c'}"))
print("S7 dict literal:", repr(f"{ {'k': 1, 'm': 2}['m'] }"))
print("S7 dict literal str:", repr(f"{ {'a': [1, 2]} }"))
seq = [10, 20, 30, 40, 50]
print("S7 slices:", repr(f"{seq[1:4]}"), repr(f"{seq[::2]}"), repr(f"{seq[::-1]}"))
print("S7 slice + spec:", repr(f"{'abcdef'[1:5]:>8}"))

# === Section 8: Exact SyntaxError parity via compile() and ast.parse() ===
def check_syntax_err(label, src):
    res_compile = None
    try:
        compile(src, "<pep701>", "eval")
    except SyntaxError as e:
        res_compile = (e.msg, e.lineno, e.offset, e.end_lineno, e.end_offset)
    res_ast = None
    try:
        ast.parse(src, filename="<pep701>", mode="eval")
    except SyntaxError as e:
        res_ast = (e.msg, e.lineno, e.offset, e.end_lineno, e.end_offset)
    print(f"S8 {label}:", res_compile, "match_ast=", res_compile == res_ast)

check_syntax_err("unclosed_brace", 'f"{1"')
check_syntax_err("empty_field", 'f"{}"')
check_syntax_err("ws_empty_field", 'f"{   }"')
check_syntax_err("empty_before_colon", 'f"{:5}"')
check_syntax_err("empty_before_bang", 'f"{!r}"')
check_syntax_err("empty_before_eq", 'f"{=}"')
check_syntax_err("invalid_conv_q", 'f"{1!q}"')
check_syntax_err("invalid_conv_rs", 'f"{1!rs}"')
check_syntax_err("missing_conv", 'f"{1!}"')
check_syntax_err("missing_conv_colon", 'f"{1!:5}"')
check_syntax_err("stray_rbrace", 'f"abc}def"')
check_syntax_err("double_open_dict_stray", 'f"""{{"a": 1}["a"]}"""')
check_syntax_err("unparen_lambda", 'f"{lambda x: x}"')
check_syntax_err("unparen_lambda_default", 'f"{lambda x=1: x}"')
check_syntax_err("unparen_lambda_noarg", 'f"{lambda: 1}"')
check_syntax_err("walrus_literal", 'f"{(1 := 2)}"')
check_syntax_err("spec_too_deep", 'f"{1:{2:{3:{4}}}}"')
check_syntax_err("missing_comma", 'f"{a b}"')
check_syntax_err("incomplete_expr", 'f"{1 +}"')
check_syntax_err("bare_starred", 'f"{*x}"')
check_syntax_err("ternary_no_else", 'f"{1 if True}"')
check_syntax_err("unmatched_rparen", 'f"{1)}"')
check_syntax_err("mismatched_bracket", 'f"{(1]}"')
check_syntax_err("unknown_named_unicode", 'f"\\N{UNKNOWN_CHAR_XYZ}"')
check_syntax_err("empty_named_unicode", 'f"\\N{}"')
check_syntax_err("comment_eats_rbrace", 'f"{1 # }"')

# === Section 9: Multi-line SyntaxError line/offset parity ===
check_syntax_err("multiline_empty", 'f"""hello\n{}\nworld"""')
check_syntax_err("multiline_stray_rbrace", 'f"""line1\nline2}line3"""')
check_syntax_err("multiline_bad_conv", 'f"""line1\n{1\n!z}"""')

# === Section 10: Implicit string concatenation with PEP 701 f-strings ===
print("S10 concat:", repr(f"{d["k"]}" ' + ' f'{d['k']}' rf" + \n{1 + 2}"))
print("S10 concat multiline:", repr((
    f"part1={d["k"]} "
    f"part2={f"{1 + 1}"}"
)))

print("ALL T18 PEP 701 SECTIONS DONE")

# CPython 3.12.3 parity tests for 100% native-Rust `argparse` module (issue #3670).
import argparse
import contextlib
import io
import os
import sys
import tempfile
import warnings

# Pin terminal width so help/usage output is deterministic across environments.
_SAVED_COLUMNS = os.environ.get("COLUMNS")
os.environ["COLUMNS"] = "80"


def _restore_columns():
    if _SAVED_COLUMNS is None:
        if "COLUMNS" in os.environ:
            del os.environ["COLUMNS"]
    else:
        os.environ["COLUMNS"] = _SAVED_COLUMNS


try:
    # -----------------------------------------------------------------------
    # 1. Constants, __all__, __version__, and exact docstrings
    # -----------------------------------------------------------------------
    print("version:", argparse.__version__)
    print("all:", argparse.__all__)
    print(
        "constants:",
        argparse.SUPPRESS,
        argparse.OPTIONAL,
        argparse.ZERO_OR_MORE,
        argparse.ONE_OR_MORE,
        argparse.PARSER,
        argparse.REMAINDER,
        argparse._UNRECOGNIZED_ARGS_ATTR,
    )
    print("module doc starts:", argparse.__doc__.splitlines()[0])
    print("module doc len:", len(argparse.__doc__))

    for cls_name in (
        "_AttributeHolder",
        "HelpFormatter",
        "RawDescriptionHelpFormatter",
        "RawTextHelpFormatter",
        "ArgumentDefaultsHelpFormatter",
        "MetavarTypeHelpFormatter",
        "ArgumentError",
        "ArgumentTypeError",
        "Action",
        "FileType",
        "Namespace",
        "ArgumentParser",
    ):
        cls = getattr(argparse, cls_name)
        print(
            "doc",
            cls_name,
            cls.__module__,
            len(cls.__doc__),
            cls.__doc__.splitlines()[0],
        )

    print("error doc:", repr(argparse.ArgumentParser.error.__doc__))
    print("add_argument doc:", repr(argparse._ActionsContainer.add_argument.__doc__))
    print(
        "defaults _get_help_string doc:",
        repr(argparse.ArgumentDefaultsHelpFormatter._get_help_string.__doc__),
    )
    print("Section qualname:", argparse.HelpFormatter._Section.__qualname__)
    print(
        "ChoicesPseudoAction qualname:",
        argparse._SubParsersAction._ChoicesPseudoAction.__qualname__,
    )

    # -----------------------------------------------------------------------
    # 2. Namespace (__init__, ==, in, repr, non-identifier attrs)
    # -----------------------------------------------------------------------
    ns_a = argparse.Namespace(x=1, y="two", z=[3, 4])
    ns_b = argparse.Namespace(x=1, y="two", z=[3, 4])
    ns_c = argparse.Namespace(x=1, y="diff", z=[3, 4])
    print("ns eq:", ns_a == ns_b, ns_a != ns_c, ns_a == {"x": 1})
    print("ns in:", "x" in ns_a, "missing" in ns_a)
    print("ns repr:", repr(ns_a))
    setattr(ns_a, "bad-key", 42)
    print("ns non-ident:", "bad-key" in ns_a, repr(ns_a))

    # -----------------------------------------------------------------------
    # 3. Positional & optional args, clustering, --opt=val, --, negative nums,
    #    allow_abbrev=True/False and ambiguity error
    # -----------------------------------------------------------------------
    p = argparse.ArgumentParser(prog="demo")
    p.add_argument("src")
    p.add_argument("num", type=float)
    p.add_argument("-a", action="store_true")
    p.add_argument("-b", action="store_true")
    p.add_argument("-c", action="store_false")
    p.add_argument("-o", "--output", default="out.txt")
    p.add_argument("-v", "--verbose", action="count", default=0)

    print(
        "cluster & eq:",
        p.parse_args(["file.in", "-3.5", "-ab", "-oresult.txt", "--output=final.txt", "-vv"]),
    )
    print(
        "dashdash:",
        p.parse_args(["-c", "--", "-looks-like-opt", "-.25"]),
    )

    # Negative number option disables automatic negative-number positional matching
    p_negopt = argparse.ArgumentParser(prog="negopt")
    p_negopt.add_argument("-1", dest="minus_one", action="store_true")
    p_negopt.add_argument("-1.5", dest="minus_one_half", action="store_true")
    p_negopt.add_argument("rest", nargs="*")
    print("negopt:", p_negopt.parse_args(["-1", "-1.5", "--", "-2", "-2.5"]))

    # allow_abbrev=True vs False + ambiguity error
    p_ab_t = argparse.ArgumentParser(prog="ab", allow_abbrev=True)
    p_ab_t.add_argument("--alpha-one")
    p_ab_t.add_argument("--alpha-two")
    p_ab_t.add_argument("--beta-only")
    print("abbrev true:", p_ab_t.parse_args(["--beta=ok"]))
    err_buf = io.StringIO()
    with contextlib.redirect_stderr(err_buf):
        try:
            p_ab_t.parse_args(["--alpha", "x"])
        except SystemExit as e:
            print("abbrev ambig exit:", e.code)
    print("abbrev ambig stderr:", repr(err_buf.getvalue()))

    p_ab_f = argparse.ArgumentParser(prog="ab", allow_abbrev=False)
    p_ab_f.add_argument("--beta-only")
    print("abbrev false:", p_ab_f.parse_known_args(["--beta=ok"]))

    # -----------------------------------------------------------------------
    # 4. All nargs & built-in actions + BooleanOptionalAction + custom Action
    # -----------------------------------------------------------------------
    p_act = argparse.ArgumentParser(prog="actions")
    p_act.add_argument("--st", action="store")
    p_act.add_argument("--sc", action="store_const", const="CONST_VAL", default="DEF_VAL")
    p_act.add_argument("--st-t", action="store_true")
    p_act.add_argument("--st-f", action="store_false")
    p_act.add_argument("--ap", action="append")
    p_act.add_argument("--ac", action="append_const", const=10)
    p_act.add_argument("--ac2", dest="ac", action="append_const", const=20)
    p_act.add_argument("--cnt", "-k", action="count")
    p_act.add_argument("--ext", action="extend", nargs="+", type=int)
    p_act.add_argument("--opt-q", nargs="?", const="C", default="D")
    p_act.add_argument("--pair", nargs=2, type=int, metavar=("A", "B"))
    p_act.add_argument("--star", nargs="*", metavar=("FIRST", "MORE"))
    p_act.add_argument("--plus", nargs="+", metavar=("HEAD", "TAIL"))
    p_act.add_argument(
        "--feature",
        "-f",
        action=argparse.BooleanOptionalAction,
        default=True,
        help="enable feature",
    )
    p_act.add_argument("--ver", action="version", version="%(prog)s 9.0")

    class PairUpperAction(argparse.Action):
        def __call__(self, parser, namespace, values, option_string=None):
            setattr(namespace, self.dest, (option_string, [v.upper() for v in values]))

    p_act.add_argument("--up", nargs=2, action=PairUpperAction)
    p_act.add_argument("rem", nargs=argparse.REMAINDER)

    print("act defaults:", p_act.parse_args([]))
    print(
        "act full:",
        p_act.parse_args(
            [
                "--st",
                "s",
                "--sc",
                "--st-t",
                "--st-f",
                "--ap",
                "x",
                "--ap",
                "y",
                "--ac",
                "--ac2",
                "-kkk",
                "--ext",
                "1",
                "2",
                "--ext",
                "3",
                "--opt-q",
                "--pair",
                "7",
                "8",
                "--star",
                "m",
                "n",
                "--plus",
                "p",
                "--no-feature",
                "--up",
                "hi",
                "there",
                "pos_trigger",
                "--trailing",
                "raw",
            ]
        ),
    )
    print("bool opt usage:", p_act._option_string_actions["--feature"].format_usage())
    print("act usage:\n" + p_act.format_usage())

    ver_out = io.StringIO()
    with contextlib.redirect_stdout(ver_out):
        try:
            p_act.parse_args(["--ver"])
        except SystemExit as e:
            print("ver exit:", e.code)
    print("ver out:", repr(ver_out.getvalue()))

    # -----------------------------------------------------------------------
    # 5. type=, choices=, default=, SUPPRESS, set_defaults, get_default
    # -----------------------------------------------------------------------
    def even_int(text):
        n = int(text)
        if n % 2 != 0:
            raise argparse.ArgumentTypeError(f"{n} is not even")
        return n

    p_tcd = argparse.ArgumentParser(
        prog="tcd",
        argument_default=argparse.SUPPRESS,
        exit_on_error=False,
    )
    p_tcd.add_argument("--even", type=even_int)
    p_tcd.add_argument("--mode", choices=("fast", "slow"), default="fast")
    p_tcd.add_argument("--num-str-def", type=int, default="123")
    p_tcd.set_defaults(tag="preset", mode="slow")
    print(
        "defaults:",
        p_tcd.get_default("mode"),
        p_tcd.get_default("tag"),
        p_tcd.get_default("even"),
    )
    print("tcd empty:", p_tcd.parse_args([]))
    print("tcd valid:", p_tcd.parse_args(["--even", "8", "--mode", "fast"]))
    for bad in (["--even", "3"], ["--even", "nope"], ["--mode", "bad"]):
        try:
            p_tcd.parse_args(bad)
        except argparse.ArgumentError as e:
            print("tcd err:", repr(e.argument_name), str(e))

    # -----------------------------------------------------------------------
    # 6. Groups, mutually exclusive groups, subparsers, parents, conflicts
    # -----------------------------------------------------------------------
    base_parent = argparse.ArgumentParser(add_help=False)
    g_base = base_parent.add_argument_group("shared", "Shared options")
    g_base.add_argument("--config", default="cfg.ini", help="config path")
    mx_base = base_parent.add_mutually_exclusive_group()
    mx_base.add_argument("--quiet", action="store_true")
    mx_base.add_argument("--loud", action="store_true")
    base_parent.set_defaults(inherited=True)

    child = argparse.ArgumentParser(
        prog="child",
        parents=[base_parent],
        conflict_handler="resolve",
    )
    child.add_argument("--config", default="override.ini", help="overridden config")
    mx_req = child.add_mutually_exclusive_group(required=True)
    mx_req.add_argument("--a", action="store_true")
    mx_req.add_argument("--b", action="store_true")
    print("child parse:", child.parse_args(["--a", "--quiet"]))
    print("child help:\n" + child.format_help())

    # Conflict error mode
    p_ce = argparse.ArgumentParser(prog="ce", conflict_handler="error")
    p_ce.add_argument("-x", "--extra")
    try:
        p_ce.add_argument("-x", "--other")
    except argparse.ArgumentError as e:
        print("conflict err:", str(e))

    # Subparsers with aliases, dest, required=True, nested defaults
    p_sp = argparse.ArgumentParser(prog="cli")
    p_sp.set_defaults(handler="root")
    sp = p_sp.add_subparsers(
        title="commands",
        description="Available commands",
        dest="cmd",
        required=True,
        help="subcommand help",
    )
    sp_init = sp.add_parser("init", aliases=["i"], help="initialize project")
    sp_init.add_argument("--force", action="store_true")
    sp_init.set_defaults(handler="init_fn")

    sp_run = sp.add_parser("run", aliases=["r", "go"], help="run task")
    sp_run.add_argument("task")
    sp_run.set_defaults(handler="run_fn")

    print("sp init:", p_sp.parse_args(["i", "--force"]))
    print("sp run:", p_sp.parse_args(["go", "tests"]))
    print("sp help:\n" + p_sp.format_help())

    # Nested group deprecation warnings
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter("always")
        g_outer = p_ce.add_argument_group("outer")
        g_outer.add_argument_group("inner")
        m_outer = p_ce.add_mutually_exclusive_group()
        m_outer.add_mutually_exclusive_group()
        print("nest warns:", [(str(x.message), x.category.__name__) for x in w])

    # -----------------------------------------------------------------------
    # 7. parse_known_args, parse_intermixed_args, fromfile, FileType
    # -----------------------------------------------------------------------
    p_im = argparse.ArgumentParser(prog="im", exit_on_error=False)
    p_im.add_argument("--flag", action="store_true")
    p_im.add_argument("--req-opt", required=True)
    p_im.add_argument("head")
    p_im.add_argument("tail", nargs="*", type=int)
    print(
        "intermixed:",
        p_im.parse_intermixed_args(["first", "1", "--req-opt", "R", "--flag", "2", "3"]),
    )
    print(
        "known intermixed:",
        p_im.parse_known_intermixed_args(["first", "--req-opt", "R", "--unknown", "9"]),
    )
    # Verify state is restored even after an error during parse_intermixed_args
    try:
        p_im.parse_intermixed_args(["first", "--req-opt", "R", "not_an_int"])
    except argparse.ArgumentError as e:
        print("intermixed err:", str(e))
    print(
        "intermixed restored:",
        p_im.usage,
        p_im._option_string_actions["--req-opt"].required,
        p_im.parse_intermixed_args(["ok", "--req-opt", "Y", "5"]),
    )

    with tempfile.TemporaryDirectory() as tmpdir:
        args_file = os.path.join(tmpdir, "args.txt")
        with open(args_file, "w", encoding="utf-8") as f:
            f.write("--name\ncharlie\n--count\n7\n")
        p_ff = argparse.ArgumentParser(prog="ff", fromfile_prefix_chars="@")
        p_ff.add_argument("--name")
        p_ff.add_argument("--count", type=int)
        print("fromfile:", p_ff.parse_args(["@" + args_file]))

        ft_path = os.path.join(tmpdir, "ft.txt")
        p_ft = argparse.ArgumentParser(prog="ft")
        p_ft.add_argument("wfile", type=argparse.FileType("w", encoding="utf-8"))
        ns_w = p_ft.parse_args([ft_path])
        ns_w.wfile.write("native filetype content")
        ns_w.wfile.close()

        p_ftr = argparse.ArgumentParser(prog="ftr")
        p_ftr.add_argument("rfile", type=argparse.FileType("r", encoding="utf-8"))
        ns_r = p_ftr.parse_args([ft_path])
        print("filetype read:", repr(ns_r.rfile.read()))
        ns_r.rfile.close()

    print("filetype dash stdin:", argparse.FileType("r")("-") is sys.stdin)
    print("filetype dash stdout:", argparse.FileType("w")("-") is sys.stdout)

    # -----------------------------------------------------------------------
    # 8. ArgumentParser subclass overriding error(), exit(), convert_arg_line_to_args()
    # -----------------------------------------------------------------------
    class ParseFailure(Exception):
        pass

    class ExitCaptured(Exception):
        def __init__(self, status, message):
            self.status = status
            self.message = message

    class HookedParser(argparse.ArgumentParser):
        def error(self, message):
            raise ParseFailure(f"HOOKED:{self.prog}:{message}")

        def exit(self, status=0, message=None):
            raise ExitCaptured(status, message)

        def convert_arg_line_to_args(self, arg_line):
            return [tok for tok in arg_line.split() if not tok.startswith("#")]

    hp = HookedParser(prog="hooked", fromfile_prefix_chars="@")
    hp.add_argument("--x", type=int, required=True)
    try:
        hp.parse_args([])
    except ParseFailure as e:
        print("hooked error:", str(e))
    try:
        hp.parse_args(["--x", "bad"])
    except ParseFailure as e:
        print("hooked bad int:", str(e))
    out_h = io.StringIO()
    with contextlib.redirect_stdout(out_h):
        try:
            hp.parse_args(["-h"])
        except ExitCaptured as e:
            print("hooked exit:", e.status, e.message, len(out_h.getvalue()) > 0)

    with tempfile.TemporaryDirectory() as tmpdir:
        af = os.path.join(tmpdir, "hooked.args")
        with open(af, "w", encoding="utf-8") as f:
            f.write("--x 42 #comment\n")
        print("hooked fromfile:", hp.parse_args(["@" + af]))

    # -----------------------------------------------------------------------
    # 9. Exact byte-for-byte format_usage() & format_help() across ALL 5
    #    formatter classes + cooperative multiple inheritance subclass
    # -----------------------------------------------------------------------
    class ComboFormatter(
        argparse.ArgumentDefaultsHelpFormatter,
        argparse.RawDescriptionHelpFormatter,
    ):
        pass

    desc_text = "First line of description.\n    Indented block line.\n\nSecond paragraph here."
    epilog_text = "Footer:\n  item 1\n  item 2"

    for fmt_cls in (
        argparse.HelpFormatter,
        argparse.RawDescriptionHelpFormatter,
        argparse.RawTextHelpFormatter,
        argparse.ArgumentDefaultsHelpFormatter,
        argparse.MetavarTypeHelpFormatter,
        ComboFormatter,
    ):
        pf = argparse.ArgumentParser(
            prog="fmtprog",
            description=desc_text,
            epilog=epilog_text,
            formatter_class=fmt_cls,
        )
        if fmt_cls is argparse.MetavarTypeHelpFormatter:
            pf.add_argument("--count", type=int, default=5, help="item count\n  line 2")
            pf.add_argument("ratio", type=float, help="ratio value")
        else:
            pf.add_argument("--count", type=int, default=5, help="item count\n  line 2")
            pf.add_argument(
                "--color",
                action=argparse.BooleanOptionalAction,
                default=False,
                help="enable color output",
            )
            pf.add_argument("target", help="target name")
        print(f"=== USAGE {fmt_cls.__name__} ===")
        print(repr(pf.format_usage()))
        print(f"=== HELP {fmt_cls.__name__} ===")
        print(pf.format_help())

    print("argparse native parity ok")
finally:
    _restore_columns()

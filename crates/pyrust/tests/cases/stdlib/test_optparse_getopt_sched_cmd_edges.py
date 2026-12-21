# CPython 3.12.3 edge-case parity suite for optparse, getopt, sched, cmd (T14, #4277).
import cmd, getopt, io, optparse, os, sched, sys, types

def catch(fn, *args, **kwargs):
    try: return ("OK", fn(*args, **kwargs))
    except Exception as e: return (type(e).__name__, str(e))

# 1. optparse: actions, callbacks (rargs/largs), nargs>1, Values
cb_log = []
def varargs_cb(option, opt_str, value, parser, *args, **kwargs):
    got = []
    while parser.rargs and not parser.rargs[0].startswith("-"):
        got.append(parser.rargs.pop(0))
    parser.largs.append(f"cb:{len(got)}")
    cb_log.append((opt_str, value, got, args, sorted(kwargs.items())))
    setattr(parser.values, option.dest, got)

def typed_cb(option, opt_str, value, parser, *args, **kwargs):
    cb_log.append((opt_str, value, args, sorted(kwargs.items())))
    setattr(parser.values, option.dest, value)

p1 = optparse.OptionParser(prog="demo", add_help_option=False)
for args, kw in (
    (("-s", "--store"), dict(action="store", dest="s")),
    (("-k",), dict(action="store_const", const="K", dest="k")),
    (("-t",), dict(action="store_true", dest="flag", default=False)),
    (("-f",), dict(action="store_false", dest="flag")),
    (("-a",), dict(action="append", dest="items")),
    (("-b",), dict(action="append_const", const=9, dest="items")),
    (("-v",), dict(action="count", dest="verb", default=0)),
    (("-p", "--pair"), dict(type="int", nargs=2, dest="pair")),
    (("-T", "--triple"), dict(type="int", nargs=3, dest="triple")),
    (("-C",), dict(action="callback", callback=varargs_cb, dest="var", callback_args=("tag",), callback_kwargs={"mode": "greedy"})),
    (("-X", "--xpair"), dict(action="callback", callback=typed_cb, type="int", nargs=2, dest="xpair", callback_args=(7,), callback_kwargs={"z": True})),
):
    p1.add_option(*args, **kw)
o1, a1 = p1.parse_args([
    "-sval", "-k", "-t", "-f", "-t", "-a", "one", "-b", "-a", "two", "-vvv",
    "-p10", "20", "--triple=1", "2", "3", "-C", "u", "v", "-X", "4", "5", "tail",
])
print("s1_opts:", (o1.s, o1.k, o1.flag, o1.items, o1.verb, o1.pair, o1.triple, o1.var, o1.xpair))
print("s1_args:", a1, "cb:", cb_log)

v1, v2 = optparse.Values({"x": 0, "y": None, "z": False}), optparse.Values({"x": 0, "y": None, "z": False})
print("s1_val:", v1 == v2, v1 == {"x": 0, "y": None, "z": False}, v1 == 123,
      v1.ensure_value("x", 9), v1.ensure_value("y", 5), v1.ensure_value("z", True), v1.ensure_value("w", []))
v1._update_careful({"x": 11, "y": None, "ign": 99})
v1._update_loose({"add": 77})
print("s1_upd:", v1.x, v1.y, hasattr(v1, "ign"), v1.add,
      catch(v1._update, {}, "bad"), catch(optparse.Option("-z").take_action, "bad", "z", "-z", "1", v1, None))

# 2. optparse: types, custom Option TYPE_CHECKER, process_default_values
def check_point(option, opt, value):
    parts = value.split(",")
    if len(parts) != 2: raise optparse.OptionValueError(f"option {opt}: bad point {value!r}")
    try: return (int(parts[0]), int(parts[1]))
    except ValueError: raise optparse.OptionValueError(f"option {opt}: non-int point {value!r}")

class PointOption(optparse.Option):
    TYPES = optparse.Option.TYPES + ("point",)
    TYPE_CHECKER = dict(optparse.Option.TYPE_CHECKER, point=check_point)

class RaisingParser(optparse.OptionParser):
    def error(self, msg): raise optparse.OptParseError(msg)

p2 = RaisingParser(prog="demo", option_class=PointOption, add_help_option=False)
for flag, kw in (("--hex", dict(type="int", default="0x20")), ("--oct", dict(type="int")), ("--bin", dict(type="int")),
                 ("--flt", dict(type=float)), ("--cpx", dict(type=complex)),
                 ("--ch", dict(type="choice", choices=("a", "b"))), ("--pt", dict(type="point", default="3,4"))):
    p2.add_option(flag, **kw)
o2, _ = p2.parse_args(["--oct", "010", "--bin", "0b101", "--flt", "2.5", "--cpx", "3-4j", "--ch", "b"])
o2b, _ = p2.parse_args(["--hex", "0X1a", "--bin", "0b", "--pt", "7,8"])
print("s2_ok:", o2.hex, o2.oct, o2.bin, o2.flt, o2.cpx, o2.ch, o2.pt, o2b.hex, o2b.bin, o2b.pt)
p2.set_process_default_values(False)
print("s2_raw_def:", p2.get_default_values().hex, p2.get_default_values().pt)
p2.set_process_default_values(True)
for bad in (["--hex", "08"], ["--flt", "nope"], ["--ch", "z"], ["--pt", "1,x"], ["--pt", "1"]):
    print("s2_bad:", bad, catch(p2.parse_args, bad))

# 3. optparse: OptionGroup, format_help, conflicts, interspersed, error
p3 = RaisingParser(prog="demo", usage="%prog [options] files", description="Desc for %prog.",
                   epilog="Epilog text.", formatter=optparse.IndentedHelpFormatter(width=80))
p3.add_option("-o", "--out", default="a.out", metavar="PATH", help="output [default: %default]")
p3.add_option("--hidden", help=optparse.SUPPRESS_HELP)
g3 = optparse.OptionGroup(p3, "Tuning", "Performance knobs.")
g3.add_option("-j", "--jobs", type="int", default=4, help="workers [default: %default]")
g3.add_option("--no-def", help="no default [default: %default]")
p3.add_option_group(g3)
print("s3_grp:", p3.get_option_group("-j") is g3, p3.get_option_group("-o"))
print("--- s3_help ---\n" + p3.format_help(), end="")

p_err = optparse.OptionParser(add_help_option=False, conflict_handler="error")
p_err.add_option("-x", "--xray")
print("s3_conflict:", catch(p_err.add_option, "-x", "--extra"))
p_res = optparse.OptionParser(add_help_option=False, conflict_handler="resolve")
for args, kw in ((("-x", "--xray"), dict(dest="old")), (("-y",), dict(dest="only_s")),
                 (("-x", "--newx"), dict(dest="newx")), (("-y",), dict(dest="newy"))):
    p_res.add_option(*args, **kw)
r_o, _ = p_res.parse_args(["-x", "1", "--xray", "2", "-y", "3"])
print("s3_resolve:", p_res.has_option("--xray"), p_res.has_option("-x"), len(p_res.option_list), str(r_o))

p_int = RaisingParser(prog="demo", add_help_option=False)
p_int.add_option("-a", action="store_true", dest="a", default=False)
p_int.add_option("--flag", action="store_true", dest="flag", default=False)
p_int.add_option("--pair", type="int", nargs=2, dest="pair")
p_int.disable_interspersed_args()
oi1, ai1 = p_int.parse_args(["pos", "-a"])
p_int.enable_interspersed_args()
oi2, ai2 = p_int.parse_args(["pos", "-a", "-", "--", "-a"])
print("s3_inter:", str(oi1), ai1, str(oi2), ai2)
for bad in (["--flag=1"], ["--pair", "1"], ["--nope"], ["-z"]):
    print("s3_err:", bad, catch(p_int.parse_args, bad))

# 4. getopt: getopt vs gnu_getopt, --, -, +, POSIXLY_CORRECT
def catch_go(fn, *args, **kwargs):
    try: return ("OK", fn(*args, **kwargs))
    except getopt.GetoptError as e: return (type(e).__name__, e.opt, e.msg, str(e))

old_posix = os.environ.get("POSIXLY_CORRECT")
if "POSIXLY_CORRECT" in os.environ: del os.environ["POSIXLY_CORRECT"]
try:
    mix = ["pos1", "-a", "pos2", "--beta=7", "-b", "v", "pos3"]
    print("s4_std:", getopt.getopt(mix, "ab:", ["beta="]))
    print("s4_gnu:", getopt.gnu_getopt(mix, "ab:", ["beta="]))
    print("s4_dd:", getopt.getopt(["-a", "--", "-b", "x"], "ab:"), getopt.gnu_getopt(["p", "-a", "--", "-b", "x"], "ab:"))
    print("s4_sd:", getopt.getopt(["-a", "-", "-b"], "ab"), getopt.gnu_getopt(["-a", "-", "-b"], "ab"))
    print("s4_plus:", getopt.gnu_getopt(["-a", "p", "-b"], "+ab"), catch_go(getopt.getopt, ["-+", "-a"], "+a"))
    for pv in ("1", ""):
        os.environ["POSIXLY_CORRECT"] = pv
        print("s4_posix", repr(pv), getopt.gnu_getopt(["p", "-a"], "a"))
finally:
    if old_posix is None:
        if "POSIXLY_CORRECT" in os.environ: del os.environ["POSIXLY_CORRECT"]
    else:
        os.environ["POSIXLY_CORRECT"] = old_posix

# 5. getopt: bundling, long prefix/exact/ambiguous, GetoptError fields
print("s5_bundle:", getopt.getopt(["-abcval", "-ab", "val2", "-a"], "abc:"))
print("s5_long_ok:", getopt.getopt(["--al", "--be=1", "--be", "2", "--foo", "--bar=x=y", "--bar="],
                                   "", ["alpha", "beta=", "foo", "foobar", "bar="]))
for lbl, a in (
    ("ambig", (["--al"], "", ["alpha", "always"])), ("miss_s", (["-c"], "c:")),
    ("miss_l", (["--beta"], "", ["beta="])), ("unexp_l", (["--alpha=1"], "", ["alpha"])),
    ("unexp_abbr", (["--al=1"], "", ["alpha"])), ("unk_s", (["-z"], "ab")),
    ("unk_l", (["--zzz"], "", ["alpha"])), ("colon", (["-:"], "a:b")),
    ("empty_l", (["--=1"], "", ["a=", "b="])),
):
    print("s5_err", lbl, catch_go(getopt.getopt, *a))
print("s5_alias:", getopt.error is getopt.GetoptError)

# 6. sched: fake clock, enter/enterabs, priority/FIFO ties, queue/Event
now6, delays6, log6 = [10], [], []
s6 = sched.scheduler(lambda: now6[0], lambda dt: (delays6.append(dt), now6.__setitem__(0, now6[0] + dt)))
print("s6_init:", s6.empty(), s6.queue)
fn6 = lambda tag, *a, **kw: log6.append((now6[0], tag, a, sorted(kw.items())))
e_past, e_t1 = s6.enterabs(5, 1, fn6, ("past",)), s6.enter(5, 2, fn6, ("t15-p2",))
e_t2 = s6.enter(5, 1, fn6, ("t15-p1-a",), {"k": 1})
e_t3 = s6.enterabs(15, 1, fn6, ("t15-p1-b",), kwargs={"k": 2})
e_t4 = s6.enter(0, 1, fn6, ("now-p1",))
print("s6_ev:", e_t2._fields, isinstance(e_t2, tuple), e_t2 < e_t3, e_t2 < e_t1, catch(e_t2._replace, b=1, a=2))
print("s6_q:", [(e.time, e.priority, e.sequence, e.argument) for e in s6.queue])
print("s6_nb:", s6.run(blocking=False), log6, delays6)
print("s6_blk:", s6.run(blocking=True), s6.empty(), log6, delays6)

# 7. sched: cancel, re-entrancy, premature delayfunc, exception propagation
now7, log7 = [0], []
def df7(dt):
    if dt == 10 and not log7:
        log7.append(("wake_early", dt)); now7[0] += 4; s7.cancel(e_drop)
    else:
        log7.append(("delay", dt)); now7[0] += dt

s7 = sched.scheduler(lambda: now7[0], df7)
e_drop = s7.enter(12, 1, lambda: log7.append("NO"))
e_boom = s7.enter(15, 1, lambda: (_ for _ in ()).throw(RuntimeError("boom")))
e_after = s7.enter(20, 1, lambda: log7.append(("after", now7[0])))
e_first = s7.enter(10, 1, lambda: (log7.append(("reent", now7[0])),
                                   s7.enter(2, 1, lambda: log7.append(("spawn", now7[0])))))
print("s7_exc:", catch(s7.run))
print("s7_cancels:", catch(s7.cancel, e_first), catch(s7.cancel, e_drop))
print("s7_rem:", [(e.time, e.priority) for e in s7.queue])
print("s7_res:", s7.run(), s7.empty(), s7.run(blocking=False), log7)
for bad_kw in (None, 42, [1, 2]):
    sb = sched.scheduler(lambda: 0, lambda dt: None)
    sb.enter(0, 1, abs, (-1,), bad_kw)
    print("s7_bad_kw:", repr(bad_kw), catch(sb.run))

# 8. cmd.Cmd: parseline, onecmd, emptyline default vs override, default, EOF
class Shell8(cmd.Cmd):
    use_rawinput = False
    def __init__(self, out):
        super().__init__(stdin=io.StringIO(), stdout=out)
        self.seen = []
    def do_say(self, arg):
        """Say text."""
        self.seen.append(("say", arg)); self.stdout.write(f"SAY:{arg}\n")
    def do_shell(self, arg): self.seen.append(("shell", arg))
    def do_EOF(self, arg): self.seen.append(("EOF", arg)); return True

o8 = io.StringIO()
sh8 = Shell8(o8)
print("s8_parse:", [sh8.parseline(s) for s in ("  say  hi  ", "?say", "?", "!uname -a", "   ", "@@bad")])
print("s8_noshell:", cmd.Cmd(stdin=io.StringIO(), stdout=io.StringIO()).parseline("!ls"))
for line in ("say hello", "", "unknown 42", "EOF", ""): sh8.onecmd(line)
print("s8_seen:", sh8.seen, repr(sh8.lastcmd), repr(o8.getvalue()))

class NoRepeat8(Shell8):
    def emptyline(self): self.seen.append("custom_empty")

nr8 = NoRepeat8(io.StringIO())
nr8.onecmd("say once"); nr8.onecmd("")
print("s8_norepeat:", nr8.seen)

# 9. cmd.Cmd: cmdloop(intro), cmdqueue, hook order, stop control, EOF
class HookShell(cmd.Cmd):
    prompt, use_rawinput = "> ", False
    def __init__(self, text):
        super().__init__(stdin=io.StringIO(text), stdout=io.StringIO())
        self.trace = []
    def preloop(self): self.trace.append("preloop")
    def postloop(self): self.trace.append("postloop")
    def precmd(self, line):
        self.trace.append(("precmd", line))
        return "say rewritten" if line == "alias" else line
    def postcmd(self, stop, line):
        self.trace.append(("postcmd", bool(stop), line))
        return True if line == "halt" else (False if line == "keepgoing" else stop)
    def do_say(self, arg): self.stdout.write(f"{arg}\n")
    def do_keepgoing(self, arg): return True
    def do_halt(self, arg): return False
    def do_EOF(self, arg): self.stdout.write("BYE\n"); return True

sh9 = HookShell("alias\r\nkeepgoing\nhalt\nsay skipped\n")
sh9.cmdqueue.append("say queued")
sh9.cmdloop(intro="Welcome!")
print("s9_loop:", repr(sh9.stdout.getvalue()), sh9.trace, repr(sh9.stdin.read()))
sh9_eof = HookShell("say one\n")
sh9_eof.cmdloop(intro="")
print("s9_eof:", repr(sh9_eof.stdout.getvalue()), sh9_eof.trace)

# 10. cmd.Cmd: do_help, help_<topic>, print_topics, completion
class HelpCompShell(cmd.Cmd):
    doc_leader, ruler, use_rawinput = "HELP HEADER", "-", False
    def do_alpha(self, arg): """Alpha doc."""
    def do_alps(self, arg): pass
    def help_alpha(self): self.stdout.write("Custom alpha help.\n")
    def help_topic(self): self.stdout.write("Misc topic help.\n")
    def complete_alpha(self, text, line, b, e): return [w for w in ("one", "only", "two") if w.startswith(text)]
    def completedefault(self, text, line, b, e): return ["DEF:" + text]

hc = HelpCompShell(stdin=io.StringIO(), stdout=io.StringIO())
for c in ("help", "?alpha", "?topic", "?alps", "?missing"): hc.onecmd(c)
print("--- s10_help ---\n" + hc.stdout.getvalue(), end="")
print("s10_names:", sorted(hc.completenames("al")), sorted(hc.complete_help("al")))
fake_rl = types.ModuleType("readline")
rl = {"buf": "", "beg": 0, "end": 0}
fake_rl.get_line_buffer, fake_rl.get_begidx, fake_rl.get_endidx = lambda: rl["buf"], lambda: rl["beg"], lambda: rl["end"]
saved_rl = sys.modules.get("readline")
sys.modules["readline"] = fake_rl
try:
    rl.update(buf="al", beg=0, end=2)
    print("s10_c1:", sorted(x for x in (hc.complete("al", i) for i in range(3)) if x))
    rl.update(buf="   alpha on", beg=9, end=11)
    print("s10_c2:", [hc.complete("on", i) for i in range(3)])
    rl.update(buf="alps zz", beg=5, end=7)
    print("s10_c3:", [hc.complete("zz", i) for i in range(2)])
finally:
    if saved_rl is None: sys.modules.pop("readline", None)
    else: sys.modules["readline"] = saved_rl

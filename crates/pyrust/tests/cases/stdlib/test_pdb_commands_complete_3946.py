# Parity test for `pdb.Pdb` commands (`do_commands`, `do_debug`, `do_interact`),
# `sigint_handler`, `preloop`, convenience variable expansion, and all 19
# `complete_*` tab-completion methods (CPython 3.12.3, issue #3946 / U39).
import bdb
import io
import linecache
import os
import pdb
import signal
import sys
import tempfile


def register_virtual_source(fname, lines):
    linecache.cache[fname] = (sum(len(s) for s in lines), None, lines, fname)
    ns = {}
    exec(compile("".join(lines), fname, "exec"), ns)
    return ns


# ── 1. API surface & completion alias identities ─────────────────────────────
required_attrs = [
    "do_commands",
    "do_debug",
    "do_interact",
    "sigint_handler",
    "handle_command_def",
    "preloop",
    "_complete_location",
    "_complete_bpnumber",
    "_complete_expression",
    "_replace_convenience_variables",
    "complete_b",
    "complete_break",
    "complete_cl",
    "complete_clear",
    "complete_commands",
    "complete_condition",
    "complete_debug",
    "complete_disable",
    "complete_display",
    "complete_enable",
    "complete_ignore",
    "complete_p",
    "complete_pp",
    "complete_print",
    "complete_source",
    "complete_tbreak",
    "complete_unalias",
    "complete_undisplay",
    "complete_whatis",
    "complete_help",
    "completedefault",
    "completenames",
    "complete",
]
print("all required attrs present:", all(hasattr(pdb.Pdb, a) for a in required_attrs))
print("complete_alias absent (3.12):", hasattr(pdb.Pdb, "complete_alias"))

loc_aliases = ("complete_b", "complete_break", "complete_tbreak", "complete_cl", "complete_clear")
bp_aliases = ("complete_commands", "complete_condition", "complete_disable", "complete_enable", "complete_ignore")
expr_aliases = ("complete_debug", "complete_display", "complete_p", "complete_pp", "complete_print", "complete_source", "complete_whatis")
print("location aliases identical:", all(getattr(pdb.Pdb, a) is pdb.Pdb._complete_location for a in loc_aliases))
print("bpnumber aliases identical:", all(getattr(pdb.Pdb, a) is pdb.Pdb._complete_bpnumber for a in bp_aliases))
print("expr aliases identical:", all(getattr(pdb.Pdb, a) is pdb.Pdb._complete_expression for a in expr_aliases))

p_check = pdb.Pdb(readrc=False, nosigint=True)
resuming_aliases = ("do_c", "do_cont", "do_s", "do_n", "do_r", "do_j", "do_q", "do_exit")
print(
    "resuming alias names:",
    [getattr(p_check, a).__name__ in p_check.commands_resuming for a in resuming_aliases],
)


# ── 2. do_commands: errors, silent, resuming, end, clear, KeyboardInterrupt ──
fname_cmd = "<test_pdb_cmds_3946.py>"
ns_cmd = register_virtual_source(
    fname_cmd,
    [
        "def accumulate(n):\n",
        "    total = 0\n",
        "    for i in range(n):\n",
        "        total += i\n",
        "    return total\n",
    ],
)
accumulate = ns_cmd["accumulate"]

try:
    # 2a. Errors + default bpnumber + silent + resuming `c`
    bdb.Breakpoint.clearBreakpoints()
    script_silent = "\n".join([
        "commands",
        "commands notanint",
        "commands 99",
        "b 4",
        "commands",
        "silent",
        "p ('s', i)",
        "c",
        "c",
    ]) + "\n"
    out_silent = io.StringIO()
    d_silent = pdb.Pdb(stdin=io.StringIO(script_silent), stdout=out_silent, readrc=False, nosigint=True)
    res_silent = d_silent.runcall(accumulate, 3)
    print("commands silent res:", res_silent)
    print("commands silent state:", d_silent.commands, d_silent.commands_silent, d_silent.commands_doprompt)
    print("commands silent out:", repr(out_silent.getvalue()))

    # 2b. Non-silent + explicit bpnumber + `end` (doprompt=True)
    bdb.Breakpoint.clearBreakpoints()
    script_end = "\n".join([
        "b 4",
        "commands 1",
        "p ('e', i)",
        "end",
        "c",
        "c",
        "c",
    ]) + "\n"
    out_end = io.StringIO()
    d_end = pdb.Pdb(stdin=io.StringIO(script_end), stdout=out_end, readrc=False, nosigint=True)
    res_end = d_end.runcall(accumulate, 2)
    print("commands end res:", res_end)
    print("commands end state:", d_end.commands, d_end.commands_silent, d_end.commands_doprompt)
    print("commands end out:", repr(out_end.getvalue()))

    # 2c. Clearing breakpoint commands with empty commands -> end + deleted bp error
    bdb.Breakpoint.clearBreakpoints()
    script_clear = "\n".join([
        "b 4",
        "b 5",
        "cl 2",
        "commands 2",
        "commands 1",
        "p ('old', i)",
        "end",
        "commands 1",
        "end",
        "c",
        "c",
    ]) + "\n"
    out_clear = io.StringIO()
    d_clear = pdb.Pdb(stdin=io.StringIO(script_clear), stdout=out_clear, readrc=False, nosigint=True)
    res_clear = d_clear.runcall(accumulate, 1)
    print("commands clear res:", res_clear)
    print("commands clear state:", d_clear.commands, d_clear.commands_silent, d_clear.commands_doprompt)
    print("commands clear out:", repr(out_clear.getvalue()))

    # 2d. KeyboardInterrupt during do_commands restores old definitions / removes new
    bdb.Breakpoint.clearBreakpoints()
    bdb.Breakpoint("dummy.py", 1)
    out_kbd1 = io.StringIO()
    d_kbd = pdb.Pdb(stdin=io.StringIO(""), stdout=out_kbd1, readrc=False, nosigint=True)
    d_kbd.forget()

    def abort_loop():
        raise KeyboardInterrupt

    d_kbd.cmdloop = abort_loop
    d_kbd.do_commands("1")
    print(
        "commands kbd new:",
        d_kbd.commands,
        d_kbd.commands_doprompt,
        d_kbd.commands_silent,
        d_kbd.commands_defining,
        repr(d_kbd.prompt),
        repr(out_kbd1.getvalue()),
    )

    d_kbd.commands[1] = ["p 123"]
    d_kbd.commands_doprompt[1] = False
    d_kbd.commands_silent[1] = True
    out_kbd2 = io.StringIO()
    d_kbd.stdout = out_kbd2
    d_kbd.do_commands("1")
    print(
        "commands kbd restore:",
        d_kbd.commands,
        d_kbd.commands_doprompt,
        d_kbd.commands_silent,
        d_kbd.commands_defining,
        repr(d_kbd.prompt),
        repr(out_kbd2.getvalue()),
    )
finally:
    bdb.Breakpoint.clearBreakpoints()
    linecache.cache.pop(fname_cmd, None)


# ── 3. do_debug: recursive debugger, nested prompts, errors, quit ────────────
fname_dbg = "<test_pdb_debug_3946.py>"
ns_dbg = register_virtual_source(
    fname_dbg,
    [
        "def helper(v):\n",
        "    return v * 10\n",
        "def outer():\n",
        "    x = 5\n",
        "    return x + 1\n",
    ],
)
try:
    script_dbg = "\n".join([
        "n",
        "debug helper(x)",
        "s",
        "p v",
        "c",
        "debug x + 1",
        "debug x + 2",
        "q",
        "q",
        "debug 1 // 0",
        "c",
        "p x",
        "c",
    ]) + "\n"
    out_dbg = io.StringIO()
    d_dbg = pdb.Pdb(stdin=io.StringIO(script_dbg), stdout=out_dbg, readrc=False, nosigint=True)
    res_dbg = d_dbg.runcall(ns_dbg["outer"])
    print("debug res:", res_dbg, "lastcmd:", repr(d_dbg.lastcmd))
    print("debug out:", repr(out_dbg.getvalue()))
finally:
    linecache.cache.pop(fname_dbg, None)


# ── 4. do_interact: interactive console with merged frame globals/locals ─────
fname_int = "<test_pdb_interact_3946.py>"
ns_int = register_virtual_source(
    fname_int,
    [
        "G_VAL = 100\n",
        "SHADOW = 'global'\n",
        "def target_interact():\n",
        "    SHADOW = 'local'\n",
        "    x = 7\n",
        "    return x\n",
    ],
)
saved_stdin, saved_stdout, saved_stderr = sys.stdin, sys.stdout, sys.stderr
try:
    sys.stdin = io.StringIO("print('interact_vals:', G_VAL, SHADOW, x * 3)\n")
    sys.stdout = io.StringIO()
    sys.stderr = io.StringIO()
    out_int = io.StringIO()
    d_int = pdb.Pdb(
        stdin=io.StringIO("n\nn\ninteract\np x\nc\n"),
        stdout=out_int,
        readrc=False,
        nosigint=True,
    )
    res_int = d_int.runcall(ns_int["target_interact"])
    int_stdout = sys.stdout.getvalue()
    int_stderr = sys.stderr.getvalue()
finally:
    sys.stdin, sys.stdout, sys.stderr = saved_stdin, saved_stdout, saved_stderr
    linecache.cache.pop(fname_int, None)
print("interact res:", res_int)
print("interact pdb_out:", repr(out_int.getvalue()))
print("interact sys_stdout:", repr(int_stdout))
print("interact sys_stderr:", repr(int_stderr))


# ── 5. sigint_handler & SIGINT install/restore in do_continue/interaction ────
out_sig = io.StringIO()
d_sig = pdb.Pdb(stdin=io.StringIO("q\n"), stdout=out_sig, readrc=False, nosigint=True)
d_sig.allow_kbdint = True
try:
    d_sig.sigint_handler(signal.SIGINT, None)
    print("ERROR: expected KeyboardInterrupt")
except KeyboardInterrupt as exc:
    print("sigint allow_kbdint=True args:", exc.args)

d_sig.allow_kbdint = False
sig_calls = []
d_sig.set_step = lambda: sig_calls.append("set_step")
d_sig.set_trace = lambda f: sig_calls.append(("set_trace", f))
d_sig.sigint_handler(signal.SIGINT, "MOCK_FRAME")
print("sigint allow_kbdint=False calls:", sig_calls)
print("sigint allow_kbdint=False out:", repr(out_sig.getvalue()))

orig_sigint = signal.getsignal(signal.SIGINT)
fname_sig = "<test_pdb_sigint_3946.py>"
ns_sig = register_virtual_source(
    fname_sig,
    [
        "def two_lines():\n",
        "    a = 1\n",
        "    b = 2\n",
        "    return a + b\n",
    ],
)
try:
    bdb.Breakpoint.clearBreakpoints()
    out_sig2 = io.StringIO()
    d_sig2 = pdb.Pdb(stdin=io.StringIO("b 3\nc\nc\n"), stdout=out_sig2, readrc=False, nosigint=False)
    res_sig2 = d_sig2.runcall(ns_sig["two_lines"])
    print("sigint continue res:", res_sig2)
    print("sigint installed on continue:", signal.getsignal(signal.SIGINT) == d_sig2.sigint_handler)
    print("sigint previous recorded:", pdb.Pdb._previous_sigint_handler is not None)
finally:
    signal.signal(signal.SIGINT, orig_sigint)
    pdb.Pdb._previous_sigint_handler = None
    bdb.Breakpoint.clearBreakpoints()
    linecache.cache.pop(fname_sig, None)


# ── 6. All complete_* methods ────────────────────────────────────────────────
bdb.Breakpoint.clearBreakpoints()
for ln in range(1, 13):
    bdb.Breakpoint("demo.py", ln)
bdb.Breakpoint.bpbynumber[2].deleteMe()

p_bp = pdb.Pdb(readrc=False, nosigint=True)
p_bp.forget()
print("complete_commands '':", p_bp.complete_commands("", "commands ", 9, 9))
print("complete_enable '1':", p_bp.complete_enable("1", "enable 1", 7, 8))
print("complete_disable '1':", p_bp.complete_disable("1", "disable 1", 8, 9))
print("complete_condition '3':", p_bp.complete_condition("3", "condition 3", 10, 11))
print("complete_ignore '9':", p_bp.complete_ignore("9", "ignore 9", 7, 8))
print("complete_p no curframe:", p_bp.complete_p("x", "p x", 2, 3))
bdb.Breakpoint.clearBreakpoints()


class InnerItem:
    beta_one = 1
    beta_two = 2
    other = 3


class OuterItem:
    sub_obj = InnerItem()
    sub_val = 42


def comp_target():
    alpha_first = 10
    alpha_second = 20
    holder = OuterItem()
    return alpha_first + alpha_second + holder.sub_val


comp_results = {}


class CompletionProbePdb(pdb.Pdb):
    def do_probecomp(self, arg):
        comp_results["p"] = sorted(self.complete_p("alpha_", "p alpha_", 2, 8))
        comp_results["pp"] = sorted(self.complete_pp("alpha_", "pp alpha_", 3, 9))
        comp_results["print"] = sorted(self.complete_print("alpha_", "print alpha_", 6, 12))
        comp_results["debug"] = sorted(self.complete_debug("alpha_", "debug alpha_", 6, 12))
        comp_results["whatis"] = sorted(self.complete_whatis("alpha_", "whatis alpha_", 7, 13))
        comp_results["source"] = sorted(self.complete_source("alpha_", "source alpha_", 7, 13))
        comp_results["display"] = sorted(self.complete_display("alpha_", "display alpha_", 8, 14))
        comp_results["dot_1"] = sorted(self.complete_p("holder.sub_", "p holder.sub_", 2, 13))
        comp_results["dot_2"] = sorted(self.complete_p("holder.sub_obj.beta_", "p holder.sub_obj.beta_", 2, 22))
        comp_results["dot_bad_root"] = self.complete_p("missing.x", "p missing.x", 2, 11)
        comp_results["dot_bad_attr"] = self.complete_p("holder.missing.x", "p holder.missing.x", 2, 18)
        comp_results["loc_colon"] = self.complete_break("foo", "b foo:", 2, 5)
        comp_results["loc_comma"] = self.complete_b("foo", "b foo,", 2, 5)
        comp_results["loc_expr"] = sorted(
            x for x in self.complete_tbreak("alpha_", "tbreak alpha_", 7, 13) if x.startswith("alpha_")
        )
        self.aliases["al_one"] = "p 1"
        self.aliases["al_two"] = "p 2"
        self.aliases["zz"] = "p 3"
        comp_results["unalias"] = sorted(self.complete_unalias("al_", "unalias al_", 8, 11))
        self.do_display("alpha_first")
        self.do_display("alpha_second")
        self.do_display("holder")
        comp_results["undisplay"] = sorted(self.complete_undisplay("alpha_", "undisplay alpha_", 10, 16))


probe_pdb = CompletionProbePdb(
    stdin=io.StringIO("n\nn\nn\nprobecomp\nc\n"),
    stdout=io.StringIO(),
    readrc=False,
    nosigint=True,
)
probe_pdb.runcall(comp_target)
for key in sorted(comp_results):
    print(f"comp[{key}]:", comp_results[key])

# File and directory completion in _complete_location (before forget() too!)
with tempfile.TemporaryDirectory() as td:
    open(os.path.join(td, "sample_a.py"), "w").close()
    open(os.path.join(td, "sample_b.pyw"), "w").close()
    open(os.path.join(td, "sample_c.txt"), "w").close()
    os.mkdir(os.path.join(td, "sample_dir"))
    old_cwd = os.getcwd()
    try:
        os.chdir(td)
        p_loc = pdb.Pdb(readrc=False, nosigint=True)
        print("complete_break files:", sorted(p_loc.complete_break("sample_", "b sample_", 2, 9)))
        print("complete_clear files:", sorted(p_loc.complete_clear("sample_", "clear sample_", 6, 13)))
        print("complete_cl files:", sorted(p_loc.complete_cl("sample_", "cl sample_", 3, 10)))
    finally:
        os.chdir(old_cwd)


# ── 7. preloop display tracking, convenience vars, help ──────────────────────
fname_disp = "<test_pdb_disp_3946.py>"
ns_disp = register_virtual_source(
    fname_disp,
    [
        "def step_vars():\n",
        "    v = 1\n",
        "    v = 2\n",
        "    return v\n",
    ],
)
try:
    out_disp = io.StringIO()
    d_disp = pdb.Pdb(
        stdin=io.StringIO("n\ndisplay v\nn\nundisplay v\nc\n"),
        stdout=out_disp,
        readrc=False,
        nosigint=True,
    )
    print("preloop display res:", d_disp.runcall(ns_disp["step_vars"]))
    print("preloop display out:", repr(out_disp.getvalue()))
finally:
    linecache.cache.pop(fname_disp, None)

p_misc = pdb.Pdb(readrc=False, nosigint=True)
print("cv replace:", p_misc._replace_convenience_variables("p $_frame"))
print("cv skip string:", p_misc._replace_convenience_variables("p '$_frame' + str($x)"))

for topic in ("commands", "debug", "interact"):
    h_buf = io.StringIO()
    p_h = pdb.Pdb(stdin=io.StringIO(""), stdout=h_buf, readrc=False, nosigint=True)
    p_h.do_help(topic)
    print(f"help {topic} head:", repr(h_buf.getvalue().splitlines()[0]))

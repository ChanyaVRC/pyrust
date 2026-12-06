"""CPython 3.12.3 differential parity tests for webbrowser classes and registration (#3945).

CRITICAL SAFETY: Every single test in this file runs with mocked
subprocess.Popen / subprocess.check_output / shutil.which / os.startfile /
os.popen and isolated os.environ so ZERO real browser processes or GUI windows
can ever spawn on any platform.
"""

import os
import shutil
import subprocess
import sys
import warnings
import webbrowser


class FakePopen:
    """Mock subprocess.Popen recording exact (cmdline, kwargs) and behavior."""

    def __init__(self, cmdline, wait_rc=0, wait_exc=None, poll_val=None):
        self.cmdline = cmdline
        self._wait_rc = wait_rc
        self._wait_exc = wait_exc
        self._poll_val = poll_val
        self.wait_calls = []
        self.poll_calls = 0

    def wait(self, timeout=None):
        self.wait_calls.append(timeout)
        if self._wait_exc is not None:
            raise self._wait_exc
        return self._wait_rc

    def poll(self):
        self.poll_calls += 1
        return self._poll_val


class FakePipe:
    """Mock os.popen pipe for macOS osascript tests."""

    def __init__(self, close_rc=None):
        self.written = []
        self._close_rc = close_rc

    def write(self, data):
        self.written.append(data)
        return len(data)

    def close(self):
        return self._close_rc


def _save_state():
    env_keys = (
        "BROWSER",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "TERM",
        "GNOME_DESKTOP_SESSION_ID",
        "KDE_FULL_SESSION",
        "PROGRAMFILES",
        "PROGRAMFILES(x86)",
    )
    return {
        "env": {k: os.environ.get(k) for k in env_keys},
        "browsers": dict(webbrowser._browsers) if webbrowser._browsers is not None else None,
        "tryorder": list(webbrowser._tryorder) if webbrowser._tryorder is not None else None,
        "os_pref": webbrowser._os_preferred_browser,
        "popen": subprocess.Popen,
        "check_output": subprocess.check_output,
        "which": shutil.which,
        "platform": sys.platform,
        "startfile": getattr(os, "startfile", None),
        "os_popen": getattr(os, "popen", None),
    }


def _unset_env(key):
    if key in os.environ:
        del os.environ[key]


def _restore_state(saved):
    for k, v in saved["env"].items():
        if v is None:
            _unset_env(k)
        else:
            os.environ[k] = v
    webbrowser._browsers = saved["browsers"]
    webbrowser._tryorder = saved["tryorder"]
    webbrowser._os_preferred_browser = saved["os_pref"]
    subprocess.Popen = saved["popen"]
    subprocess.check_output = saved["check_output"]
    shutil.which = saved["which"]
    sys.platform = saved["platform"]
    if saved["startfile"] is not None:
        os.startfile = saved["startfile"]
    if saved["os_popen"] is not None:
        os.popen = saved["os_popen"]


# ===========================================================================
# 0. Issue #3945 reproducer & module surface
# ===========================================================================
print("=== 0. reproducer & surface ===")
for name in (
    "BaseBrowser",
    "GenericBrowser",
    "BackgroundBrowser",
    "UnixBrowser",
    "Mozilla",
    "Epiphany",
    "Chrome",
    "Chromium",
    "Opera",
    "Elinks",
    "Konqueror",
    "Edge",
    "register_standard_browsers",
    "register_X_browsers",
    "register",
    "get",
    "open",
    "open_new",
    "open_new_tab",
    "Error",
    "main",
):
    assert hasattr(webbrowser, name), name

assert webbrowser.__all__ == [
    "Error",
    "open",
    "open_new",
    "open_new_tab",
    "get",
    "register",
]
assert webbrowser.Chromium is webbrowser.Chrome
assert not hasattr(webbrowser, "Netscape")
assert isinstance(webbrowser._browsers, dict)
assert hasattr(webbrowser, "_lock")
assert hasattr(webbrowser, "_os_preferred_browser")

if sys.platform[:3] == "win":
    assert hasattr(webbrowser, "WindowsDefault")
    assert issubclass(webbrowser.WindowsDefault, webbrowser.BaseBrowser)
else:
    assert not hasattr(webbrowser, "WindowsDefault")

if sys.platform == "darwin":
    assert hasattr(webbrowser, "MacOSX")
    assert hasattr(webbrowser, "MacOSXOSAScript")
    assert issubclass(webbrowser.MacOSX, webbrowser.BaseBrowser)
    assert issubclass(webbrowser.MacOSXOSAScript, webbrowser.BaseBrowser)
else:
    assert not hasattr(webbrowser, "MacOSX")
    assert not hasattr(webbrowser, "MacOSXOSAScript")

print("surface_ok")

# ===========================================================================
# 1. Exact class hierarchy & class attributes
# ===========================================================================
print("=== 1. hierarchy & attributes ===")
assert issubclass(webbrowser.Error, Exception)
assert issubclass(webbrowser.GenericBrowser, webbrowser.BaseBrowser)
assert issubclass(webbrowser.BackgroundBrowser, webbrowser.GenericBrowser)
assert issubclass(webbrowser.UnixBrowser, webbrowser.BaseBrowser)
assert issubclass(webbrowser.Mozilla, webbrowser.UnixBrowser)
assert issubclass(webbrowser.Epiphany, webbrowser.UnixBrowser)
assert issubclass(webbrowser.Chrome, webbrowser.UnixBrowser)
assert issubclass(webbrowser.Chromium, webbrowser.Chrome)
assert issubclass(webbrowser.Chromium, webbrowser.UnixBrowser)
assert issubclass(webbrowser.Opera, webbrowser.UnixBrowser)
assert issubclass(webbrowser.Elinks, webbrowser.UnixBrowser)
assert issubclass(webbrowser.Konqueror, webbrowser.BaseBrowser)
assert not issubclass(webbrowser.Konqueror, webbrowser.UnixBrowser)
assert issubclass(webbrowser.Edge, webbrowser.UnixBrowser)

assert webbrowser.BaseBrowser.args == ["%s"]

assert webbrowser.UnixBrowser.raise_opts is None
assert webbrowser.UnixBrowser.background is False
assert webbrowser.UnixBrowser.redirect_stdout is True
assert webbrowser.UnixBrowser.remote_args == ["%action", "%s"]
assert webbrowser.UnixBrowser.remote_action is None
assert webbrowser.UnixBrowser.remote_action_newwin is None
assert webbrowser.UnixBrowser.remote_action_newtab is None

assert webbrowser.Mozilla.remote_args == ["%action", "%s"]
assert webbrowser.Mozilla.remote_action == ""
assert webbrowser.Mozilla.remote_action_newwin == "-new-window"
assert webbrowser.Mozilla.remote_action_newtab == "-new-tab"
assert webbrowser.Mozilla.background is True
assert webbrowser.Mozilla.redirect_stdout is True
assert webbrowser.Mozilla.raise_opts is None

assert webbrowser.Epiphany.raise_opts == ["-noraise", ""]
assert webbrowser.Epiphany.remote_args == ["%action", "%s"]
assert webbrowser.Epiphany.remote_action == "-n"
assert webbrowser.Epiphany.remote_action_newwin == "-w"
assert webbrowser.Epiphany.remote_action_newtab is None
assert webbrowser.Epiphany.background is True

for cls in (webbrowser.Chrome, webbrowser.Chromium, webbrowser.Opera, webbrowser.Edge):
    assert cls.remote_args == ["%action", "%s"]
    assert cls.remote_action == ""
    assert cls.remote_action_newwin == "--new-window"
    assert cls.remote_action_newtab == ""
    assert cls.background is True
    assert cls.redirect_stdout is True
    assert cls.raise_opts is None

assert webbrowser.Elinks.remote_args == ["-remote", "openURL(%s%action)"]
assert webbrowser.Elinks.remote_action == ""
assert webbrowser.Elinks.remote_action_newwin == ",new-window"
assert webbrowser.Elinks.remote_action_newtab == ",new-tab"
assert webbrowser.Elinks.background is False
assert webbrowser.Elinks.redirect_stdout is False

print("hierarchy_ok")

# ===========================================================================
# 2. BaseBrowser / GenericBrowser / BackgroundBrowser (mocked Popen)
# ===========================================================================
print("=== 2. generic & background ===")
saved = _save_state()
try:
    b0 = webbrowser.BaseBrowser()
    assert b0.name == "" and b0.basename == ""
    try:
        b0.open("https://example.test")
        assert False, "expected NotImplementedError"
    except NotImplementedError:
        pass

    popen_calls = []

    def fake_popen_generic(cmdline, **kwargs):
        p = FakePopen(cmdline, wait_rc=0, poll_val=None)
        popen_calls.append((cmdline, kwargs, p))
        return p

    subprocess.Popen = fake_popen_generic

    gb = webbrowser.GenericBrowser(["/usr/bin/my-browser", "--url=%s", "--flag"])
    assert gb.name == "/usr/bin/my-browser"
    assert gb.basename == "my-browser"
    assert gb.args == ["--url=%s", "--flag"]
    assert gb.open("https://example.test/g") is True
    assert popen_calls[-1][0] == ["/usr/bin/my-browser", "--url=https://example.test/g", "--flag"]
    if sys.platform[:3] == "win":
        assert popen_calls[-1][1] == {}
    else:
        assert popen_calls[-1][1] == {"close_fds": True}
    assert popen_calls[-1][2].wait_calls == [None]

    # Non-zero exit code -> False
    subprocess.Popen = lambda cmdline, **kw: FakePopen(cmdline, wait_rc=1)
    assert gb.open("https://example.test/fail") is False

    # OSError -> False
    def raise_oserror(*a, **kw):
        raise FileNotFoundError("no such browser")

    subprocess.Popen = raise_oserror
    assert gb.open("https://example.test/oserr") is False

    # BackgroundBrowser: poll() is None -> True, poll() == 0 -> False
    popen_calls.clear()
    subprocess.Popen = fake_popen_generic
    bb = webbrowser.BackgroundBrowser(["gio", "open", "--", "%s"])
    assert bb.name == "gio"
    assert bb.basename == "gio"
    assert bb.args == ["open", "--", "%s"]
    assert bb.open("https://example.test/bg") is True
    assert popen_calls[-1][0] == ["gio", "open", "--", "https://example.test/bg"]
    if sys.platform[:3] == "win":
        assert popen_calls[-1][1] == {}
    else:
        assert popen_calls[-1][1] == {"close_fds": True, "start_new_session": True}
    assert popen_calls[-1][2].poll_calls == 1

    subprocess.Popen = lambda cmdline, **kw: FakePopen(cmdline, poll_val=0)
    assert bb.open("https://example.test/bg-exited") is False

    subprocess.Popen = raise_oserror
    assert bb.open("https://example.test/bg-oserr") is False
finally:
    _restore_state(saved)

print("generic_background_ok")

# ===========================================================================
# 3. UnixBrowser subclasses (Mozilla, Chrome, Edge, Opera, Epiphany, Elinks)
# ===========================================================================
print("=== 3. unix browsers ===")
saved = _save_state()
try:
    calls = []

    def record_ok(cmdline, **kwargs):
        p = FakePopen(cmdline, wait_rc=0, poll_val=None)
        calls.append((cmdline, kwargs, p))
        return p

    subprocess.Popen = record_ok

    # Mozilla: new=0, new=1, new=2
    moz = webbrowser.Mozilla("firefox")
    assert moz.name == "firefox" and moz.basename == "firefox"
    assert moz.open("https://example.test/0", new=0) is True
    assert calls[-1][0] == ["firefox", "https://example.test/0"]
    assert calls[-1][1] == {
        "close_fds": True,
        "stdin": subprocess.DEVNULL,
        "stdout": subprocess.DEVNULL,
        "stderr": subprocess.DEVNULL,
        "start_new_session": True,
    }
    assert calls[-1][2].wait_calls == [5]

    assert moz.open_new("https://example.test/1") is True
    assert calls[-1][0] == ["firefox", "-new-window", "https://example.test/1"]

    assert moz.open_new_tab("https://example.test/2") is True
    assert calls[-1][0] == ["firefox", "-new-tab", "https://example.test/2"]

    # Invalid 'new' parameter raises webbrowser.Error
    try:
        moz.open("https://example.test/bad", new=3)
        assert False, "expected webbrowser.Error"
    except webbrowser.Error as exc:
        assert str(exc) == "Bad 'new' parameter to open(); expected 0, 1, or 2, got 3"

    # Chrome / Chromium / Opera / Edge
    for cls, bin_name in (
        (webbrowser.Chrome, "google-chrome"),
        (webbrowser.Chromium, "chromium"),
        (webbrowser.Opera, "opera"),
        (webbrowser.Edge, "microsoft-edge"),
    ):
        inst = cls(bin_name)
        assert inst.open("https://example.test/a", new=0) is True
        assert calls[-1][0] == [bin_name, "https://example.test/a"]
        assert inst.open_new("https://example.test/b") is True
        assert calls[-1][0] == [bin_name, "--new-window", "https://example.test/b"]
        assert inst.open_new_tab("https://example.test/c") is True
        assert calls[-1][0] == [bin_name, "https://example.test/c"]

    # Epiphany: raise_opts = ["-noraise", ""] and newtab falls back to newwin ("-w")
    epi = webbrowser.Epiphany("epiphany")
    assert epi.open("https://example.test/e0", new=0, autoraise=True) is True
    assert calls[-1][0] == ["epiphany", "-n", "https://example.test/e0"]
    assert epi.open("https://example.test/e0nr", new=0, autoraise=False) is True
    assert calls[-1][0] == ["epiphany", "-noraise", "-n", "https://example.test/e0nr"]
    assert epi.open("https://example.test/e1", new=1, autoraise=False) is True
    assert calls[-1][0] == ["epiphany", "-noraise", "-w", "https://example.test/e1"]
    assert epi.open("https://example.test/e2", new=2, autoraise=True) is True
    assert calls[-1][0] == ["epiphany", "-w", "https://example.test/e2"]

    # Elinks: redirect_stdout=False, background=False, custom remote_args
    elinks = webbrowser.Elinks("elinks")
    assert elinks.open("https://example.test/l0", new=0) is True
    assert calls[-1][0] == ["elinks", "-remote", "openURL(https://example.test/l0)"]
    assert calls[-1][1] == {
        "close_fds": True,
        "stdin": subprocess.DEVNULL,
        "stdout": None,
        "stderr": subprocess.DEVNULL,
        "start_new_session": True,
    }
    assert elinks.open_new("https://example.test/l1") is True
    assert calls[-1][0] == ["elinks", "-remote", "openURL(https://example.test/l1,new-window)"]
    assert elinks.open_new_tab("https://example.test/l2") is True
    assert calls[-1][0] == ["elinks", "-remote", "openURL(https://example.test/l2,new-tab)"]

    # TimeoutExpired on remote wait(5) -> returns True without fallback
    calls.clear()

    def timeout_popen(cmdline, **kwargs):
        p = FakePopen(cmdline, wait_exc=subprocess.TimeoutExpired(cmdline, 5))
        calls.append((cmdline, kwargs, p))
        return p

    subprocess.Popen = timeout_popen
    assert moz.open("https://example.test/timeout") is True
    assert len(calls) == 1

    # Remote failure (rc=1) -> falls back to direct invocation!
    # Background=True (Mozilla): direct invocation uses DEVNULL and poll() is None
    calls.clear()
    attempt = [0]

    def fallback_bg_popen(cmdline, **kwargs):
        attempt[0] += 1
        if attempt[0] == 1:
            p = FakePopen(cmdline, wait_rc=1)
        else:
            p = FakePopen(cmdline, poll_val=None)
        calls.append((cmdline, kwargs, p))
        return p

    subprocess.Popen = fallback_bg_popen
    assert moz.open_new_tab("https://example.test/fb") is True
    assert len(calls) == 2
    assert calls[0][0] == ["firefox", "-new-tab", "https://example.test/fb"]
    assert calls[1][0] == ["firefox", "https://example.test/fb"]
    assert calls[1][1]["stdin"] == subprocess.DEVNULL
    assert calls[1][1]["stdout"] == subprocess.DEVNULL
    assert calls[1][2].poll_calls == 1

    # Background=False (Elinks): direct invocation uses stdin=None, stdout=None, stderr=None, wait()
    calls.clear()
    attempt[0] = 0

    def fallback_tty_popen(cmdline, **kwargs):
        attempt[0] += 1
        if attempt[0] == 1:
            p = FakePopen(cmdline, wait_rc=1)
        else:
            p = FakePopen(cmdline, wait_rc=0)
        calls.append((cmdline, kwargs, p))
        return p

    subprocess.Popen = fallback_tty_popen
    assert elinks.open("https://example.test/tty") is True
    assert len(calls) == 2
    assert calls[0][0] == ["elinks", "-remote", "openURL(https://example.test/tty)"]
    assert calls[1][0] == ["elinks", "https://example.test/tty"]
    assert calls[1][1]["stdin"] is None
    assert calls[1][1]["stdout"] is None
    assert calls[1][1]["stderr"] is None
    assert calls[1][2].wait_calls == [None]
finally:
    _restore_state(saved)

print("unix_browsers_ok")

# ===========================================================================
# 4. Konqueror 3-stage fallback (kfmclient -> konqueror -> kfm)
# ===========================================================================
print("=== 4. konqueror ===")
saved = _save_state()
try:
    k_calls = []

    def konq_stage1_ok(cmdline, **kwargs):
        p = FakePopen(cmdline, wait_rc=0)
        k_calls.append((cmdline, kwargs, p))
        return p

    subprocess.Popen = konq_stage1_ok
    konq = webbrowser.Konqueror("konqueror")
    assert konq.open("https://example.test/k0", new=0) is True
    assert k_calls[-1][0] == ["kfmclient", "openURL", "https://example.test/k0"]
    assert "start_new_session" not in k_calls[-1][1]
    assert k_calls[-1][2].wait_calls == [None]

    assert konq.open("https://example.test/k2", new=2) is True
    assert k_calls[-1][0] == ["kfmclient", "newTab", "https://example.test/k2"]

    # Stage 1 raises OSError -> Stage 2 succeeds (poll() is None)
    k_calls.clear()

    def konq_stage2_ok(cmdline, **kwargs):
        k_calls.append((cmdline, kwargs))
        if cmdline[0] == "kfmclient":
            raise FileNotFoundError("no kfmclient")
        return FakePopen(cmdline, poll_val=None)

    subprocess.Popen = konq_stage2_ok
    assert konq.open("https://example.test/k-s2") is True
    assert [c[0] for c in k_calls] == [
        ["kfmclient", "openURL", "https://example.test/k-s2"],
        ["konqueror", "--silent", "https://example.test/k-s2"],
    ]
    assert k_calls[1][1]["start_new_session"] is True

    # Stage 1 OSError, Stage 2 exits immediately (poll() == 1) -> Stage 3 (kfm -d)
    k_calls.clear()

    def konq_stage3_ok(cmdline, **kwargs):
        k_calls.append((cmdline, kwargs))
        if cmdline[0] == "kfmclient":
            raise FileNotFoundError("no kfmclient")
        if cmdline[0] == "konqueror":
            return FakePopen(cmdline, poll_val=1)
        return FakePopen(cmdline, poll_val=None)

    subprocess.Popen = konq_stage3_ok
    assert konq.open("https://example.test/k-s3") is True
    assert [c[0] for c in k_calls] == [
        ["kfmclient", "openURL", "https://example.test/k-s3"],
        ["konqueror", "--silent", "https://example.test/k-s3"],
        ["kfm", "-d", "https://example.test/k-s3"],
    ]

    # All 3 stages fail with OSError -> False
    def konq_all_fail(cmdline, **kwargs):
        raise OSError("missing")

    subprocess.Popen = konq_all_fail
    assert konq.open("https://example.test/k-fail") is False
finally:
    _restore_state(saved)

print("konqueror_ok")

# ===========================================================================
# 5. Platform-gated WindowsDefault / MacOSX / MacOSXOSAScript
# ===========================================================================
print("=== 5. platform classes ===")
saved = _save_state()
try:
    if sys.platform[:3] == "win":
        started = []

        def fake_startfile(url):
            started.append(url)

        os.startfile = fake_startfile
        wd = webbrowser.WindowsDefault()
        assert wd.name == "" and wd.basename == ""
        assert wd.open("https://example.test/win") is True
        assert started == ["https://example.test/win"]

        def fail_startfile(url):
            raise OSError("no handler")

        os.startfile = fail_startfile
        assert wd.open("https://example.test/win-fail") is False

    if sys.platform == "darwin":
        pipes = []

        def fake_os_popen(cmd, mode="r"):
            p = FakePipe(close_rc=None)
            pipes.append((cmd, mode, p))
            return p

        os.popen = fake_os_popen
        osa = webbrowser.MacOSXOSAScript()
        assert osa.name == "default" and osa.basename == "default"
        assert osa.open('https://example.test/"q"') is True
        assert pipes[-1][0] == "osascript" and pipes[-1][1] == "w"
        assert pipes[-1][2].written == ['open location "https://example.test/%22q%22"']

        osa_safari = webbrowser.MacOSXOSAScript("safari")
        assert osa_safari.open("https://example.test/s") is True
        assert 'tell application "safari"' in pipes[-1][2].written[0]

        with warnings.catch_warnings(record=True) as wrec:
            warnings.simplefilter("always")
            assert osa_safari._name == "safari"
            osa_safari._name = "chrome"
            assert osa_safari.name == "chrome"
        assert len(wrec) == 2
        assert all(issubclass(w.category, DeprecationWarning) for w in wrec)
finally:
    _restore_state(saved)

print("platform_classes_ok")

# ===========================================================================
# 6. register_X_browsers() with mocked shutil.which & os.environ
# ===========================================================================
print("=== 6. register_X_browsers ===")
saved = _save_state()
try:
    webbrowser._browsers = {}
    webbrowser._tryorder = []
    webbrowser._os_preferred_browser = None

    available = {
        "xdg-open",
        "gio",
        "gvfs-open",
        "kfmclient",
        "x-www-browser",
        "firefox",
        "konqueror",
        "epiphany",
        "google-chrome",
        "opera",
        "microsoft-edge",
    }
    shutil.which = lambda cmd: f"/fake/bin/{cmd}" if cmd in available else None
    os.environ["GNOME_DESKTOP_SESSION_ID"] = "gnome-1"
    os.environ["KDE_FULL_SESSION"] = "true"

    webbrowser.register_X_browsers()

    assert webbrowser._tryorder == [
        "xdg-open",
        "gio",
        "gvfs-open",
        "kfmclient",
        "x-www-browser",
        "firefox",
        "konqueror",
        "epiphany",
        "google-chrome",
        "opera",
        "microsoft-edge",
    ]
    assert isinstance(webbrowser.get("xdg-open"), webbrowser.BackgroundBrowser)
    gio_b = webbrowser.get("gio")
    assert isinstance(gio_b, webbrowser.BackgroundBrowser)
    assert gio_b.name == "gio" and gio_b.args == ["open", "--", "%s"]
    assert isinstance(webbrowser.get("gvfs-open"), webbrowser.BackgroundBrowser)
    assert isinstance(webbrowser.get("kfmclient"), webbrowser.Konqueror)
    assert isinstance(webbrowser.get("firefox"), webbrowser.Mozilla)
    assert isinstance(webbrowser.get("konqueror"), webbrowser.Konqueror)
    assert isinstance(webbrowser.get("epiphany"), webbrowser.Epiphany)
    assert isinstance(webbrowser.get("google-chrome"), webbrowser.Chrome)
    assert isinstance(webbrowser.get("opera"), webbrowser.Opera)
    assert isinstance(webbrowser.get("microsoft-edge"), webbrowser.Edge)
finally:
    _restore_state(saved)

print("register_X_ok")

# ===========================================================================
# 7. register_standard_browsers(), BROWSER env, _synthesize(), get() %s
# ===========================================================================
print("=== 7. register_standard_browsers & get ===")
saved = _save_state()
try:
    # 7a. Unix path (forced via sys.platform="linux") with mocked xdg-settings + TERM + BROWSER
    webbrowser._browsers = {}
    webbrowser._tryorder = None
    webbrowser._os_preferred_browser = None
    sys.platform = "linux"
    os.environ["DISPLAY"] = ":0"
    _unset_env("WAYLAND_DISPLAY")
    os.environ["TERM"] = "xterm-256color"
    _unset_env("GNOME_DESKTOP_SESSION_ID")
    _unset_env("KDE_FULL_SESSION")
    os.environ["BROWSER"] = os.pathsep.join(["/opt/custom/firefox", "my-custom %s &"])

    unix_avail = {"xdg-open", "firefox", "elinks", "lynx", "/opt/custom/firefox"}
    shutil.which = lambda cmd: f"/fake/{cmd}" if cmd in unix_avail else None
    subprocess.check_output = lambda cmd, stderr=None: b"firefox.desktop\n"

    webbrowser.register_standard_browsers()

    assert webbrowser._os_preferred_browser == "firefox.desktop"
    # BROWSER entries prepended in order, then xdg-settings preferred "firefox", then others
    assert webbrowser._tryorder[0] == "/opt/custom/firefox"
    assert webbrowser._tryorder[1] == "my-custom %s &"
    assert webbrowser._tryorder[2] == "firefox"
    assert "xdg-open" in webbrowser._tryorder
    assert "elinks" in webbrowser._tryorder
    assert "lynx" in webbrowser._tryorder

    # /opt/custom/firefox was synthesized by cloning Mozilla("firefox")!
    synth_ff = webbrowser.get("/opt/custom/firefox")
    assert isinstance(synth_ff, webbrowser.Mozilla)
    assert synth_ff.name == "/opt/custom/firefox"
    assert synth_ff.basename == "firefox"
    assert synth_ff is not webbrowser.get("firefox")

    # Elinks & lynx controller types
    assert isinstance(webbrowser.get("elinks"), webbrowser.Elinks)
    assert isinstance(webbrowser.get("lynx"), webbrowser.GenericBrowser)

    # get() with '%s' command line: '&' -> BackgroundBrowser, without '&' -> GenericBrowser
    bg_cmd = webbrowser.get("my-custom --flag %s &")
    assert isinstance(bg_cmd, webbrowser.BackgroundBrowser)
    assert bg_cmd.name == "my-custom"
    assert bg_cmd.args == ["--flag", "%s"]

    fg_cmd = webbrowser.get("my-custom --flag %s")
    assert type(fg_cmd) is webbrowser.GenericBrowser
    assert fg_cmd.name == "my-custom"
    assert fg_cmd.args == ["--flag", "%s"]

    # 7b. Windows path (when actually on Windows, where WindowsDefault exists)
    if saved["platform"][:3] == "win":
        webbrowser._browsers = {}
        webbrowser._tryorder = None
        webbrowser._os_preferred_browser = None
        sys.platform = saved["platform"]
        _unset_env("BROWSER")
        win_avail = {"chrome", "MicrosoftEdge.exe"}
        shutil.which = lambda cmd: f"C:\\fake\\{cmd}" if cmd in win_avail else None

        webbrowser.register_standard_browsers()
        assert webbrowser._tryorder[0] == "windows-default"
        assert "chrome" in webbrowser._tryorder
        assert "microsoft-edge" in webbrowser._tryorder
        assert isinstance(webbrowser.get("windows-default"), webbrowser.WindowsDefault)
        assert isinstance(webbrowser.get("chrome"), webbrowser.BackgroundBrowser)
        assert isinstance(webbrowser.get("microsoft-edge"), webbrowser.Edge)
finally:
    _restore_state(saved)

print("register_standard_ok")

# ===========================================================================
# 8. sys.audit("webbrowser.open", url) verification (mocked Popen)
# ===========================================================================
print("=== 8. audit hook ===")
saved = _save_state()
try:
    audited = []

    def hook(event, args):
        if event == "webbrowser.open":
            audited.append(args)

    sys.addaudithook(hook)
    subprocess.Popen = lambda cmdline, **kw: FakePopen(cmdline, wait_rc=0, poll_val=None)

    webbrowser.GenericBrowser("fake-g").open("https://example.test/audit-g")
    webbrowser.BackgroundBrowser("fake-b").open("https://example.test/audit-b")
    webbrowser.Chrome("fake-c").open("https://example.test/audit-c")
    webbrowser.Konqueror("fake-k").open("https://example.test/audit-k")

    assert audited == [
        ("https://example.test/audit-g",),
        ("https://example.test/audit-b",),
        ("https://example.test/audit-c",),
        ("https://example.test/audit-k",),
    ]
finally:
    _restore_state(saved)

print("audit_ok")
print("ALL_WEBBROWSER_3945_OK")

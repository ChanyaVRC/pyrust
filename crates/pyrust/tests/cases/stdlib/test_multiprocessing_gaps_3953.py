# Differential parity fixture for issue #3953 (U41):
# multiprocessing.managers, connection, reduction, pool, popen_spawn_win32, util.

import io
import multiprocessing as mp
import multiprocessing.connection as mc
import multiprocessing.managers as mm
import multiprocessing.pool as mp_pool
import multiprocessing.reduction as mr
import multiprocessing.util as mu
import os
import sys
import threading
import time


def pool_double(x):
    return x * 2


def pool_add(a, b):
    return a + b


def noop_child():
    pass


if __name__ == "__main__":
    mp.freeze_support()

    # ── 1. Issue #3953 surface assertions ────────────────────────────────────
    assert hasattr(mm.SyncManager, "Pool")
    assert hasattr(mm.BaseManager, "get_server")
    assert hasattr(mm.BaseManager, "join")
    assert hasattr(mm.DictProxy, "popitem")
    assert hasattr(mm.ConditionProxy, "wait_for")
    assert hasattr(mm, "Server")
    assert hasattr(mm, "IteratorProxy")
    assert hasattr(mm, "PoolProxy")
    assert hasattr(mm, "Value")
    assert hasattr(mm, "Array")
    assert hasattr(mm, "ValueProxy")
    assert hasattr(mm, "ArrayProxy")
    assert hasattr(mc, "XmlListener")
    assert hasattr(mc, "XmlClient")
    assert hasattr(mc, "families")
    assert hasattr(mc, "ConnectionWrapper")
    assert hasattr(mp_pool.Pool, "Process")
    assert hasattr(mp_pool.ThreadPool, "Process")
    assert hasattr(mu, "spawnv_passfds")
    print("surface_ok")

    # ── 2. multiprocessing.managers helpers & Server ─────────────────────────
    v = mm.Value("i", 7)
    print("value_init:", repr(v), v.value, v.get())
    v.set(9)
    print("value_set:", v.value)
    v.value = 11
    print("value_prop:", v.get())

    a = mm.Array("i", [1, 2, 3], lock=False)
    print("array:", list(a), len(a), a[1])

    class SampleObj:
        x = 1

        def pub(self):
            return 1

        def _priv(self):
            return 2

    s_obj = SampleObj()
    print("public_methods:", "pub" in mm.public_methods(s_obj), "_priv" in mm.public_methods(s_obj))
    print("all_methods:", "_priv" in mm.all_methods(s_obj))

    # BaseManager.get_server()
    mgr_srv = mm.SyncManager(address=("127.0.0.1", 0), authkey=b"srvkey")
    srv = mgr_srv.get_server()
    print(
        "get_server:",
        isinstance(srv, mm.Server),
        isinstance(srv.address, tuple),
        srv.address[0],
        srv.address[1] > 0,
        hasattr(srv, "serve_forever"),
        hasattr(srv, "shutdown"),
        "create" in srv.public,
    )
    srv.listener.close()

    # BaseManager.join() before start raises AttributeError
    mgr_unstarted = mm.SyncManager()
    try:
        mgr_unstarted.join()
        print("unstarted_join: UNEXPECTED")
    except AttributeError:
        print("unstarted_join: AttributeError")

    # ── 3. SyncManager runtime: DictProxy.popitem, ConditionProxy.wait_for,
    #       Value/Array, PoolProxy, IteratorProxy, join, get_server error ────
    with mm.SyncManager() as mgr:
        # get_server() while started raises ProcessError
        try:
            mgr.get_server()
            print("started_get_server: UNEXPECTED")
        except mm.ProcessError:
            print("started_get_server: ProcessError")

        # join(timeout) while running returns None
        print("running_join:", mgr.join(timeout=0.01))

        # DictProxy.popitem()
        d = mgr.dict()
        d["a"] = 1
        d["b"] = 2
        d["c"] = 3
        popped = [d.popitem(), d.popitem(), d.popitem()]
        print("popitem:", popped, len(d))
        try:
            d.popitem()
            print("popitem_empty: UNEXPECTED")
        except KeyError:
            print("popitem_empty: KeyError")

        # ConditionProxy.wait_for()
        cond = mgr.Condition()
        with cond:
            print("wait_for_immediate:", cond.wait_for(lambda: "ready", timeout=1.0))
            print("wait_for_timeout:", cond.wait_for(lambda: False, timeout=0.02))

        flag = mgr.Value("i", 0)
        arr = mgr.Array("i", [10, 20, 30], lock=False)
        print("mgr_val_arr:", flag.value, list(arr))

        def notifier():
            time.sleep(0.05)
            with cond:
                flag.value = 42
                cond.notify_all()

        t_notify = threading.Thread(target=notifier)
        t_notify.start()
        with cond:
            got = cond.wait_for(lambda: flag.value == 42, timeout=5.0)
        t_notify.join(timeout=5.0)
        print("wait_for_notified:", got, flag.value)

        # SyncManager.Pool -> PoolProxy + IteratorProxy
        with mgr.Pool(processes=2) as pool_proxy:
            print("pool_proxy_type:", isinstance(pool_proxy, mm.PoolProxy))
            print("pool_apply:", pool_proxy.apply(pool_double, (21,)))
            ar = pool_proxy.apply_async(pool_double, (15,))
            print("pool_apply_async:", ar.get(timeout=20.0), ar.ready(), ar.successful())
            print("pool_map:", pool_proxy.map(pool_double, [1, 2, 3, 4]))
            mr_res = pool_proxy.map_async(pool_double, [5, 6])
            print("pool_map_async:", mr_res.get(timeout=20.0))
            print("pool_starmap:", pool_proxy.starmap(pool_add, [(1, 2), (3, 4)]))
            smr = pool_proxy.starmap_async(pool_add, [(10, 20)])
            print("pool_starmap_async:", smr.get(timeout=20.0))

            it = pool_proxy.imap(pool_double, [3, 4, 5])
            print("imap_proxy_type:", isinstance(it, mm.IteratorProxy))
            print("pool_imap:", list(it))

            it_u = pool_proxy.imap_unordered(pool_double, [3, 4, 5])
            print("imap_u_proxy_type:", isinstance(it_u, mm.IteratorProxy))
            print("pool_imap_unordered:", sorted(it_u))

            pool_proxy.close()
            pool_proxy.join()

    # join() after shutdown returns None; get_server() raises ProcessError
    print("shutdown_join:", mgr.join())
    try:
        mgr.get_server()
        print("shutdown_get_server: UNEXPECTED")
    except mm.ProcessError:
        print("shutdown_get_server: ProcessError")

    # ── 4. multiprocessing.connection: families, XmlListener, XmlClient ──────
    expected_families = ["AF_INET", "AF_PIPE"] if sys.platform == "win32" else ["AF_INET", "AF_UNIX"]
    print("families_match:", mc.families == expected_families)
    print("xml_listener_sub:", issubclass(mc.XmlListener, mc.Listener))

    xml_results = []
    with mc.XmlListener(("127.0.0.1", 0), authkey=b"xmlsecret") as xlistener:
        def xml_client_worker():
            c = mc.XmlClient(xlistener.address, authkey=b"xmlsecret")
            try:
                xml_results.append(("client_wrapper", isinstance(c, mc.ConnectionWrapper)))
                c.send({"nums": [1, 2, 3], "none": None, "ok": True, "text": "hello"})
                xml_results.append(("client_recv", c.recv()))
            finally:
                c.close()

        t_xml = threading.Thread(target=xml_client_worker)
        t_xml.start()
        sconn = xlistener.accept()
        try:
            print("server_wrapper:", isinstance(sconn, mc.ConnectionWrapper))
            received = sconn.recv()
            print("server_recv:", received["nums"], received["none"], received["ok"], received["text"])
            sconn.send(["reply", 99, False])
        finally:
            sconn.close()
        t_xml.join(timeout=5.0)
    print("xml_client_results:", xml_results)

    # Wrong authkey on XmlListener/XmlClient raises AuthenticationError
    auth_err = []
    with mc.XmlListener(("127.0.0.1", 0), authkey=b"goodkey") as xlistener2:
        def bad_client():
            try:
                c = mc.XmlClient(xlistener2.address, authkey=b"badkey")
                c.close()
                auth_err.append("UNEXPECTED")
            except mc.AuthenticationError:
                auth_err.append("AuthenticationError")
            except EOFError:
                auth_err.append("AuthenticationError")

        t_bad = threading.Thread(target=bad_client)
        t_bad.start()
        try:
            c2 = xlistener2.accept()
            c2.close()
            print("server_bad_auth: UNEXPECTED")
        except mc.AuthenticationError:
            print("server_bad_auth: AuthenticationError")
        t_bad.join(timeout=5.0)
    print("client_bad_auth:", auth_err)

    # ── 5. multiprocessing.reduction: AbstractReducer & platform exports ─────
    common_ar = [
        "ForkingPickler",
        "register",
        "dump",
        "send_handle",
        "recv_handle",
        "_reduce_method",
        "_reduce_method_descriptor",
        "_rebuild_partial",
        "_reduce_socket",
        "_rebuild_socket",
    ]
    print("ar_common:", all(hasattr(mr.AbstractReducer, n) for n in common_ar))
    print("ar_meta:", type(mr.AbstractReducer).__name__)
    print("ar_same_fp:", mr.AbstractReducer.ForkingPickler is mr.ForkingPickler)
    print("ar_same_dump:", mr.AbstractReducer.dump is mr.dump)
    buf = io.BytesIO()
    mr.AbstractReducer.dump({"k": [1, 2, 3]}, buf)
    print("ar_dump_roundtrip:", mr.ForkingPickler.loads(buf.getvalue()))

    if sys.platform == "win32":
        print(
            "ar_win:",
            hasattr(mr.AbstractReducer, "DupHandle"),
            hasattr(mr.AbstractReducer, "duplicate"),
            hasattr(mr.AbstractReducer, "steal_handle"),
            not hasattr(mr.AbstractReducer, "DupFd"),
        )
    else:
        print(
            "ar_unix:",
            hasattr(mr.AbstractReducer, "DupFd"),
            hasattr(mr.AbstractReducer, "sendfds"),
            hasattr(mr.AbstractReducer, "recvfds"),
            not hasattr(mr.AbstractReducer, "DupHandle"),
        )

    # ── 6. multiprocessing.pool: Pool.Process & ThreadPool.Process ───────────
    ctx = mp.get_context("spawn")
    p_inst = mp_pool.Pool.Process(ctx, target=noop_child)
    tp_inst = mp_pool.ThreadPool.Process(ctx, target=noop_child)
    print("pool_process:", type(p_inst).__name__, type(tp_inst).__name__)

    # ── 7. Platform-specific: popen_spawn_win32 (Win) & spawnv_passfds (POSIX) ─
    if sys.platform == "win32":
        import multiprocessing.popen_spawn_win32 as mpw

        win_methods = ["duplicate_for_child", "wait", "poll", "terminate", "kill", "close"]
        print(
            "popen_win32_surface:",
            mpw.Popen.method,
            mpw.TERMINATE == 0x10000,
            hasattr(mpw, "WINENV"),
            all(hasattr(mpw.Popen, m) for m in win_methods),
        )
        # spawnv_passfds raises ModuleNotFoundError on Windows
        try:
            mu.spawnv_passfds("x", ["x"], [])
            print("win_spawnv: UNEXPECTED")
        except ModuleNotFoundError:
            print("win_spawnv: ModuleNotFoundError")
    else:
        r_fd, w_fd = os.pipe()
        try:
            child_code = f"import os; os.write({w_fd}, b'passfd_ok')"
            pid = mu.spawnv_passfds(
                os.fsencode(sys.executable),
                [sys.executable, "-c", child_code],
                [w_fd],
            )
            os.close(w_fd)
            w_fd = -1
            data = os.read(r_fd, 64)
            _, status = os.waitpid(pid, 0)
            print("posix_spawnv:", data, os.waitstatus_to_exitcode(status))
        finally:
            os.close(r_fd)
            if w_fd >= 0:
                os.close(w_fd)

    print("multiprocessing_gaps_3953_ok")

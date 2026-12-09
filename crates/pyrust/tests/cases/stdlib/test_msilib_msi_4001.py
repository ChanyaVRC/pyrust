"""CPython 3.12.3 differential parity tests for PEP 594 Windows msilib/_msi (#4001)."""

import os
import re
import shutil
import sys
import tempfile
import warnings

if sys.platform != "win32":
    print("== non-Windows platform gating")
    for mod_name in ("_msi", "msilib", "msilib.schema", "msilib.sequence", "msilib.text"):
        try:
            __import__(mod_name)
            raise AssertionError(f"expected ModuleNotFoundError for {mod_name}")
        except ModuleNotFoundError:
            print(f"{mod_name}: ModuleNotFoundError OK")
else:
    # =========================================================================
    # 1. Exact DeprecationWarning on import
    # =========================================================================
    print("== 1. import DeprecationWarning")
    for mod_name in ("msilib.text", "msilib.sequence", "msilib.schema", "msilib", "_msi"):
        sys.modules.pop(mod_name, None)

    with warnings.catch_warnings(record=True) as w_msi:
        warnings.simplefilter("always")
        import _msi

    print("_msi warnings:", [(x.category.__name__, str(x.message)) for x in w_msi])
    assert len(w_msi) == 0

    with warnings.catch_warnings(record=True) as w_msilib:
        warnings.simplefilter("always")
        import msilib
        import msilib.schema
        import msilib.sequence
        import msilib.text

    print(
        "msilib warnings:",
        [(x.category.__name__, str(x.message)) for x in w_msilib],
    )
    assert len(w_msilib) == 1
    assert w_msilib[0].category is DeprecationWarning
    assert (
        str(w_msilib[0].message)
        == "'msilib' is deprecated and slated for removal in Python 3.13"
    )

    # =========================================================================
    # 2. Module exports, constants, and object identity
    # =========================================================================
    print("== 2. module exports & constants")
    msi_public = sorted(k for k in dir(_msi) if not k.startswith("__"))
    print("_msi public count:", len(msi_public))
    expected_msi_public = [
        "CreateRecord",
        "FCICreate",
        "MSICOLINFO_NAMES",
        "MSICOLINFO_TYPES",
        "MSIDBOPEN_CREATE",
        "MSIDBOPEN_CREATEDIRECT",
        "MSIDBOPEN_DIRECT",
        "MSIDBOPEN_PATCHFILE",
        "MSIDBOPEN_READONLY",
        "MSIDBOPEN_TRANSACT",
        "MSIError",
        "MSIMODIFY_ASSIGN",
        "MSIMODIFY_DELETE",
        "MSIMODIFY_INSERT",
        "MSIMODIFY_INSERT_TEMPORARY",
        "MSIMODIFY_MERGE",
        "MSIMODIFY_REFRESH",
        "MSIMODIFY_REPLACE",
        "MSIMODIFY_SEEK",
        "MSIMODIFY_UPDATE",
        "MSIMODIFY_VALIDATE",
        "MSIMODIFY_VALIDATE_DELETE",
        "MSIMODIFY_VALIDATE_FIELD",
        "MSIMODIFY_VALIDATE_NEW",
        "OpenDatabase",
        "PID_APPNAME",
        "PID_AUTHOR",
        "PID_CHARCOUNT",
        "PID_CODEPAGE",
        "PID_COMMENTS",
        "PID_CREATE_DTM",
        "PID_KEYWORDS",
        "PID_LASTAUTHOR",
        "PID_LASTPRINTED",
        "PID_LASTSAVE_DTM",
        "PID_PAGECOUNT",
        "PID_REVNUMBER",
        "PID_SECURITY",
        "PID_SUBJECT",
        "PID_TEMPLATE",
        "PID_TITLE",
        "PID_WORDCOUNT",
        "UuidCreate",
    ]
    assert msi_public == expected_msi_public, (msi_public, expected_msi_public)

    const_values = {
        "MSICOLINFO_NAMES": 0,
        "MSICOLINFO_TYPES": 1,
        "MSIDBOPEN_READONLY": 0,
        "MSIDBOPEN_TRANSACT": 1,
        "MSIDBOPEN_DIRECT": 2,
        "MSIDBOPEN_CREATE": 3,
        "MSIDBOPEN_CREATEDIRECT": 4,
        "MSIDBOPEN_PATCHFILE": 32,
        "MSIMODIFY_SEEK": -1,
        "MSIMODIFY_REFRESH": 0,
        "MSIMODIFY_INSERT": 1,
        "MSIMODIFY_UPDATE": 2,
        "MSIMODIFY_ASSIGN": 3,
        "MSIMODIFY_REPLACE": 4,
        "MSIMODIFY_MERGE": 5,
        "MSIMODIFY_DELETE": 6,
        "MSIMODIFY_INSERT_TEMPORARY": 7,
        "MSIMODIFY_VALIDATE": 8,
        "MSIMODIFY_VALIDATE_NEW": 9,
        "MSIMODIFY_VALIDATE_FIELD": 10,
        "MSIMODIFY_VALIDATE_DELETE": 11,
        "PID_CODEPAGE": 1,
        "PID_TITLE": 2,
        "PID_SUBJECT": 3,
        "PID_AUTHOR": 4,
        "PID_KEYWORDS": 5,
        "PID_COMMENTS": 6,
        "PID_TEMPLATE": 7,
        "PID_LASTAUTHOR": 8,
        "PID_REVNUMBER": 9,
        "PID_LASTPRINTED": 11,
        "PID_CREATE_DTM": 12,
        "PID_LASTSAVE_DTM": 13,
        "PID_PAGECOUNT": 14,
        "PID_WORDCOUNT": 15,
        "PID_CHARCOUNT": 16,
        "PID_APPNAME": 18,
        "PID_SECURITY": 19,
    }
    for k, v in const_values.items():
        assert getattr(_msi, k) == v, (k, getattr(_msi, k), v)
        assert getattr(msilib, k) == v, (k, getattr(msilib, k), v)

    assert issubclass(_msi.MSIError, Exception)
    assert _msi.MSIError.__module__ == "_msi"
    assert msilib.MSIError is _msi.MSIError
    assert msilib.OpenDatabase is _msi.OpenDatabase
    assert msilib.CreateRecord is _msi.CreateRecord
    assert msilib.UuidCreate is _msi.UuidCreate
    assert msilib.FCICreate is _msi.FCICreate
    assert msilib.__package__ == "msilib"
    assert hasattr(msilib, "__path__")
    assert msilib.schema.__package__ == "msilib"
    assert msilib.sequence.__package__ == "msilib"
    assert msilib.text.__package__ == "msilib"
    assert msilib.AMD64 is msilib.Win64
    assert isinstance(msilib.AMD64, bool)
    assert issubclass(msilib.RadioButtonGroup, msilib.Control)
    assert msilib.datasizemask == 0x00FF
    assert msilib.type_valid == 0x0100
    assert msilib.type_localizable == 0x0200
    assert msilib.typemask == 0x0C00
    assert msilib.type_long == 0x0000
    assert msilib.type_short == 0x0400
    assert msilib.type_string == 0x0C00
    assert msilib.type_binary == 0x0800
    assert msilib.type_nullable == 0x1000
    assert msilib.type_key == 0x2000
    assert msilib.knownbits == 0x3FFF
    print("exports & constants OK")

    # =========================================================================
    # 3. UuidCreate & gen_uuid
    # =========================================================================
    print("== 3. UuidCreate & gen_uuid")
    u1 = _msi.UuidCreate()
    u2 = _msi.UuidCreate()
    assert re.match(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$", u1)
    assert u1 != u2
    g1 = msilib.gen_uuid()
    assert re.match(
        r"^\{[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}\}$", g1
    )
    print("UUID format & uniqueness OK")

    # =========================================================================
    # 4. Record API
    # =========================================================================
    print("== 4. Record API")
    r = _msi.CreateRecord(3)
    assert r.GetFieldCount() == 3
    assert r.GetString(1) == ""
    r.SetInteger(1, 42)
    r.SetString(2, "hello world")
    assert r.GetInteger(1) == 42
    assert r.GetString(1) == "42"
    assert r.GetString(2) == "hello world"
    assert r.GetString(3) == ""
    for bad_idx in (2, 3):
        try:
            r.GetInteger(bad_idx)
            raise AssertionError("expected MSIError")
        except _msi.MSIError as e:
            print(f"GetInteger({bad_idx}) error:", str(e))
    r.ClearData()
    assert r.GetString(1) == ""
    assert r.GetString(2) == ""
    assert _msi.CreateRecord(0).GetFieldCount() == 0
    try:
        _msi.CreateRecord(-1)
        raise AssertionError("expected MSIError for CreateRecord(-1)")
    except _msi.MSIError:
        print("CreateRecord(-1) raised MSIError OK")

    # =========================================================================
    # 5. msilib.schema, msilib.sequence, msilib.text, Table, Binary, make_id
    # =========================================================================
    print("== 5. schema / sequence / text / helpers")
    print("schema tables count:", len(msilib.schema.tables))
    print("schema validation records count:", len(msilib.schema._Validation_records))
    assert len(msilib.schema.tables) == 85
    assert len(msilib.schema._Validation_records) == 424
    assert msilib.schema.Property.name == "Property"
    print("Property SQL:", msilib.schema.Property.sql())
    print("File SQL:", msilib.schema.File.sql())
    print("Validation sample[0]:", msilib.schema._Validation_records[0])
    print("Validation sample[-1]:", msilib.schema._Validation_records[-1])

    print("sequence.tables:", msilib.sequence.tables)
    print(
        "sequence lens:",
        [len(getattr(msilib.sequence, t)) for t in msilib.sequence.tables],
    )
    seq_copy = list(msilib.sequence.AdminExecuteSequence)
    msilib.change_sequence(seq_copy, "InstallFiles", seqno=4050)
    assert ("InstallFiles", None, 4050) in seq_copy
    msilib.change_sequence(seq_copy, "InstallFiles", cond="NOT REMOVE")
    assert ("InstallFiles", "NOT REMOVE", 4050) in seq_copy
    try:
        msilib.change_sequence(seq_copy, "NoSuchAction", seqno=10)
        raise AssertionError("expected ValueError")
    except ValueError as e:
        print("change_sequence missing error:", str(e))

    print("text.tables:", msilib.text.tables)
    print("ActionText len:", len(msilib.text.ActionText), "UIText len:", len(msilib.text.UIText))
    print("ActionText[0]:", msilib.text.ActionText[0])
    print("UIText[0]:", msilib.text.UIText[0])
    print("UIText[-1]:", msilib.text.UIText[-1])

    custom_tbl = msilib.Table("CustomTbl")
    custom_tbl.add_field(1, "Id", msilib.type_string | 72 | msilib.type_key | msilib.type_valid)
    custom_tbl.add_field(2, "ShortVal", msilib.type_short | 2 | msilib.type_nullable | msilib.type_valid)
    custom_tbl.add_field(3, "LongVal", msilib.type_long | 4 | msilib.type_valid)
    custom_tbl.add_field(4, "Blob", msilib.type_binary | msilib.type_nullable | msilib.type_valid)
    custom_tbl.add_field(5, "Title", msilib.type_string | msilib.type_localizable | msilib.type_nullable | msilib.type_valid)
    print("CustomTbl SQL:", custom_tbl.sql())

    b = msilib.Binary("banner.bmp")
    print("Binary:", b.name, repr(b))

    for s in ("abc", "123.txt", ".hidden", "a-b c/d.py", "A_1.2"):
        print(f"make_id({s!r}):", msilib.make_id(s))

    # =========================================================================
    # 6. FCICreate + Full MSI Database Roundtrip
    # =========================================================================
    print("== 6. FCICreate & full MSI roundtrip")
    tmp_dir = tempfile.mkdtemp()
    try:
        f_txt = os.path.join(tmp_dir, "hello.txt")
        f_py = os.path.join(tmp_dir, "sample.py")
        f_extra = os.path.join(tmp_dir, "extra.dat")
        with open(f_txt, "wb") as fh:
            fh.write(b"hello msilib cabinet\n" * 20)
        with open(f_py, "wb") as fh:
            fh.write(b"print('installed')\n")
        with open(f_extra, "wb") as fh:
            fh.write(b"\x00\x01\x02\x03binary payload")

        cab_path = os.path.join(tmp_dir, "direct.cab")
        ret = _msi.FCICreate(cab_path, [(f_txt, "hello.txt"), (f_py, "sample.py")])
        assert ret is None
        with open(cab_path, "rb") as fh:
            magic = fh.read(4)
        print("FCICreate magic:", magic, "nonempty:", os.path.getsize(cab_path) > 36)
        assert magic == b"MSCF"

        empty_cab = os.path.join(tmp_dir, "empty.cab")
        assert _msi.FCICreate(empty_cab, []) is None
        assert os.path.exists(empty_cab)
        print("FCICreate empty OK")

        msi_path = os.path.join(tmp_dir, "test_pkg.msi")
        prod_code = "{11111111-2222-3333-4444-555555555555}"
        db = msilib.init_database(
            msi_path,
            msilib.schema,
            "DemoProduct",
            prod_code,
            "1.2.3",
            "DemoManufacturer",
        )
        msilib.add_tables(db, msilib.sequence)
        msilib.add_tables(db, msilib.text)

        feat = msilib.Feature(
            db, "MainFeature", "Main", "Main feature", 1, directory="TARGETDIR"
        )
        feat.set_current()

        msilib._directories.clear()
        cab = msilib.CAB("pkgcab")
        root = msilib.Directory(db, cab, None, tmp_dir, "TARGETDIR", "SourceDir")
        for short_probe in (
            "a.txt",
            "longfilename.txt",
            "longfilename2.txt",
            "a+b.c",
            "noext",
            "a.b.c",
            ".bashrc",
            "README.markdown",
        ):
            print(f"make_short({short_probe!r}):", root.make_short(short_probe))

        root.add_file("hello.txt")
        root.add_file("sample.py")
        root.remove_pyc()

        sub_dir = os.path.join(tmp_dir, "sub")
        os.makedirs(sub_dir, exist_ok=True)
        for name in ("g1.txt", "g2.txt", "skip.txt"):
            with open(os.path.join(sub_dir, name), "wb") as fh:
                fh.write(f"content:{name}\n".encode("ascii"))
        sub = msilib.Directory(db, cab, root, "sub", "SUBDIR", "sub", componentflags=0)
        sub.start_component(component="SubComp", keyfile="g1.txt")
        globbed = sorted(sub.glob("*.txt", exclude=["skip.txt"]))
        print("globbed:", globbed)

        cab.commit(db)

        msilib.add_stream(db, "ExtraStream", f_extra)
        msilib.add_data(db, "Binary", [("LogoBin", msilib.Binary(f_extra))])

        try:
            msilib.add_data(db, "Property", [("BadType", object())])
            raise AssertionError("expected TypeError")
        except TypeError as e:
            print("add_data bad type:", str(e))

        dlg = msilib.Dialog(
            db, "WelcomeDlg", 50, 50, 300, 200, 3, "Welcome", "Next", "Next", "Cancel"
        )
        dlg.text("Title", 10, 10, 200, 20, 3, "Hello MSI")
        dlg.bitmap("Banner", 0, 0, 50, 50, "LogoBin")
        dlg.line("Rule", 0, 150, 300, 0)
        btn = dlg.pushbutton("Next", 200, 170, 50, 18, 3, "Next", "Cancel")
        btn.event("EndDialog", "Return")
        btn.condition("Enable", "1")
        btn.mapping("Text", "ActionText")
        rg = dlg.radiogroup("Choice", 10, 40, 100, 60, 3, "CHOICE", "Pick", "Next")
        rg.add("Opt1", 0, 0, 80, 15, "Option 1")
        rg.add("Opt2", 0, 20, 80, 15, "Option 2", "val2")
        dlg.checkbox("Agree", 10, 110, 100, 15, 3, "AGREE", "I agree", "Next")

        # SQL view, column info, update, delete, parameterized execute
        v_col = db.OpenView("SELECT Property, Value FROM Property")
        ci_names = v_col.GetColumnInfo(_msi.MSICOLINFO_NAMES)
        ci_types = v_col.GetColumnInfo(_msi.MSICOLINFO_TYPES)
        print(
            "Property cols:",
            [ci_names.GetString(i) for i in range(1, ci_names.GetFieldCount() + 1)],
            [ci_types.GetString(i) for i in range(1, ci_types.GetFieldCount() + 1)],
        )
        v_col.Execute(None)
        props = {}
        while True:
            rec = v_col.Fetch()
            if rec is None:
                break
            props[rec.GetString(1)] = rec.GetString(2)
        v_col.Close()
        print("Properties:", sorted(props.items()))

        # Parameterized query
        v_param = db.OpenView("SELECT Value FROM Property WHERE Property = ?")
        p_rec = _msi.CreateRecord(1)
        p_rec.SetString(1, "ProductVersion")
        v_param.Execute(p_rec)
        found = v_param.Fetch()
        print("Parameterized ProductVersion:", found.GetString(1))
        assert v_param.Fetch() is None
        v_param.Close()

        # Modify UPDATE and DELETE
        v_mod = db.OpenView("SELECT Property, Value FROM Property WHERE Property = 'ProductVersion'")
        v_mod.Execute(None)
        mod_rec = v_mod.Fetch()
        mod_rec.SetString(2, "2.0.0")
        v_mod.Modify(_msi.MSIMODIFY_UPDATE, mod_rec)
        v_mod.Close()

        v_chk = db.OpenView("SELECT Value FROM Property WHERE Property = 'ProductVersion'")
        v_chk.Execute(None)
        chk_rec = v_chk.Fetch()
        print("Updated ProductVersion:", chk_rec.GetString(1))
        v_chk.Close()

        # Modify INSERT + DELETE roundtrip
        msilib.add_data(db, "Property", [("TempProp", "tempval")])
        v_del = db.OpenView("SELECT Property, Value FROM Property WHERE Property = 'TempProp'")
        v_del.Execute(None)
        del_rec = v_del.Fetch()
        assert del_rec.GetString(2) == "tempval"
        v_del.Modify(_msi.MSIMODIFY_DELETE, del_rec)
        v_del.Close()
        v_del2 = db.OpenView("SELECT Property FROM Property WHERE Property = 'TempProp'")
        v_del2.Execute(None)
        assert v_del2.Fetch() is None
        v_del2.Close()
        print("MSIMODIFY_DELETE OK")

        # Verify File, Media, RadioButton, RemoveFile, _Streams
        for tbl_label, sql in (
            ("File", "SELECT File, FileName, FileSize, Sequence FROM File ORDER BY Sequence"),
            ("Media", "SELECT DiskId, LastSequence, Cabinet FROM Media"),
            ("RadioButton", "SELECT Property, `Order`, Value, Text FROM RadioButton ORDER BY `Order`"),
            ("RemoveFile", "SELECT FileKey, FileName, InstallMode FROM RemoveFile ORDER BY FileKey"),
            ("_Streams", "SELECT Name FROM _Streams WHERE Name='ExtraStream'"),
        ):
            vq = db.OpenView(sql)
            vq.Execute(None)
            rows = []
            while True:
                rq = vq.Fetch()
                if rq is None:
                    break
                rows.append([rq.GetString(i) for i in range(1, rq.GetFieldCount() + 1)])
            vq.Close()
            print(f"{tbl_label}:", rows)

        db.Commit()
        del v_col, ci_names, ci_types, v_param, p_rec, found, v_mod, mod_rec, v_chk, chk_rec, v_del, del_rec, v_del2, vq
        db.Close()
        # Double Close is a no-op
        assert db.Close() is None

        # Closed DB raises MSIError on OpenView/Commit
        try:
            db.OpenView("SELECT * FROM Property")
            raise AssertionError("expected MSIError on closed DB")
        except _msi.MSIError as e:
            print("closed DB OpenView error:", str(e))
        try:
            db.Commit()
            raise AssertionError("expected MSIError on closed DB")
        except _msi.MSIError as e:
            print("closed DB Commit error:", str(e))

        # Reopen read-only and verify SummaryInformation
        db_ro = _msi.OpenDatabase(msi_path, _msi.MSIDBOPEN_READONLY)
        si = db_ro.GetSummaryInformation(0)
        print("SI count:", si.GetPropertyCount())
        for pid_name in (
            "PID_TITLE",
            "PID_SUBJECT",
            "PID_AUTHOR",
            "PID_TEMPLATE",
            "PID_WORDCOUNT",
            "PID_PAGECOUNT",
            "PID_APPNAME",
            "PID_COMMENTS",
        ):
            print(f"SI {pid_name}:", repr(si.GetProperty(getattr(_msi, pid_name))))

        try:
            si.SetProperty(_msi.PID_TITLE, b"bytes-not-allowed")
            raise AssertionError("expected TypeError for bytes")
        except TypeError as e:
            print("SI SetProperty bytes error:", str(e))

        del si
        db_ro.Close()

        # Missing DB raises MSIError
        try:
            _msi.OpenDatabase(os.path.join(tmp_dir, "missing.msi"), _msi.MSIDBOPEN_READONLY)
            raise AssertionError("expected MSIError for missing DB")
        except _msi.MSIError:
            print("missing DB raised MSIError OK")

    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)

    print("ALL MSILIB/_MSI PARITY CHECKS PASSED")

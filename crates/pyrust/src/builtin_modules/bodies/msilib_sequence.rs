// `msilib.sequence` module — 100% native-Rust CPython 3.12.3 implementation
// (PEP 594, issue #4001).
//
// Reference: CPython 3.12 `Lib/msilib/sequence.py`

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

type SeqEntry = (&'static str, Option<&'static str>, i64);

const ADMIN_EXECUTE_SEQUENCE: &[SeqEntry] = &[
    ("InstallInitialize", None, 1500),
    ("InstallFinalize", None, 6600),
    ("InstallFiles", None, 4000),
    ("InstallAdminPackage", None, 3900),
    ("FileCost", None, 900),
    ("CostInitialize", None, 800),
    ("CostFinalize", None, 1000),
    ("InstallValidate", None, 1400),
];

const ADMIN_UI_SEQUENCE: &[SeqEntry] = &[
    ("FileCost", None, 900),
    ("CostInitialize", None, 800),
    ("CostFinalize", None, 1000),
    ("ExecuteAction", None, 1300),
    ("ExitDialog", None, -1),
    ("FatalError", None, -3),
    ("UserExit", None, -2),
];

const ADVT_EXECUTE_SEQUENCE: &[SeqEntry] = &[
    ("InstallInitialize", None, 1500),
    ("InstallFinalize", None, 6600),
    ("CostInitialize", None, 800),
    ("CostFinalize", None, 1000),
    ("InstallValidate", None, 1400),
    ("CreateShortcuts", None, 4500),
    ("MsiPublishAssemblies", None, 6250),
    ("PublishComponents", None, 6200),
    ("PublishFeatures", None, 6300),
    ("PublishProduct", None, 6400),
    ("RegisterClassInfo", None, 4600),
    ("RegisterExtensionInfo", None, 4700),
    ("RegisterMIMEInfo", None, 4900),
    ("RegisterProgIdInfo", None, 4800),
];

const INSTALL_EXECUTE_SEQUENCE: &[SeqEntry] = &[
    ("InstallInitialize", None, 1500),
    ("InstallFinalize", None, 6600),
    ("InstallFiles", None, 4000),
    ("FileCost", None, 900),
    ("CostInitialize", None, 800),
    ("CostFinalize", None, 1000),
    ("InstallValidate", None, 1400),
    ("CreateShortcuts", None, 4500),
    ("MsiPublishAssemblies", None, 6250),
    ("PublishComponents", None, 6200),
    ("PublishFeatures", None, 6300),
    ("PublishProduct", None, 6400),
    ("RegisterClassInfo", None, 4600),
    ("RegisterExtensionInfo", None, 4700),
    ("RegisterMIMEInfo", None, 4900),
    ("RegisterProgIdInfo", None, 4800),
    ("AllocateRegistrySpace", Some("NOT Installed"), 1550),
    ("AppSearch", None, 400),
    ("BindImage", None, 4300),
    ("CCPSearch", Some("NOT Installed"), 500),
    ("CreateFolders", None, 3700),
    ("DeleteServices", Some("VersionNT"), 2000),
    ("DuplicateFiles", None, 4210),
    ("FindRelatedProducts", None, 200),
    ("InstallODBC", None, 5400),
    ("InstallServices", Some("VersionNT"), 5800),
    ("IsolateComponents", None, 950),
    ("LaunchConditions", None, 100),
    ("MigrateFeatureStates", None, 1200),
    ("MoveFiles", None, 3800),
    ("PatchFiles", None, 4090),
    ("ProcessComponents", None, 1600),
    ("RegisterComPlus", None, 5700),
    ("RegisterFonts", None, 5300),
    ("RegisterProduct", None, 6100),
    ("RegisterTypeLibraries", None, 5500),
    ("RegisterUser", None, 6000),
    ("RemoveDuplicateFiles", None, 3400),
    ("RemoveEnvironmentStrings", None, 3300),
    ("RemoveExistingProducts", None, 6700),
    ("RemoveFiles", None, 3500),
    ("RemoveFolders", None, 3600),
    ("RemoveIniValues", None, 3100),
    ("RemoveODBC", None, 2400),
    ("RemoveRegistryValues", None, 2600),
    ("RemoveShortcuts", None, 3200),
    ("RMCCPSearch", Some("NOT Installed"), 600),
    ("SelfRegModules", None, 5600),
    ("SelfUnregModules", None, 2200),
    ("SetODBCFolders", None, 1100),
    ("StartServices", Some("VersionNT"), 5900),
    ("StopServices", Some("VersionNT"), 1900),
    ("MsiUnpublishAssemblies", None, 1750),
    ("UnpublishComponents", None, 1700),
    ("UnpublishFeatures", None, 1800),
    ("UnregisterClassInfo", None, 2700),
    ("UnregisterComPlus", None, 2100),
    ("UnregisterExtensionInfo", None, 2800),
    ("UnregisterFonts", None, 2500),
    ("UnregisterMIMEInfo", None, 3000),
    ("UnregisterProgIdInfo", None, 2900),
    ("UnregisterTypeLibraries", None, 2300),
    ("ValidateProductID", None, 700),
    ("WriteEnvironmentStrings", None, 5200),
    ("WriteIniValues", None, 5100),
    ("WriteRegistryValues", None, 5000),
];

const INSTALL_UI_SEQUENCE: &[SeqEntry] = &[
    ("FileCost", None, 900),
    ("CostInitialize", None, 800),
    ("CostFinalize", None, 1000),
    ("ExecuteAction", None, 1300),
    ("ExitDialog", None, -1),
    ("FatalError", None, -3),
    ("UserExit", None, -2),
    ("AppSearch", None, 400),
    ("CCPSearch", Some("NOT Installed"), 500),
    ("FindRelatedProducts", None, 200),
    ("IsolateComponents", None, 950),
    ("LaunchConditions", None, 100),
    ("MigrateFeatureStates", None, 1200),
    ("RMCCPSearch", Some("NOT Installed"), 600),
    ("ValidateProductID", None, 700),
];

fn build_seq(entries: &[SeqEntry]) -> Value {
    Value::list(
        entries
            .iter()
            .map(|&(action, cond, seq)| {
                Value::tuple(vec![
                    Value::string(action),
                    match cond {
                        Some(s) => Value::string(s),
                        None => Value::none(),
                    },
                    Value::int(seq),
                ])
            })
            .collect(),
    )
}

pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let mut m = module.borrow_mut();
    m.insert_attr(
        "AdminExecuteSequence".to_string(),
        build_seq(ADMIN_EXECUTE_SEQUENCE),
    );
    m.insert_attr("AdminUISequence".to_string(), build_seq(ADMIN_UI_SEQUENCE));
    m.insert_attr(
        "AdvtExecuteSequence".to_string(),
        build_seq(ADVT_EXECUTE_SEQUENCE),
    );
    m.insert_attr(
        "InstallExecuteSequence".to_string(),
        build_seq(INSTALL_EXECUTE_SEQUENCE),
    );
    m.insert_attr(
        "InstallUISequence".to_string(),
        build_seq(INSTALL_UI_SEQUENCE),
    );
    m.insert_attr(
        "tables".to_string(),
        Value::list(vec![
            Value::string("AdminExecuteSequence"),
            Value::string("AdminUISequence"),
            Value::string("AdvtExecuteSequence"),
            Value::string("InstallExecuteSequence"),
            Value::string("InstallUISequence"),
        ]),
    );
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
    }
}

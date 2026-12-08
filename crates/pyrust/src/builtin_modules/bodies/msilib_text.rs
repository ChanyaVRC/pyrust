// `msilib.text` module — 100% native-Rust CPython 3.12.3 implementation
// (PEP 594, issue #4001).
//
// Reference: CPython 3.12 `Lib/msilib/text.py`

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

const ACTION_TEXT: &[(&str, &str, Option<&str>)] = &[
    ("InstallValidate", "Validating install", None),
    (
        "InstallFiles",
        "Copying new files",
        Some("File: [1],  Directory: [9],  Size: [6]"),
    ),
    (
        "InstallAdminPackage",
        "Copying network install files",
        Some("File: [1], Directory: [9], Size: [6]"),
    ),
    ("FileCost", "Computing space requirements", None),
    ("CostInitialize", "Computing space requirements", None),
    ("CostFinalize", "Computing space requirements", None),
    (
        "CreateShortcuts",
        "Creating shortcuts",
        Some("Shortcut: [1]"),
    ),
    (
        "PublishComponents",
        "Publishing Qualified Components",
        Some("Component ID: [1], Qualifier: [2]"),
    ),
    (
        "PublishFeatures",
        "Publishing Product Features",
        Some("Feature: [1]"),
    ),
    ("PublishProduct", "Publishing product information", None),
    (
        "RegisterClassInfo",
        "Registering Class servers",
        Some("Class Id: [1]"),
    ),
    (
        "RegisterExtensionInfo",
        "Registering extension servers",
        Some("Extension: [1]"),
    ),
    (
        "RegisterMIMEInfo",
        "Registering MIME info",
        Some("MIME Content Type: [1], Extension: [2]"),
    ),
    (
        "RegisterProgIdInfo",
        "Registering program identifiers",
        Some("ProgId: [1]"),
    ),
    (
        "AllocateRegistrySpace",
        "Allocating registry space",
        Some("Free space: [1]"),
    ),
    (
        "AppSearch",
        "Searching for installed applications",
        Some("Property: [1], Signature: [2]"),
    ),
    ("BindImage", "Binding executables", Some("File: [1]")),
    ("CCPSearch", "Searching for qualifying products", None),
    ("CreateFolders", "Creating folders", Some("Folder: [1]")),
    ("DeleteServices", "Deleting services", Some("Service: [1]")),
    (
        "DuplicateFiles",
        "Creating duplicate files",
        Some("File: [1],  Directory: [9],  Size: [6]"),
    ),
    (
        "FindRelatedProducts",
        "Searching for related applications",
        Some("Found application: [1]"),
    ),
    ("InstallODBC", "Installing ODBC components", None),
    (
        "InstallServices",
        "Installing new services",
        Some("Service: [2]"),
    ),
    ("LaunchConditions", "Evaluating launch conditions", None),
    (
        "MigrateFeatureStates",
        "Migrating feature states from related applications",
        Some("Application: [1]"),
    ),
    (
        "MoveFiles",
        "Moving files",
        Some("File: [1],  Directory: [9],  Size: [6]"),
    ),
    (
        "PatchFiles",
        "Patching files",
        Some("File: [1],  Directory: [2],  Size: [3]"),
    ),
    ("ProcessComponents", "Updating component registration", None),
    (
        "RegisterComPlus",
        "Registering COM+ Applications and Components",
        Some("AppId: [1]{{, AppType: [2], Users: [3], RSN: [4]}}"),
    ),
    ("RegisterFonts", "Registering fonts", Some("Font: [1]")),
    ("RegisterProduct", "Registering product", Some("[1]")),
    (
        "RegisterTypeLibraries",
        "Registering type libraries",
        Some("LibID: [1]"),
    ),
    ("RegisterUser", "Registering user", Some("[1]")),
    (
        "RemoveDuplicateFiles",
        "Removing duplicated files",
        Some("File: [1], Directory: [9]"),
    ),
    (
        "RemoveEnvironmentStrings",
        "Updating environment strings",
        Some("Name: [1], Value: [2], Action [3]"),
    ),
    (
        "RemoveExistingProducts",
        "Removing applications",
        Some("Application: [1], Command line: [2]"),
    ),
    (
        "RemoveFiles",
        "Removing files",
        Some("File: [1], Directory: [9]"),
    ),
    ("RemoveFolders", "Removing folders", Some("Folder: [1]")),
    (
        "RemoveIniValues",
        "Removing INI files entries",
        Some("File: [1],  Section: [2],  Key: [3], Value: [4]"),
    ),
    ("RemoveODBC", "Removing ODBC components", None),
    (
        "RemoveRegistryValues",
        "Removing system registry values",
        Some("Key: [1], Name: [2]"),
    ),
    (
        "RemoveShortcuts",
        "Removing shortcuts",
        Some("Shortcut: [1]"),
    ),
    ("RMCCPSearch", "Searching for qualifying products", None),
    (
        "SelfRegModules",
        "Registering modules",
        Some("File: [1], Folder: [2]"),
    ),
    (
        "SelfUnregModules",
        "Unregistering modules",
        Some("File: [1], Folder: [2]"),
    ),
    ("SetODBCFolders", "Initializing ODBC directories", None),
    ("StartServices", "Starting services", Some("Service: [1]")),
    ("StopServices", "Stopping services", Some("Service: [1]")),
    (
        "UnpublishComponents",
        "Unpublishing Qualified Components",
        Some("Component ID: [1], Qualifier: [2]"),
    ),
    (
        "UnpublishFeatures",
        "Unpublishing Product Features",
        Some("Feature: [1]"),
    ),
    (
        "UnregisterClassInfo",
        "Unregister Class servers",
        Some("Class Id: [1]"),
    ),
    (
        "UnregisterComPlus",
        "Unregistering COM+ Applications and Components",
        Some("AppId: [1]{{, AppType: [2]}}"),
    ),
    (
        "UnregisterExtensionInfo",
        "Unregistering extension servers",
        Some("Extension: [1]"),
    ),
    ("UnregisterFonts", "Unregistering fonts", Some("Font: [1]")),
    (
        "UnregisterMIMEInfo",
        "Unregistering MIME info",
        Some("MIME Content Type: [1], Extension: [2]"),
    ),
    (
        "UnregisterProgIdInfo",
        "Unregistering program identifiers",
        Some("ProgId: [1]"),
    ),
    (
        "UnregisterTypeLibraries",
        "Unregistering type libraries",
        Some("LibID: [1]"),
    ),
    (
        "WriteEnvironmentStrings",
        "Updating environment strings",
        Some("Name: [1], Value: [2], Action [3]"),
    ),
    (
        "WriteIniValues",
        "Writing INI files values",
        Some("File: [1],  Section: [2],  Key: [3], Value: [4]"),
    ),
    (
        "WriteRegistryValues",
        "Writing system registry values",
        Some("Key: [1], Name: [2], Value: [3]"),
    ),
    ("Advertise", "Advertising application", None),
    (
        "GenerateScript",
        "Generating script operations for action:",
        Some("[1]"),
    ),
    (
        "InstallSFPCatalogFile",
        "Installing system catalog",
        Some("File: [1],  Dependencies: [2]"),
    ),
    (
        "MsiPublishAssemblies",
        "Publishing assembly information",
        Some("Application Context:[1], Assembly Name:[2]"),
    ),
    (
        "MsiUnpublishAssemblies",
        "Unpublishing assembly information",
        Some("Application Context:[1], Assembly Name:[2]"),
    ),
    ("Rollback", "Rolling back action:", Some("[1]")),
    (
        "RollbackCleanup",
        "Removing backup files",
        Some("File: [1]"),
    ),
    (
        "UnmoveFiles",
        "Removing moved files",
        Some("File: [1], Directory: [9]"),
    ),
    ("UnpublishProduct", "Unpublishing product information", None),
];

const UI_TEXT: &[(&str, Option<&str>)] = &[
    ("AbsentPath", None),
    ("bytes", Some("bytes")),
    ("GB", Some("GB")),
    ("KB", Some("KB")),
    ("MB", Some("MB")),
    ("MenuAbsent", Some("Entire feature will be unavailable")),
    (
        "MenuAdvertise",
        Some("Feature will be installed when required"),
    ),
    (
        "MenuAllCD",
        Some("Entire feature will be installed to run from CD"),
    ),
    (
        "MenuAllLocal",
        Some("Entire feature will be installed on local hard drive"),
    ),
    (
        "MenuAllNetwork",
        Some("Entire feature will be installed to run from network"),
    ),
    ("MenuCD", Some("Will be installed to run from CD")),
    ("MenuLocal", Some("Will be installed on local hard drive")),
    ("MenuNetwork", Some("Will be installed to run from network")),
    (
        "ScriptInProgress",
        Some("Gathering required information..."),
    ),
    (
        "SelAbsentAbsent",
        Some("This feature will remain uninstalled"),
    ),
    (
        "SelAbsentAdvertise",
        Some("This feature will be set to be installed when required"),
    ),
    (
        "SelAbsentCD",
        Some("This feature will be installed to run from CD"),
    ),
    (
        "SelAbsentLocal",
        Some("This feature will be installed on the local hard drive"),
    ),
    (
        "SelAbsentNetwork",
        Some("This feature will be installed to run from the network"),
    ),
    (
        "SelAdvertiseAbsent",
        Some("This feature will become unavailable"),
    ),
    (
        "SelAdvertiseAdvertise",
        Some("Will be installed when required"),
    ),
    (
        "SelAdvertiseCD",
        Some("This feature will be available to run from CD"),
    ),
    (
        "SelAdvertiseLocal",
        Some("This feature will be installed on your local hard drive"),
    ),
    (
        "SelAdvertiseNetwork",
        Some("This feature will be available to run from the network"),
    ),
    (
        "SelCDAbsent",
        Some("This feature will be uninstalled completely, you won't be able to run it from CD"),
    ),
    (
        "SelCDAdvertise",
        Some(
            "This feature will change from run from CD state to set to be installed when required",
        ),
    ),
    (
        "SelCDCD",
        Some("This feature will remain to be run from CD"),
    ),
    (
        "SelCDLocal",
        Some(
            "This feature will change from run from CD state to be installed on the local hard drive",
        ),
    ),
    (
        "SelChildCostNeg",
        Some("This feature frees up [1] on your hard drive."),
    ),
    (
        "SelChildCostPos",
        Some("This feature requires [1] on your hard drive."),
    ),
    ("SelCostPending", Some("Compiling cost for this feature...")),
    (
        "SelLocalAbsent",
        Some("This feature will be completely removed"),
    ),
    (
        "SelLocalAdvertise",
        Some(
            "This feature will be removed from your local hard drive, but will be set to be installed when required",
        ),
    ),
    (
        "SelLocalCD",
        Some(
            "This feature will be removed from your local hard drive, but will be still available to run from CD",
        ),
    ),
    (
        "SelLocalLocal",
        Some("This feature will remain on you local hard drive"),
    ),
    (
        "SelLocalNetwork",
        Some(
            "This feature will be removed from your local hard drive, but will be still available to run from the network",
        ),
    ),
    (
        "SelNetworkAbsent",
        Some(
            "This feature will be uninstalled completely, you won't be able to run it from the network",
        ),
    ),
    (
        "SelNetworkAdvertise",
        Some(
            "This feature will change from run from network state to set to be installed when required",
        ),
    ),
    (
        "SelNetworkLocal",
        Some(
            "This feature will change from run from network state to be installed on the local hard drive",
        ),
    ),
    (
        "SelNetworkNetwork",
        Some("This feature will remain to be run from the network"),
    ),
    (
        "SelParentCostNegNeg",
        Some(
            "This feature frees up [1] on your hard drive. It has [2] of [3] subfeatures selected. The subfeatures free up [4] on your hard drive.",
        ),
    ),
    (
        "SelParentCostNegPos",
        Some(
            "This feature frees up [1] on your hard drive. It has [2] of [3] subfeatures selected. The subfeatures require [4] on your hard drive.",
        ),
    ),
    (
        "SelParentCostPosNeg",
        Some(
            "This feature requires [1] on your hard drive. It has [2] of [3] subfeatures selected. The subfeatures free up [4] on your hard drive.",
        ),
    ),
    (
        "SelParentCostPosPos",
        Some(
            "This feature requires [1] on your hard drive. It has [2] of [3] subfeatures selected. The subfeatures require [4] on your hard drive.",
        ),
    ),
    (
        "TimeRemaining",
        Some("Time remaining: {[1] minutes }{[2] seconds}"),
    ),
    ("VolumeCostAvailable", Some("Available")),
    ("VolumeCostDifference", Some("Difference")),
    ("VolumeCostRequired", Some("Required")),
    ("VolumeCostSize", Some("Disk Size")),
    ("VolumeCostVolume", Some("Volume")),
];

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let msilib_mod = interp.load_module("msilib")?;
    let os_mod = interp.load_module("os")?;

    let action_text = Value::list(
        ACTION_TEXT
            .iter()
            .map(|&(action, desc, tmpl)| {
                Value::tuple(vec![
                    Value::string(action),
                    Value::string(desc),
                    match tmpl {
                        Some(s) => Value::string(s),
                        None => Value::none(),
                    },
                ])
            })
            .collect(),
    );

    let ui_text = Value::list(
        UI_TEXT
            .iter()
            .map(|&(key, text)| {
                Value::tuple(vec![
                    Value::string(key),
                    match text {
                        Some(s) => Value::string(s),
                        None => Value::none(),
                    },
                ])
            })
            .collect(),
    );

    let mut m = module.borrow_mut();
    m.insert_attr("msilib".to_string(), msilib_mod);
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("dirname".to_string(), Value::string(""));
    m.insert_attr("ActionText".to_string(), action_text);
    m.insert_attr("UIText".to_string(), ui_text);
    m.insert_attr(
        "tables".to_string(),
        Value::list(vec![Value::string("ActionText"), Value::string("UIText")]),
    );
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
    }
}

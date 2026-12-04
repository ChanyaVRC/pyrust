//! `compileall.main()` (`Lib/compileall.py`): the `python -m compileall`
//! command line, built on the native `argparse` and dispatching to the
//! module's own `compile_dir` / `compile_file` / `compile_path`.

use std::path::Path;

use crate::builtin_modules::bz2::support::{call_kw, int_i64, is_exception, method};
use crate::builtin_modules::cli_support::{Parser, field, flag, print, sys_attr, text};
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

/// The `.pyc` invalidation modes `py_compile.PycInvalidationMode` defines,
/// lower-cased with `_` -> `-` and sorted (the `--invalidation-mode` choices).
const INVALIDATION_MODES: [&str; 3] = ["checked-hash", "timestamp", "unchecked-hash"];

fn int_type() -> Value {
    Value::builtin_function("int")
}

fn build_parser(interp: &mut Interpreter) -> Result<Parser> {
    let parser = Parser::new(
        interp,
        &[(
            "description",
            text("Utilities to support installing Python libraries."),
        )],
    )?;
    parser.add(
        interp,
        &["-l"],
        &[
            ("action", text("store_const")),
            ("const", Value::int(0)),
            ("default", Value::none()),
            ("dest", text("maxlevels")),
            ("help", text("don't recurse into subdirectories")),
        ],
    )?;
    parser.add(
        interp,
        &["-r"],
        &[
            ("type", int_type()),
            ("dest", text("recursion")),
            (
                "help",
                text(
                    "control the maximum recursion level. if `-l` and `-r` options are \
                     specified, then `-r` takes precedence.",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-f"],
        &[
            ("action", text("store_true")),
            ("dest", text("force")),
            (
                "help",
                text("force rebuild even if timestamps are up to date"),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-q"],
        &[
            ("action", text("count")),
            ("dest", text("quiet")),
            ("default", Value::int(0)),
            (
                "help",
                text("output only error messages; -qq will suppress the error messages as well."),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-b"],
        &[
            ("action", text("store_true")),
            ("dest", text("legacy")),
            (
                "help",
                text("use legacy (pre-PEP3147) compiled file locations"),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-d"],
        &[
            ("metavar", text("DESTDIR")),
            ("dest", text("ddir")),
            ("default", Value::none()),
            (
                "help",
                text(
                    "directory to prepend to file paths for use in compile-time tracebacks \
                     and in runtime tracebacks in cases where the source file is unavailable",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-s"],
        &[
            ("metavar", text("STRIPDIR")),
            ("dest", text("stripdir")),
            ("default", Value::none()),
            (
                "help",
                text(
                    "part of path to left-strip from path to source file - for example \
                     buildroot. `-d` and `-s` options cannot be specified together.",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-p"],
        &[
            ("metavar", text("PREPENDDIR")),
            ("dest", text("prependdir")),
            ("default", Value::none()),
            (
                "help",
                text(
                    "path to add as prefix to path to source file - for example / to make it \
                     absolute when some part is removed by `-s` option. `-d` and `-p` \
                     options cannot be specified together.",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-x"],
        &[
            ("metavar", text("REGEXP")),
            ("dest", text("rx")),
            ("default", Value::none()),
            (
                "help",
                text(
                    "skip files matching the regular expression; the regexp is searched for \
                     in the full path of each file considered for compilation",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-i"],
        &[
            ("metavar", text("FILE")),
            ("dest", text("flist")),
            (
                "help",
                text(
                    "add all the files and directories listed in FILE to the list considered \
                     for compilation; if \"-\", names are read from stdin",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["compile_dest"],
        &[
            ("metavar", text("FILE|DIR")),
            ("nargs", text("*")),
            (
                "help",
                text(
                    "zero or more file and directory names to compile; if no arguments \
                     given, defaults to the equivalent of -l sys.path",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-j", "--workers"],
        &[
            ("default", Value::int(1)),
            ("type", int_type()),
            ("help", text("Run compileall concurrently")),
        ],
    )?;
    let choices = INVALIDATION_MODES.into_iter().map(Value::string).collect();
    parser.add(
        interp,
        &["--invalidation-mode"],
        &[
            ("choices", Value::list(choices)),
            (
                "help",
                text(
                    "set .pyc invalidation mode; defaults to \"checked-hash\" if the \
                     SOURCE_DATE_EPOCH environment variable is set, and \"timestamp\" \
                     otherwise.",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-o"],
        &[
            ("action", text("append")),
            ("type", int_type()),
            ("dest", text("opt_levels")),
            (
                "help",
                text(
                    "Optimization levels to run compilation with. Default is -1 which uses \
                     the optimization level of the Python interpreter itself (see -O).",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-e"],
        &[
            ("metavar", text("DIR")),
            ("dest", text("limit_sl_dest")),
            ("help", text("Ignore symlinks pointing outsite of the DIR")),
        ],
    )?;
    parser.add(
        interp,
        &["--hardlink-dupes"],
        &[
            ("action", text("store_true")),
            ("dest", text("hardlink_dupes")),
            ("help", text("Hardlink duplicated pyc files")),
        ],
    )?;
    Ok(parser)
}

fn is_none(interp: &mut Interpreter, namespace: &Value, name: &str) -> Result<bool> {
    Ok(field(interp, namespace, name)?.is_none())
}

pub(super) fn main(interp: &mut Interpreter) -> Result<Value> {
    let parser = build_parser(interp)?;
    let args = parser.parse(interp, None)?;
    let compile_dest = field(interp, &args, "compile_dest")?;
    let mut compile_dests = interp.collect_iterable(&compile_dest)?;

    let mut rx = field(interp, &args, "rx")?;
    if flag(interp, &args, "rx")? {
        let re = interp.load_module("re")?;
        rx = method(interp, &re, "compile", &[rx])?;
    }

    let mut limit_sl_dest = field(interp, &args, "limit_sl_dest")?;
    if limit_sl_dest.as_str() == Some("") {
        limit_sl_dest = Value::none();
    }

    let recursion = field(interp, &args, "recursion")?;
    let maxlevels = if recursion.is_none() {
        field(interp, &args, "maxlevels")?
    } else {
        recursion
    };

    let opt_levels = if is_none(interp, &args, "opt_levels")? {
        Value::list(vec![Value::int(-1)])
    } else {
        field(interp, &args, "opt_levels")?
    };
    let hardlink_dupes = field(interp, &args, "hardlink_dupes")?;
    let level_count = interp.collect_iterable(&opt_levels)?.len();
    if level_count == 1 && interp.truthy_value(&hardlink_dupes)? {
        parser.error(
            interp,
            "Hardlinking of duplicated bytecode makes sense only for more than one \
             optimization level.",
        )?;
    }

    let ddir = field(interp, &args, "ddir")?;
    let stripdir = field(interp, &args, "stripdir")?;
    let prependdir = field(interp, &args, "prependdir")?;
    if !ddir.is_none() && (!stripdir.is_none() || !prependdir.is_none()) {
        parser.error(interp, "-d cannot be used in combination with -s or -p")?;
    }

    let quiet = field(interp, &args, "quiet")?;
    let quiet_level = int_i64(&quiet).unwrap_or(0);

    // if flist is provided then load it
    if flag(interp, &args, "flist")? {
        let flist = field(interp, &args, "flist")?;
        match read_file_list(interp, &flist) {
            Ok(lines) => compile_dests.extend(lines),
            Err(err) if is_exception(interp, &err, "OSError") => {
                if quiet_level < 2 {
                    let name = interp.render_value_as_str(&flist)?;
                    print(
                        interp,
                        &[Value::string(format!("Error reading file list {name}"))],
                    )?;
                }
                return Ok(Value::bool_(false));
            }
            Err(err) => return Err(err),
        }
    }

    let invalidation_mode = if flag(interp, &args, "invalidation_mode")? {
        let name = field(interp, &args, "invalidation_mode")?;
        let member = name
            .as_str()
            .unwrap_or_default()
            .replace('-', "_")
            .to_uppercase();
        let py_compile = interp.load_module("py_compile")?;
        let modes = interp.get_attr(&py_compile, "PycInvalidationMode")?;
        interp.get_attr(&modes, &member)?
    } else {
        Value::none()
    };

    let compileall = interp.load_module("compileall")?;
    let compile_file = interp.get_attr(&compileall, "compile_file")?;
    let compile_dir = interp.get_attr(&compileall, "compile_dir")?;
    let compile_path = interp.get_attr(&compileall, "compile_path")?;
    let force = field(interp, &args, "force")?;
    let legacy = field(interp, &args, "legacy")?;
    let workers = field(interp, &args, "workers")?;

    let outcome = (|| -> Result<bool> {
        if compile_dests.is_empty() {
            let result = call_kw(
                interp,
                compile_path,
                &[],
                &[
                    ("legacy", legacy.clone()),
                    ("force", force.clone()),
                    ("quiet", quiet.clone()),
                    ("invalidation_mode", invalidation_mode.clone()),
                ],
            )?;
            return interp.truthy_value(&result);
        }
        let mut success = true;
        for dest in compile_dests {
            let is_file = dest.as_str().is_some_and(|path| Path::new(path).is_file());
            let ok = if is_file {
                let result = call_kw(
                    interp,
                    compile_file.clone(),
                    &[
                        dest,
                        ddir.clone(),
                        force.clone(),
                        rx.clone(),
                        quiet.clone(),
                        legacy.clone(),
                    ],
                    &[
                        ("invalidation_mode", invalidation_mode.clone()),
                        ("stripdir", stripdir.clone()),
                        ("prependdir", prependdir.clone()),
                        ("optimize", opt_levels.clone()),
                        ("limit_sl_dest", limit_sl_dest.clone()),
                        ("hardlink_dupes", hardlink_dupes.clone()),
                    ],
                )?;
                interp.truthy_value(&result)?
            } else {
                let result = call_kw(
                    interp,
                    compile_dir.clone(),
                    &[
                        dest,
                        maxlevels.clone(),
                        ddir.clone(),
                        force.clone(),
                        rx.clone(),
                        quiet.clone(),
                        legacy.clone(),
                    ],
                    &[
                        ("workers", workers.clone()),
                        ("invalidation_mode", invalidation_mode.clone()),
                        ("stripdir", stripdir.clone()),
                        ("prependdir", prependdir.clone()),
                        ("optimize", opt_levels.clone()),
                        ("limit_sl_dest", limit_sl_dest.clone()),
                        ("hardlink_dupes", hardlink_dupes.clone()),
                    ],
                )?;
                interp.truthy_value(&result)?
            };
            if !ok {
                success = false;
            }
        }
        Ok(success)
    })();
    match outcome {
        Ok(success) => Ok(Value::bool_(success)),
        Err(err) if is_exception(interp, &err, "KeyboardInterrupt") => {
            if quiet_level < 2 {
                print(interp, &[Value::string("\n[interrupted]")])?;
            }
            Ok(Value::bool_(false))
        }
        Err(err) => Err(err),
    }
}

/// `[line.strip() for line in open(flist, encoding="utf-8")]`, or the lines
/// of `sys.stdin` when `flist` is `-`.
fn read_file_list(interp: &mut Interpreter, flist: &Value) -> Result<Vec<Value>> {
    let lines = if flist.as_str() == Some("-") {
        let stdin = sys_attr(interp, "stdin")?;
        method(interp, &stdin, "readlines", &[])?
    } else {
        let file = call_kw(
            interp,
            Value::builtin_function("open"),
            std::slice::from_ref(flist),
            &[("encoding", text("utf-8"))],
        )?;
        let lines = method(interp, &file, "readlines", &[]);
        let closed = method(interp, &file, "close", &[]);
        let lines = lines?;
        closed?;
        lines
    };
    Ok(interp
        .collect_iterable(&lines)?
        .into_iter()
        .map(|line| Value::string(line.as_str().unwrap_or_default().trim()))
        .collect())
}

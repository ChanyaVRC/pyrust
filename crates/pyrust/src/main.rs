mod ast;
mod builtin_modules;
mod builtin_registry;
mod bytecode;
mod compiler;
mod error;
mod interpreter;
mod lexer;
mod mir;
mod optimizer;
mod parser;
mod stdlib_doc;
mod token;
mod value;

use std::io::{BufRead, IsTerminal, Read, Write};

use error::{PyError, Result};
use interpreter::{Interpreter, RuntimeConfig, lex_parse_to_exc};
use lexer::Lexer;
use parser::Parser;
use rustyline::DefaultEditor;
use rustyline::error::ReadlineError;

const PYRUST_VERSION_SHORT: &str = "Python 3.12.3 (PyRust 0.2)";

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Repl,
    PrintVersion { verbose: bool },
    PrintHelp,
    PrintHelpEnv,
    PrintHelpXOptions,
    PrintHelpAll,
    EmitMir { path: String },
    RunFile { path: String, args: Vec<String> },
    RunCommand { command: String, args: Vec<String> },
    RunModule { module: String, args: Vec<String> },
    RunStdin { args: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpMode {
    Main,
    Env,
    XOptions,
    All,
}

#[derive(Debug)]
struct ParsedCli {
    action: CliAction,
    config: RuntimeConfig,
}

#[derive(Debug, PartialEq, Eq)]
struct CliUsageError {
    message: String,
    exit_code: i32,
}

enum CliRunError {
    Runtime(PyError),
    Exit { message: String, exit_code: i32 },
}

impl From<PyError> for CliRunError {
    fn from(err: PyError) -> Self {
        Self::Runtime(err)
    }
}

impl CliUsageError {
    fn usage_line(prog: &str) -> String {
        format!(
            "usage: {prog} [option] ... [-c cmd | -m mod | file | -] [arg] ...\n\
             Try `python -h' for more information."
        )
    }

    fn missing_arg(flag: &str, prog: &str) -> Self {
        Self {
            message: format!(
                "Argument expected for the {flag} option\n{}",
                Self::usage_line(prog)
            ),
            exit_code: 2,
        }
    }

    fn unknown_option(opt: &str, prog: &str) -> Self {
        let header = if opt.starts_with("--") {
            format!("unknown option {opt}")
        } else {
            format!("Unknown option: {opt}")
        };
        Self {
            message: format!("{header}\n{}", Self::usage_line(prog)),
            exit_code: 2,
        }
    }

    fn fatal(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            exit_code: 1,
        }
    }
}

fn format_version(verbose: bool) -> String {
    if verbose {
        format!(
            "{PYRUST_VERSION_SHORT} [{}/{}]",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    } else {
        PYRUST_VERSION_SHORT.to_string()
    }
}

fn format_help(prog: &str) -> String {
    format!(
        "usage: {prog} [option] ... [-c cmd | -m mod | file | -] [arg] ...\n\
Options (and corresponding environment variables):\n\
-b     : issue warnings about converting bytes/bytearray to str and comparing\n\
         bytes/bytearray with str or bytes with int. (-bb: issue errors)\n\
-B     : don't write .pyc files on import; also PYTHONDONTWRITEBYTECODE=x\n\
-c cmd : program passed in as string (terminates option list)\n\
-d     : turn on parser debugging output; also PYTHONDEBUG=x\n\
-E     : ignore PYTHON* environment variables (such as PYTHONPATH)\n\
-h     : print this help message and exit (also -? or --help)\n\
-i     : inspect interactively after running script; also PYTHONINSPECT=x\n\
-I     : isolate Python from the user's environment (implies -E, -P and -s)\n\
-m mod : run library module as a script (terminates option list)\n\
-O     : remove assert and __debug__-dependent statements; also PYTHONOPTIMIZE=x\n\
-OO    : do -O changes and also discard docstrings\n\
-P     : don't prepend a potentially unsafe path to sys.path; also PYTHONSAFEPATH\n\
-q     : don't print version and copyright messages on interactive startup\n\
-s     : don't add user site directory to sys.path; also PYTHONNOUSERSITE=x\n\
-S     : don't imply 'import site' on initialization\n\
-u     : force the stdout and stderr streams to be unbuffered; also PYTHONUNBUFFERED=x\n\
-v     : verbose (trace import statements); also PYTHONVERBOSE=x\n\
-V     : print the Python version number and exit (also --version)\n\
         when given twice, print more information about the build\n\
-W arg : warning control; arg is action:message:category:module:lineno\n\
         also PYTHONWARNINGS=arg\n\
-x     : skip first line of source, allowing use of non-Unix forms of #!cmd\n\
-X opt : set implementation-specific option\n\
--check-hash-based-pycs always|default|never:\n\
         control how Python invalidates hash-based .pyc files\n\
--help-env: print help about Python environment variables and exit\n\
--help-xoptions: print help about implementation-specific -X options and exit\n\
--help-all: print complete help information and exit\n\
--emit mir : compile a file to SSA MIR and print it\n\
--     : terminate option list\n\
\n\
Arguments:\n\
file   : program read from script file\n\
-      : program read from stdin (default; interactive mode if a tty)\n\
arg ...: arguments passed to program in sys.argv[1:]"
    )
}

fn format_help_env() -> String {
    let sep = if cfg!(windows) { ";" } else { ":" };
    format!(
        "Environment variables that change behavior:\n\
PYTHONSTARTUP   : file executed on interactive startup (no default)\n\
PYTHONPATH      : '{sep}'-separated list of directories prefixed to the\n\
                  default module search path.  The result is sys.path.\n\
PYTHONHOME      : alternate <prefix> directory (or <prefix>{sep}<exec_prefix>).\n\
PYTHONPLATLIBDIR: override sys.platlibdir\n\
PYTHONIOENCODING: encoding[:errors] used for stdin/stdout/stderr\n\
PYTHONHASHSEED  : if set to 'random', a random value seeds str/bytes hashes;\n\
                  set to 0 to disable hash randomization.\n\
PYTHONUSERBASE  : alternate user base directory for site.getuserbase()\n\
PYTHONBREAKPOINT: if set to 0, disables the default debugger.\n\
\n\
These variables have equivalent command-line options (see --help for details):\n\
PYTHONDEBUG     : enable parser debug mode (-d)\n\
PYTHONDEVMODE   : enable Python Development Mode (-X dev)\n\
PYTHONDONTWRITEBYTECODE: don't write .pyc files (-B)\n\
PYTHONFAULTHANDLER: dump the Python traceback on fatal errors (-X faulthandler)\n\
PYTHONINSPECT   : inspect interactively after running script (-i)\n\
PYTHONINTMAXSTRDIGITS: limit the size of int<->str conversions;\n\
                  0 disables the limit (-X int_max_str_digits=N)\n\
PYTHONNODEBUGRANGES: don't include extra location information in code objects\n\
                  (-X no_debug_ranges)\n\
PYTHONNOUSERSITE: disable user site directory (-s)\n\
PYTHONOPTIMIZE  : enable level 1 optimizations (-O)\n\
PYTHONPERFSUPPORT: support the Linux \"perf\" profiler (-X perf)\n\
PYTHONPROFILEIMPORTTIME: show how long each import takes (-X importtime)\n\
PYTHONPYCACHEPREFIX: root directory for bytecode cache (pyc) files\n\
                  (-X pycache_prefix)\n\
PYTHONSAFEPATH  : don't prepend a potentially unsafe path to sys.path (-P)\n\
PYTHONTRACEMALLOC: trace Python memory allocations (-X tracemalloc[=N])\n\
PYTHONUNBUFFERED: disable stdout/stderr buffering (-u)\n\
PYTHONUTF8      : control the UTF-8 mode (-X utf8)\n\
PYTHONVERBOSE   : trace import statements (-v)\n\
PYTHONWARNDEFAULTENCODING: enable opt-in EncodingWarning (-X warn_default_encoding)\n\
PYTHONWARNINGS  : warning control (-W)"
    )
}

fn format_help_xoptions() -> &'static str {
    "The following implementation-specific options are available:\n\
-X dev : enable Python Development Mode; also PYTHONDEVMODE\n\
-X faulthandler: dump the Python traceback on fatal errors\n\
-X frozen_modules=[on|off]: whether to use frozen modules\n\
-X importtime: show how long each import takes\n\
-X int_max_str_digits=N: limit the size of int<->str conversions;\n\
         0 disables the limit; also PYTHONINTMAXSTRDIGITS\n\
-X no_debug_ranges: don't include extra location information in code objects\n\
-X perf: support the Linux \"perf\" profiler; also PYTHONPERFSUPPORT=1\n\
-X pycache_prefix=PATH: write .pyc files to a parallel tree instead of to the\n\
         code tree; also PYTHONPYCACHEPREFIX\n\
-X showrefcount: output total reference count on exit\n\
-X tracemalloc[=N]: trace Python memory allocations\n\
-X utf8[=0|1]: enable (1) or disable (0) UTF-8 mode; also PYTHONUTF8\n\
-X warn_default_encoding: enable opt-in EncodingWarning for 'encoding=None';\n\
         also PYTHONWARNDEFAULTENCODING"
}

/// `config_init_stdio_encoding`'s reading of `PYTHONIOENCODING=encoding[:errors]`:
/// the value splits at its first `:`, an empty part is unset, and an encoding
/// without an error handler selects `strict`.
fn parse_pythonioencoding(raw: &str) -> (Option<String>, Option<String>) {
    let (encoding, errors) = match raw.split_once(':') {
        Some((encoding, errors)) => (encoding, (!errors.is_empty()).then_some(errors)),
        None => (raw, None),
    };
    if encoding.is_empty() {
        return (None, errors.map(str::to_string));
    }
    (
        Some(encoding.to_string()),
        Some(errors.unwrap_or("strict").to_string()),
    )
}

fn parse_env_count(raw: &str) -> i64 {
    if raw.is_empty() {
        return 0;
    }
    match raw.trim().parse::<u32>() {
        Ok(n) => i64::from(n),
        Err(_) => 1,
    }
}

fn validate_int_max_str_digits(
    raw: &str,
    source_label: &str,
) -> std::result::Result<i64, CliUsageError> {
    let min = pyrust_core::INT_MAX_STR_DIGITS_MIN as i64;
    match raw.trim().parse::<i64>() {
        Ok(n) if n == 0 || n >= min => Ok(n),
        _ => Err(CliUsageError::fatal(format!(
            "Fatal Python error: init_sys_config: {source_label}: invalid limit; \
             must be >= {min} or 0 for unlimited."
        ))),
    }
}

fn validate_tracemalloc_nframe(
    raw: &str,
    source_label: &str,
) -> std::result::Result<u32, CliUsageError> {
    match raw.parse::<i64>() {
        Ok(n) if (0..=i32::MAX as i64).contains(&n) => Ok(n as u32),
        _ => Err(CliUsageError::fatal(format!(
            "Fatal Python error: config_init_tracemalloc: {source_label}: invalid number of frames"
        ))),
    }
}

/// C `strtoul(text, &end, 10)` as CPython's `config_init_hash_seed` applies it
/// to `PYTHONHASHSEED`: leading whitespace, an optional sign (a negative value
/// wraps modulo `ULONG_MAX + 1`), then digits to the end of the string.
/// Returns the seed when it lies in `0..=4294967295`.
///
/// `unsigned long` is 32 bits wide on Windows and 64 bits elsewhere, which is
/// why CPython accepts `PYTHONHASHSEED=-1` (as 4294967295) only on Windows.
fn parse_hash_seed(text: &str) -> Option<u32> {
    const ULONG_BITS: u32 = if cfg!(windows) { 32 } else { 64 };
    let ulong_max: u128 = (1u128 << ULONG_BITS) - 1;
    let rest = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let (negative, digits) = match rest.as_bytes().first() {
        Some(b'-') => (true, &rest[1..]),
        Some(b'+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut magnitude: u128 = 0;
    for b in digits.bytes() {
        magnitude = magnitude
            .checked_mul(10)?
            .checked_add(u128::from(b - b'0'))?;
        if magnitude > ulong_max {
            // `ERANGE`: strtoul reports `ULONG_MAX`, which CPython rejects.
            return None;
        }
    }
    let value = if negative {
        (ulong_max + 1 - magnitude) & ulong_max
    } else {
        magnitude
    };
    u32::try_from(value).ok()
}

/// Install the process SipHash secret `_Py_HashRandomization_Init` would pick:
/// the all-zero secret for `PYTHONHASHSEED=0`, the deterministic `lcg_urandom`
/// stream for any other explicit seed, and fresh OS entropy otherwise.
fn init_hash_secret(config: &RuntimeConfig) {
    let (k0, k1) = match config.hash_seed {
        Some(seed) => pyrust_core::hash_secret_from_seed(seed),
        None => {
            let mut bytes = [0u8; 16];
            if getrandom::getrandom(&mut bytes).is_err() {
                eprintln!(
                    "Fatal Python error: _PyRandom_Init: failed to get random numbers \
                     to initialize Python\nPython runtime state: preinitialized\n"
                );
                std::process::exit(1);
            }
            let (lo, hi) = bytes.split_at(8);
            (
                u64::from_le_bytes(lo.try_into().expect("8-byte half")),
                u64::from_le_bytes(hi.try_into().expect("8-byte half")),
            )
        }
    };
    pyrust_core::set_hash_secret(k0, k1);
}

fn parse_cli_args_with_env<F>(
    args: &[String],
    get_env: F,
) -> std::result::Result<ParsedCli, CliUsageError>
where
    F: Fn(&str) -> Option<String>,
{
    let prog = args.first().map(String::as_str).unwrap_or("pyrust");
    let mut config = RuntimeConfig {
        orig_argv: args.to_vec(),
        ..RuntimeConfig::default()
    };
    let mut version_count: usize = 0;
    let mut help_mode: Option<HelpMode> = None;
    let mut cli_warnoptions: Vec<String> = Vec::new();
    let mut cli_hash_randomization = false;
    let mut action: Option<CliAction> = None;
    let mut i = 1;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            action = Some(match args.get(i + 1) {
                None => CliAction::Repl,
                Some(next) if next == "-" => CliAction::RunStdin {
                    args: args[i + 2..].to_vec(),
                },
                Some(path) => CliAction::RunFile {
                    path: path.clone(),
                    args: args[i + 2..].to_vec(),
                },
            });
            break;
        }
        if arg == "-" {
            action = Some(CliAction::RunStdin {
                args: args[i + 1..].to_vec(),
            });
            break;
        }
        if arg == "--version" {
            version_count += 1;
            i += 1;
            continue;
        }
        if arg == "--help" {
            help_mode = Some(HelpMode::Main);
            break;
        }
        if arg == "--help-env" {
            help_mode = Some(HelpMode::Env);
            break;
        }
        if arg == "--help-xoptions" {
            help_mode = Some(HelpMode::XOptions);
            break;
        }
        if arg == "--help-all" {
            help_mode = Some(HelpMode::All);
            break;
        }
        if arg == "--check-hash-based-pycs" {
            let Some(val) = args.get(i + 1) else {
                return Err(CliUsageError {
                    message: format!(
                        "Argument expected for the --check-hash-based-pycs options\n{}",
                        CliUsageError::usage_line(prog)
                    ),
                    exit_code: 2,
                });
            };
            if !matches!(val.as_str(), "default" | "always" | "never") {
                return Err(CliUsageError {
                    message: format!(
                        "--check-hash-based-pycs must be one of 'default', 'always', or 'never'\n{}",
                        CliUsageError::usage_line(prog)
                    ),
                    exit_code: 2,
                });
            }
            config.check_hash_based_pycs = val.clone();
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--check-hash-based-pycs=") {
            if !matches!(val, "default" | "always" | "never") {
                return Err(CliUsageError {
                    message: format!(
                        "unknown option --check-hash-based-pycs={val}\n{}",
                        CliUsageError::usage_line(prog)
                    ),
                    exit_code: 2,
                });
            }
            config.check_hash_based_pycs = val.to_string();
            i += 1;
            continue;
        }
        if arg == "--emit" {
            action = Some(match args.get(i + 1).map(String::as_str) {
                Some("mir") => match args.get(i + 2) {
                    Some(path) => CliAction::EmitMir { path: path.clone() },
                    None => {
                        return Err(CliUsageError {
                            message: "usage: pyrust --emit mir <file.py>".to_string(),
                            exit_code: 2,
                        });
                    }
                },
                Some(other) => {
                    return Err(CliUsageError {
                        message: format!(
                            "Unknown --emit target: {other}\nusage: pyrust --emit mir <file.py>"
                        ),
                        exit_code: 2,
                    });
                }
                None => return Err(CliUsageError::missing_arg("--emit", prog)),
            });
            break;
        }
        if let Some(target) = arg.strip_prefix("--emit=") {
            if target == "mir" {
                action = Some(match args.get(i + 1) {
                    Some(path) => CliAction::EmitMir { path: path.clone() },
                    None => {
                        return Err(CliUsageError {
                            message: "usage: pyrust --emit=mir <file.py>".to_string(),
                            exit_code: 2,
                        });
                    }
                });
                break;
            }
            return Err(CliUsageError {
                message: format!(
                    "Unknown --emit target: {target}\nusage: pyrust --emit=mir <file.py>"
                ),
                exit_code: 2,
            });
        }
        if arg.starts_with("--") {
            return Err(CliUsageError::unknown_option(arg, prog));
        }
        if arg.starts_with('-') {
            let mut j = 1;
            let bytes = arg.as_bytes();
            let mut consumed_next = false;
            let mut terminated = false;
            while j < bytes.len() {
                match bytes[j] {
                    b'b' => {
                        config.bytes_warning += 1;
                        j += 1;
                    }
                    b'B' => {
                        config.dont_write_bytecode = 1;
                        j += 1;
                    }
                    b'd' => {
                        config.debug += 1;
                        j += 1;
                    }
                    b'E' => {
                        config.ignore_environment = 1;
                        j += 1;
                    }
                    b'h' | b'?' => {
                        help_mode = Some(HelpMode::Main);
                        terminated = true;
                        break;
                    }
                    b'i' => {
                        config.inspect += 1;
                        config.interactive += 1;
                        j += 1;
                    }
                    b'I' => {
                        config.isolated = 1;
                        config.ignore_environment = 1;
                        config.no_user_site = 1;
                        config.safe_path = true;
                        j += 1;
                    }
                    b'J' => {
                        return Err(CliUsageError {
                            message: format!(
                                "-J is reserved for Jython\n{}",
                                CliUsageError::usage_line(prog)
                            ),
                            exit_code: 2,
                        });
                    }
                    b'O' => {
                        config.optimize += 1;
                        j += 1;
                    }
                    b'P' => {
                        config.safe_path = true;
                        j += 1;
                    }
                    b'q' => {
                        config.quiet += 1;
                        j += 1;
                    }
                    b'R' => {
                        cli_hash_randomization = true;
                        config.hash_randomization = 1;
                        j += 1;
                    }
                    b's' => {
                        config.no_user_site = 1;
                        j += 1;
                    }
                    b'S' => {
                        config.no_site = 1;
                        j += 1;
                    }
                    b'u' => {
                        config.unbuffered = true;
                        j += 1;
                    }
                    b'v' => {
                        config.verbose += 1;
                        j += 1;
                    }
                    b'V' => {
                        version_count += 1;
                        j += 1;
                    }
                    b'x' => {
                        config.skip_first_line = true;
                        j += 1;
                    }
                    b'W' => {
                        let opt = if j + 1 < arg.len() {
                            arg[j + 1..].to_string()
                        } else if i + 1 < args.len() {
                            consumed_next = true;
                            args[i + 1].clone()
                        } else {
                            return Err(CliUsageError::missing_arg("-W", prog));
                        };
                        cli_warnoptions.push(opt);
                        break;
                    }
                    b'X' => {
                        let opt = if j + 1 < arg.len() {
                            arg[j + 1..].to_string()
                        } else if i + 1 < args.len() {
                            consumed_next = true;
                            args[i + 1].clone()
                        } else {
                            return Err(CliUsageError::missing_arg("-X", prog));
                        };
                        if let Some((k, v)) = opt.split_once('=') {
                            config.xoptions.push((k.to_string(), Some(v.to_string())));
                        } else {
                            config.xoptions.push((opt, None));
                        }
                        break;
                    }
                    b'c' => {
                        let (command, rest) = if j + 1 < arg.len() {
                            (arg[j + 1..].to_string(), args[i + 1..].to_vec())
                        } else if i + 1 < args.len() {
                            (args[i + 1].clone(), args[i + 2..].to_vec())
                        } else {
                            return Err(CliUsageError::missing_arg("-c", prog));
                        };
                        action = Some(CliAction::RunCommand {
                            command,
                            args: rest,
                        });
                        terminated = true;
                        break;
                    }
                    b'm' => {
                        let (module, rest) = if j + 1 < arg.len() {
                            (arg[j + 1..].to_string(), args[i + 1..].to_vec())
                        } else if i + 1 < args.len() {
                            (args[i + 1].clone(), args[i + 2..].to_vec())
                        } else {
                            return Err(CliUsageError::missing_arg("-m", prog));
                        };
                        action = Some(CliAction::RunModule { module, args: rest });
                        terminated = true;
                        break;
                    }
                    _ => {
                        let ch = arg[j..].chars().next().expect("non-empty option tail");
                        return Err(CliUsageError::unknown_option(&format!("-{ch}"), prog));
                    }
                }
            }
            if terminated {
                break;
            }
            i += if consumed_next { 2 } else { 1 };
            continue;
        }
        action = Some(CliAction::RunFile {
            path: arg.clone(),
            args: args[i + 1..].to_vec(),
        });
        break;
    }

    if let Some(mode) = help_mode {
        let act = match mode {
            HelpMode::Main => CliAction::PrintHelp,
            HelpMode::Env => CliAction::PrintHelpEnv,
            HelpMode::XOptions => CliAction::PrintHelpXOptions,
            HelpMode::All => CliAction::PrintHelpAll,
        };
        return Ok(ParsedCli {
            action: act,
            config,
        });
    }
    if version_count > 0 {
        return Ok(ParsedCli {
            action: CliAction::PrintVersion {
                verbose: version_count >= 2,
            },
            config,
        });
    }

    let mut env_warnoptions: Vec<String> = Vec::new();
    if config.ignore_environment == 0 && config.isolated == 0 {
        if let Some(v) = get_env("PYTHONDEBUG") {
            config.debug = config.debug.max(parse_env_count(&v));
        }
        if let Some(v) = get_env("PYTHONINSPECT")
            && parse_env_count(&v) > 0
            && config.inspect == 0
        {
            config.inspect = 1;
        }
        if let Some(v) = get_env("PYTHONOPTIMIZE") {
            config.optimize = config.optimize.max(parse_env_count(&v));
        }
        if let Some(v) = get_env("PYTHONDONTWRITEBYTECODE")
            && parse_env_count(&v) > 0
        {
            config.dont_write_bytecode = 1;
        }
        if let Some(v) = get_env("PYTHONNOUSERSITE")
            && parse_env_count(&v) > 0
        {
            config.no_user_site = 1;
        }
        if let Some(v) = get_env("PYTHONVERBOSE") {
            config.verbose = config.verbose.max(parse_env_count(&v));
        }
        // `_Py_get_env_flag`: "0" leaves stdio buffered; any other value,
        // including one that is not a number, unbuffers it.
        if let Some(v) = get_env("PYTHONUNBUFFERED")
            && parse_env_count(&v) > 0
        {
            config.unbuffered = true;
        }
        if let Some(v) = get_env("PYTHONIOENCODING")
            && !v.is_empty()
        {
            let (encoding, errors) = parse_pythonioencoding(&v);
            config.stdio_encoding = encoding;
            config.stdio_errors = errors;
        }
        if let Some(v) = get_env("PYTHONLEGACYWINDOWSSTDIO")
            && !v.is_empty()
        {
            config.legacy_windows_stdio = true;
        }
        if let Some(v) = get_env("PYTHONSAFEPATH")
            && !v.is_empty()
        {
            config.safe_path = true;
        }
        if let Some(v) = get_env("PYTHONPERFSUPPORT")
            && v.trim().parse::<i64>().is_ok_and(|n| n != 0)
        {
            config.perf_profiling = true;
        }
        if let Some(v) = get_env("PYTHONFAULTHANDLER")
            && !v.is_empty()
        {
            config.faulthandler = true;
        }
        if let Some(v) = get_env("PYTHONTRACEMALLOC")
            && !v.is_empty()
        {
            config.tracemalloc = validate_tracemalloc_nframe(&v, "PYTHONTRACEMALLOC")?;
        }
        if let Some(v) = get_env("PYTHONPROFILEIMPORTTIME")
            && !v.is_empty()
        {
            config.import_time = true;
        }
        if let Some(v) = get_env("PYTHONNODEBUGRANGES")
            && !v.is_empty()
        {
            config.no_debug_ranges = true;
        }
        if let Some(v) = get_env("PYTHONDEVMODE")
            && !v.is_empty()
        {
            config.dev_mode = true;
        }
        if let Some(v) = get_env("PYTHONWARNDEFAULTENCODING")
            && !v.is_empty()
        {
            config.warn_default_encoding = 1;
        }
        if let Some(v) = get_env("PYTHONUTF8")
            && !v.is_empty()
        {
            match v.as_str() {
                "1" => config.utf8_mode = 1,
                "0" => config.utf8_mode = 0,
                _ => {
                    return Err(CliUsageError::fatal(
                        "Fatal Python error: config_init_utf8_mode: invalid PYTHONUTF8 environment variable value",
                    ));
                }
            }
        }
        if let Some(v) = get_env("PYTHONINTMAXSTRDIGITS")
            && !v.is_empty()
        {
            config.int_max_str_digits = validate_int_max_str_digits(&v, "PYTHONINTMAXSTRDIGITS")?;
        }
        if let Some(v) = get_env("PYTHONPYCACHEPREFIX")
            && !v.is_empty()
        {
            config.pycache_prefix = Some(v);
        }
        if let Some(v) = get_env("PYTHONPLATLIBDIR")
            && !v.is_empty()
        {
            config.platlibdir = Some(v);
        }
        if let Some(v) = get_env("PYTHONPATH")
            && !v.is_empty()
        {
            let sep = if cfg!(windows) { ';' } else { ':' };
            for part in v.split(sep) {
                config.python_path.push(part.to_string());
            }
        }
        if let Some(v) = get_env("PYTHONHOME")
            && !v.is_empty()
        {
            let sep = if cfg!(windows) { ';' } else { ':' };
            if let Some((prefix, exec_prefix)) = v.split_once(sep) {
                config.prefix_override = Some(prefix.to_string());
                config.exec_prefix_override = Some(exec_prefix.to_string());
            } else {
                config.prefix_override = Some(v);
            }
        }
        if !cli_hash_randomization
            && let Some(v) = get_env("PYTHONHASHSEED")
            && !v.is_empty()
            && v != "random"
        {
            // `-R` makes CPython skip `PYTHONHASHSEED` altogether (it never
            // parses the variable), so a malformed value only fails here.
            let Some(seed) = parse_hash_seed(&v) else {
                return Err(CliUsageError::fatal(
                    "Fatal Python error: config_init_hash_seed: PYTHONHASHSEED must be \
                     \"random\" or an integer in range [0; 4294967295]\n\
                     Python runtime state: preinitialized\n",
                ));
            };
            config.hash_seed = Some(seed);
        }
        if let Some(v) = get_env("PYTHONWARNINGS")
            && !v.is_empty()
        {
            for part in v.split(',') {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    env_warnoptions.push(trimmed.to_string());
                }
            }
        }
    }

    // Apply CLI `-X` options (CLI overrides corresponding `PYTHON*` env vars).
    for (key, val) in &config.xoptions {
        match key.as_str() {
            "dev" => {
                config.dev_mode = true;
            }
            "utf8" => match val.as_deref() {
                None | Some("1") => config.utf8_mode = 1,
                Some("0") => config.utf8_mode = 0,
                Some(_) => {
                    return Err(CliUsageError::fatal(
                        "Fatal Python error: config_init_utf8_mode: invalid -X utf8 option value",
                    ));
                }
            },
            "warn_default_encoding" => {
                config.warn_default_encoding = 1;
            }
            "int_max_str_digits" => match val.as_deref() {
                Some(raw) => {
                    config.int_max_str_digits =
                        validate_int_max_str_digits(raw, "-X int_max_str_digits")?;
                }
                None => {
                    return Err(CliUsageError::fatal(
                        "Fatal Python error: init_sys_config: -X int_max_str_digits: invalid limit; \
                         must be >= 640 or 0 for unlimited.",
                    ));
                }
            },
            "pycache_prefix" => {
                config.pycache_prefix = val.as_ref().filter(|s| !s.is_empty()).cloned();
            }
            "perf" => {
                config.perf_profiling = true;
            }
            "faulthandler" => {
                config.faulthandler = true;
            }
            "tracemalloc" => match val.as_deref() {
                None => config.tracemalloc = 1,
                Some("") => config.tracemalloc = 0,
                Some(raw) => {
                    config.tracemalloc = validate_tracemalloc_nframe(raw, "-X tracemalloc=NFRAME")?;
                }
            },
            "importtime" => {
                config.import_time = true;
            }
            "no_debug_ranges" => {
                config.no_debug_ranges = true;
            }
            _ => {}
        }
    }

    // CPython: `sys.flags.hash_randomization` is 0 only for an explicit
    // `PYTHONHASHSEED=0`; `-R`, `-E` / `-I` and `random` leave it at 1.
    config.hash_randomization = i64::from(config.hash_seed != Some(0));

    if config.dev_mode {
        // Dev mode implies `-X faulthandler` (`config_read_complex_options`).
        config.faulthandler = true;
        config.warnoptions.push("default".to_string());
    }
    config.warnoptions.extend(env_warnoptions);
    config.warnoptions.extend(cli_warnoptions);
    // `-b` / `-bb` append the highest-precedence `BytesWarning` filter
    // (`config_init_warnoptions`), so `sys.warnoptions` carries it last.
    match config.bytes_warning {
        0 => {}
        1 => config.warnoptions.push("default::BytesWarning".to_string()),
        _ => config.warnoptions.push("error::BytesWarning".to_string()),
    }

    // `sys.flags.interactive` is the `-i` count only; a terminal REPL leaves it 0.
    Ok(ParsedCli {
        action: action.unwrap_or(CliAction::Repl),
        config,
    })
}

fn parse_cli_args(args: &[String]) -> std::result::Result<ParsedCli, CliUsageError> {
    let mut parsed = parse_cli_args_with_env(args, |key| std::env::var(key).ok())?;
    // PEP 405 virtual environment startup detection: when `PYTHONHOME` is not
    // explicitly overriding prefixes, check the executable's directory and its
    // parent directory for `pyvenv.cfg`.
    if parsed.config.prefix_override.is_none()
        && let Some(venv_info) =
            builtin_modules::sys::detect_pyvenv_startup(args.first().map(String::as_str))
    {
        parsed.config.venv_prefix = Some(venv_info.prefix);
        parsed.config.venv_base_prefix = Some(venv_info.base_prefix);
        parsed.config.venv_executable = Some(venv_info.executable);
        parsed.config.venv_base_executable = Some(venv_info.base_executable);
        parsed.config.venv_home = venv_info.home;
        parsed.config.venv_include_system_site_packages =
            Some(venv_info.include_system_site_packages);
    }
    Ok(parsed)
}

fn parse_source(src: &str) -> Result<Vec<ast::Stmt>> {
    let tokens = Lexer::new(src)?.into_tokens();
    let mut parser = Parser::new(tokens);
    parser.parse_program()
}

// Interpreter-thread stack, sized so deep Python recursion (up to the default
// `RecursionError` limit of 1000 calls) never overflows the OS default (1 MB on
// Windows) with comfortable margin for an elevated `sys.setrecursionlimit()`.
//
// The release VM frame for the worst recursion shape (a `try`/`except` body
// driven through the native memoized-call path) is ~52 KB, so 1000-deep
// recursion peaks at ~56 MB; 128 MB gives ~2.3× headroom and supports an
// elevated limit up to ~2000 in the worst case (far more for ordinary
// recursion).  Halving the reservation from the previous 256 MB cuts the
// worst-case committed memory and virtual footprint under deep recursion in two,
// with zero effect on normal programs (the stack is committed lazily, so a
// non-recursing script still resides in ~5 MB).
//
// Debug builds reserve 512 MB: recursive Python dunder dispatch traverses
// enough unoptimised VM and slot frames to exhaust 256 MB before the
// `CallDepthGuard` reaches the default limit of 1000.  Doubling the reservation
// lets the semantic guard fire with headroom for CI's debug parity suite.  The
// stack is committed lazily, so normal non-recursing resident memory stays low.
#[cfg(debug_assertions)]
const INTERPRETER_STACK_SIZE: usize = 512 * 1024 * 1024;
#[cfg(not(debug_assertions))]
const INTERPRETER_STACK_SIZE: usize = 128 * 1024 * 1024;

fn run_on_interpreter_thread<F>(f: F) -> Result<()>
where
    F: FnOnce() -> Result<()> + Send + 'static,
{
    // Marshal errors as strings so the Result crosses the thread boundary
    // (Value contains Rc which is not Send).
    //
    // `PyError::Runtime` is used by `script.rs` to carry a pre-formatted
    // traceback string (the "Traceback (most recent call last): …" header
    // plus the error line).  Extract the inner message directly instead of
    // going through `Display` (which would prepend "Runtime error: ").
    let err_str: Option<String> = std::thread::Builder::new()
        .stack_size(INTERPRETER_STACK_SIZE)
        .spawn(move || {
            f().err().map(|e| match e.into_kind() {
                crate::error::PyErrorKind::Runtime(msg) => msg,
                other => other.to_string(),
            })
        })
        .expect("failed to spawn interpreter thread")
        .join()
        .expect("interpreter thread panicked");

    if let Some(msg) = err_str {
        return Err(PyError::runtime(msg));
    }
    Ok(())
}

/// Set when a `KeyboardInterrupt` reached the top level (CPython's
/// `_Py_UnhandledKeyboardInterrupt`).
pub(crate) static UNHANDLED_KEYBOARD_INTERRUPT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Decode script / stdin / module source bytes (UTF-8 BOM, PEP 263 cookie).
/// The runtime reaches the builtins implementation only through this crate-root
/// seam (see `ownership_tests`).
pub(crate) fn decode_source_file_bytes(
    interp: &mut Interpreter,
    raw: &[u8],
    filename: Option<&str>,
) -> Result<String> {
    builtin_modules::builtins::decode_source_bytes(interp, raw, filename)
}

/// Exit after an uncaught exception.  CPython's `exit_sigint`: an unhandled
/// `KeyboardInterrupt` ends with `STATUS_CONTROL_C_EXIT` on Windows and kills
/// the process with `SIGINT` elsewhere (shell status 130); anything else is 1.
fn exit_after_uncaught_error() -> ! {
    if UNHANDLED_KEYBOARD_INTERRUPT.load(std::sync::atomic::Ordering::Relaxed) {
        #[cfg(windows)]
        std::process::exit(0xC000_013A_u32 as i32);
        #[cfg(unix)]
        {
            // SAFETY: restoring the default disposition and raising SIGINT on
            // ourselves are async-signal-safe libc calls with valid arguments.
            unsafe {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                libc::raise(libc::SIGINT);
            }
            std::process::exit(128 + libc::SIGINT);
        }
    }
    std::process::exit(1)
}

fn finish_cli_interpreter(
    interp: &mut Interpreter,
    result: Result<()>,
    inspect: bool,
) -> Result<()> {
    if inspect {
        if let Err(err) = result {
            crate::error::print_escaped_error(&err);
            let _ = std::io::Write::flush(&mut std::io::stderr());
        }
        // CPython's `pymain_repl` clears `config->inspect` first, so a
        // `SystemExit` raised in the loop ends the process again.
        interp.enter_interactive_stdin();
        run_interactive_loop(interp)?;
        interp.run_atexit_callbacks();
        interp.run_exit_finalizers();
        pyrust_builtins::file::flush_open_files_at_exit();
        return Ok(());
    }
    if let Err(err) = result {
        // CPython prints the traceback before it runs exit callbacks and
        // finalizers, so do the same whenever either could produce output.
        if interp.features().atexit_len() != 0
            || pyrust_core::finalizers_armed()
            || pyrust_core::live_finalizable_instances() != 0
        {
            crate::error::print_escaped_error(&err);
            let _ = std::io::Write::flush(&mut std::io::stderr());
            interp.run_atexit_callbacks();
            interp.run_exit_finalizers();
            pyrust_builtins::file::flush_open_files_at_exit();
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let _ = std::io::Write::flush(&mut std::io::stderr());
            exit_after_uncaught_error();
        }
        pyrust_builtins::file::flush_open_files_at_exit();
        return Err(err);
    }
    interp.run_exit_finalizers();
    pyrust_builtins::file::flush_open_files_at_exit();
    Ok(())
}

fn strip_first_line(src: &str) -> String {
    match src.find('\n') {
        Some(idx) => src[idx..].to_string(),
        None => String::new(),
    }
}

fn is_importer_script_target(path: &str) -> bool {
    let p = std::path::Path::new(path);
    if p.is_dir() {
        return true;
    }
    if p.is_file()
        && let Ok(bytes) = std::fs::read(p)
    {
        return builtin_modules::zipimport::parse_zip_toc(&bytes).is_ok();
    }
    false
}

/// Resolve `path` to an absolute path matching CPython 3.12's `_Py_abspath`
/// in `Python/fileutils.c` (used by `Modules/main.c` `pymain_open_file`):
/// - On Windows, mirrors `GetFullPathNameW` (lexically normalizes `.` / `..`,
///   converts `/` to `\`, and preserves an explicit trailing separator).
/// - On POSIX, joins `cwd` and `path` verbatim without collapsing `.` / `..`.
#[cfg(windows)]
pub(crate) fn abspath_for_cli_error(path: &str) -> String {
    let trailing_sep = path.ends_with('/') || path.ends_with('\\');
    let raw = if std::path::Path::new(path).is_absolute() {
        std::path::PathBuf::from(path)
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(path)
    };
    let mut normalized = std::path::PathBuf::new();
    for comp in raw.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut out = normalized.to_string_lossy().into_owned();
    if trailing_sep && !out.ends_with(std::path::MAIN_SEPARATOR) {
        out.push(std::path::MAIN_SEPARATOR);
    }
    out
}

#[cfg(not(windows))]
pub(crate) fn abspath_for_cli_error(path: &str) -> String {
    if path.starts_with('/') {
        return path.to_string();
    }
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| ".".to_string());
    if cwd.ends_with('/') {
        format!("{cwd}{path}")
    } else {
        format!("{cwd}/{path}")
    }
}

/// Format a CPython 3.12 script-open failure:
/// `<prog>: can't open file '<abspath>': [Errno <errno>] <strerror>`.
fn format_script_open_error(prog: &str, path: &str, err: &std::io::Error) -> String {
    let abs_path = abspath_for_cli_error(path);
    let repr_path = crate::value::Value::string(&abs_path).repr_raw();
    let py_err = PyError::from_crt_io_error(err, None);
    let (errno, strerror) = match py_err.kind() {
        pyrust_core::PyErrorKind::OsError {
            errno, strerror, ..
        } => (*errno, strerror.as_str()),
        _ => (0, "Unknown error"),
    };
    format!("{prog}: can't open file {repr_path}: [Errno {errno}] {strerror}")
}

fn run_file(
    path: &str,
    script_args: &[String],
    prog: &str,
    config: RuntimeConfig,
) -> std::result::Result<(), CliRunError> {
    if is_importer_script_target(path) {
        let path_owned = path.to_string();
        let script_args = script_args.to_vec();
        let inspect = inspect_after_run(&config);
        return run_on_interpreter_thread(move || {
            let mut interp = Interpreter::with_importer_path_and_args(&path_owned, &script_args);
            interp.set_runtime_config(config);
            interp.set_defer_system_exit(inspect);
            interp.initialize_cli_startup()?;
            let res = interp.run_importer_as_main();
            finish_cli_interpreter(&mut interp, res, inspect)
        })
        .map_err(CliRunError::from);
    }
    let mut file = std::fs::File::open(path).map_err(|e| CliRunError::Exit {
        message: format_script_open_error(prog, path, &e),
        exit_code: 2,
    })?;
    let mut raw_src = Vec::new();
    file.read_to_end(&mut raw_src)
        .map_err(|e| PyError::runtime(format!("failed to read '{path}': {e}")))?;
    let skip_first_line = config.skip_first_line;
    let path_owned = path.to_string();
    let script_args = script_args.to_vec();
    let inspect = inspect_after_run(&config);

    run_on_interpreter_thread(move || {
        let mut interp = Interpreter::with_script_path_and_args(&path_owned, &script_args);
        interp.set_runtime_config(config);
        interp.set_defer_system_exit(inspect);
        interp.initialize_cli_startup()?;
        // Tracebacks and `__file__` use the absolute path, `sys.argv[0]` the typed one.
        let filename = abspath_for_cli_error(&path_owned);
        let res = match decode_source_file_bytes(&mut interp, &raw_src, Some(&filename)) {
            Ok(decoded) => {
                let src = if skip_first_line {
                    strip_first_line(&decoded)
                } else {
                    decoded
                };
                match interp.parse_source_to_stmts_with_warnings(&src, &filename) {
                    Ok((program, linenos)) => {
                        interp.exec_program_with_linenos(&program, &linenos, &src, false)
                    }
                    Err(err) => Err(interp.format_top_level_error(err, &filename, &src)),
                }
            }
            Err(err) => Err(err),
        };
        finish_cli_interpreter(&mut interp, res, inspect)
    })
    .map_err(CliRunError::from)
}

fn run_command(command: &str, script_args: &[String], config: RuntimeConfig) -> Result<()> {
    let src = command.to_string();
    let script_args = script_args.to_vec();
    let inspect = inspect_after_run(&config);

    run_on_interpreter_thread(move || {
        let mut interp = Interpreter::with_command_args(&script_args);
        interp.set_runtime_config(config);
        interp.set_defer_system_exit(inspect);
        interp.initialize_cli_startup()?;
        let res = match interp.parse_source_to_stmts_with_warnings(&src, "<string>") {
            Ok((program, linenos)) => {
                interp.exec_program_with_linenos(&program, &linenos, &src, false)
            }
            Err(err) => Err(interp.format_top_level_error(err, "<string>", &src)),
        };
        finish_cli_interpreter(&mut interp, res, inspect)
    })
}

/// CPython's `stdin_is_interactive`: stdin is a terminal, or `-i` was given.
fn stdin_is_interactive(config: &RuntimeConfig) -> bool {
    config.interactive > 0 || std::io::stdin().is_terminal()
}

/// Whether the interactive loop follows a script, `-c` command or module:
/// `-i` / `PYTHONINSPECT` is set *and* stdin is interactive
/// (`pymain_repl`), so `PYTHONINSPECT=1` with a piped stdin is a no-op.
fn inspect_after_run(config: &RuntimeConfig) -> bool {
    config.inspect > 0 && stdin_is_interactive(config)
}

/// No script, `-c` or `-m`: the program comes from stdin, either `-` or
/// nothing at all.  An interactive stdin (a terminal, or `-i`) gets the
/// banner, `PYTHONSTARTUP` and the `>>> ` loop; any other stdin is run as a
/// plain script (`PyRun_SimpleFile`): no banner, no prompts and no
/// expression echo.
fn run_stdin(explicit_dash: bool, script_args: &[String], config: RuntimeConfig) -> Result<()> {
    if stdin_is_interactive(&config) {
        return run_interactive_stdin(explicit_dash, script_args, config);
    }
    let mut raw_src = Vec::new();
    std::io::stdin()
        .read_to_end(&mut raw_src)
        .map_err(|e| PyError::runtime(format!("failed to read stdin: {e}")))?;
    let script_args = script_args.to_vec();

    run_on_interpreter_thread(move || {
        let mut interp = if explicit_dash {
            Interpreter::with_stdin_args(&script_args)
        } else {
            Interpreter::with_stdin_session("", &script_args, true)
        };
        interp.set_runtime_config(config);
        interp.initialize_cli_startup()?;
        let res = match decode_source_file_bytes(&mut interp, &raw_src, Some("<stdin>")) {
            Ok(src) => match interp.parse_source_to_stmts_with_warnings(&src, "<stdin>") {
                Ok((program, linenos)) => {
                    // CPython cannot re-read `<stdin>`, so tracebacks echo no source.
                    interp.exec_program_with_linenos(&program, &linenos, "", false)
                }
                Err(err) => Err(interp.format_top_level_error(err, "<stdin>", "")),
            },
            Err(err) => Err(err),
        };
        finish_cli_interpreter(&mut interp, res, false)
    })
}

fn run_module(
    module: &str,
    script_args: &[String],
    prog: &str,
    config: RuntimeConfig,
) -> Result<()> {
    let module_owned = module.to_string();
    let script_args = script_args.to_vec();
    let prog_owned = prog.to_string();
    let inspect = inspect_after_run(&config);

    run_on_interpreter_thread(move || {
        let mut interp = Interpreter::with_module_args(&script_args);
        interp.set_runtime_config(config);
        interp.set_defer_system_exit(inspect);
        interp.initialize_cli_startup()?;
        let res = interp.run_module_as_main(&module_owned, &prog_owned);
        finish_cli_interpreter(&mut interp, res, inspect)
    })
}

/// Statements whose block can still grow (`else:`, `except:`, a longer body),
/// so the interactive loop waits for an empty line before running them.
fn is_compound_stmt(stmt: &ast::Stmt) -> bool {
    matches!(
        stmt,
        ast::Stmt::Def { .. }
            | ast::Stmt::Class { .. }
            | ast::Stmt::If { .. }
            | ast::Stmt::While { .. }
            | ast::Stmt::For { .. }
            | ast::Stmt::Try { .. }
            | ast::Stmt::With { .. }
            | ast::Stmt::Match { .. }
    )
}

fn is_incomplete(err: &PyError) -> bool {
    // "found Eof" — input cut off mid-expression
    // "expected an indented block" — block header (e.g. "for x:") with no body yet;
    //   the trailing \n produces an extra Newline token instead of Eof
    // "... was never closed" / "unterminated triple-quoted ..." / a trailing
    //   backslash — a bracket, string or line continuation still open at EOF
    err.syntax_message().is_some_and(|msg| {
        msg.contains("found Eof")
            || msg.starts_with("expected an indented block")
            || msg == "expected 'except' or 'finally' block"
            || msg.contains(" was never closed")
            || msg.starts_with("unterminated triple-quoted")
            || msg.starts_with("unexpected EOF while parsing")
    })
}

fn normalize_repl_error(error: PyError) -> PyError {
    lex_parse_to_exc(error)
}

/// One read from the interactive input.
enum ReadLine {
    /// A line without its terminator.  `terminated` is `false` for a final
    /// line that stdin ended without a newline.
    Line {
        text: String,
        terminated: bool,
    },
    Eof,
}

/// Where the interactive loop reads its lines from.
enum LineSource {
    /// A terminal: line editing and history through rustyline.
    Terminal(Box<DefaultEditor>),
    /// A pipe or file (`-i` with redirected stdin): plain lines, with the
    /// prompt written to stderr as CPython's `PyOS_StdioReadline` does.
    Pipe,
}

impl LineSource {
    fn open() -> Result<Self> {
        if std::io::stdin().is_terminal() {
            DefaultEditor::new()
                .map(|editor| LineSource::Terminal(Box::new(editor)))
                .map_err(|e| PyError::runtime(e.to_string()))
        } else {
            Ok(LineSource::Pipe)
        }
    }

    fn read_line(&mut self, prompt: &str, interp: &mut Interpreter) -> ReadLine {
        match self {
            LineSource::Terminal(editor) => match editor.readline(prompt) {
                Ok(text) => ReadLine::Line {
                    text,
                    terminated: true,
                },
                Err(ReadlineError::Eof) | Err(ReadlineError::Interrupted) => ReadLine::Eof,
                Err(e) => {
                    eprintln!("{e}");
                    ReadLine::Eof
                }
            },
            LineSource::Pipe => {
                write_stderr_raw(prompt);
                let mut raw = Vec::new();
                match std::io::stdin().lock().read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => ReadLine::Eof,
                    Ok(_) => {
                        let terminated = raw.last() == Some(&b'\n');
                        if terminated {
                            raw.pop();
                            if raw.last() == Some(&b'\r') {
                                raw.pop();
                            }
                        }
                        let text = decode_interactive_pipe_line(interp, &raw);
                        ReadLine::Line { text, terminated }
                    }
                }
            }
        }
    }

    fn remember(&mut self, line: &str) {
        if let LineSource::Terminal(editor) = self {
            // Add each line to history individually (not the whole buffer) so
            // recalled lines are displayed one at a time with proper
            // indentation.
            editor.add_history_entry(line).ok();
            #[cfg(unix)]
            builtin_modules::readline::record_repl_history(line);
        }
    }
}

/// Decode a piped interactive stdin line using `sys.stdin.encoding` and
/// `sys.stdin.errors` (matching CPython 3.12's interactive tokenizer).
fn decode_interactive_pipe_line(interp: &mut Interpreter, raw: &[u8]) -> String {
    if raw.is_ascii() {
        // SAFETY: pure ASCII is valid UTF-8.
        return unsafe { String::from_utf8_unchecked(raw.to_vec()) };
    }
    let (encoding, errors) = interp
        .loaded_std_stream("stdin")
        .and_then(|stdin| {
            let enc = interp
                .get_attr(&stdin, "encoding")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))?;
            let err = interp
                .get_attr(&stdin, "errors")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "surrogateescape".to_string());
            Some((enc, err))
        })
        .unwrap_or_else(|| ("utf-8".to_string(), "surrogateescape".to_string()));
    if encoding.eq_ignore_ascii_case("utf-8") || encoding.eq_ignore_ascii_case("utf8") {
        return String::from_utf8_lossy(raw).into_owned();
    }
    if let Ok(decoded) = interp.decode_bytes_via_codecs(raw, &encoding, &errors)
        && let Some(text) = decoded.as_str()
    {
        return text.to_string();
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// Write `text` to the process stderr exactly as given and flush: the prompt
/// and banner bypass `sys.stderr`, like CPython's C-level `fprintf(stderr)`.
fn write_stderr_raw(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

/// The line end CPython's `sys.stderr` text layer produces (`\r\n` on Windows).
fn stderr_newline() -> &'static str {
    if cfg!(windows) { "\r\n" } else { "\n" }
}

/// Render `sys.<name>` the way `PyOS_Readline` does for a prompt: `str()` of
/// the object, or `default` when it is unset or cannot be rendered.
fn sys_text(interp: &mut Interpreter, name: &str, default: &str) -> String {
    let Ok(sys) = interp.load_module("sys") else {
        return default.to_string();
    };
    match interp.get_attr(&sys, name) {
        Ok(value) => interp
            .render_value_as_str(&value)
            .unwrap_or_else(|_| default.to_string()),
        Err(_) => default.to_string(),
    }
}

/// `PyRun_InteractiveLoopFlags` binds `sys.ps1` / `sys.ps2` only when the
/// program has not already set them (for example `PYTHONSTARTUP`).
fn ensure_prompts(interp: &mut Interpreter) -> Result<()> {
    let sys = interp.load_module("sys")?;
    for (name, default) in [("ps1", ">>> "), ("ps2", "... ")] {
        if interp.get_attr(&sys, name).is_err() {
            interp.assign_attr(sys.clone(), name, crate::value::Value::string(default))?;
        }
    }
    Ok(())
}

/// `flush_io()` after each interactive statement: push `sys.stdout` /
/// `sys.stderr` out so output and prompts interleave in order.
fn flush_python_streams(interp: &mut Interpreter) {
    let _ = std::io::stdout().flush();
    let Ok(sys) = interp.load_module("sys") else {
        return;
    };
    for name in ["stdout", "stderr"] {
        if let Ok(stream) = interp.get_attr(&sys, name)
            && !stream.is_none()
            && let Ok(flush) = interp.get_attr(&stream, "flush")
        {
            let _ = interp.call_function_expanded(flush, &[]);
        }
    }
}

/// Execute one complete interactive entry: parse, run with the display hook
/// and report any error.  Returns `false` when the source did not parse
/// because it is incomplete (only reachable for EOF-terminated input).
fn run_interactive_source(interp: &mut Interpreter, src: &str) {
    match interp.parse_source_to_stmts_with_warnings(src, "<stdin>") {
        Ok((program, linenos)) => {
            // CPython cannot re-read `<stdin>`, so tracebacks echo no source.
            if let Err(e) = interp.exec_program_with_linenos(&program, &linenos, "", true) {
                crate::error::print_escaped_error(&e);
            }
        }
        Err(e) => {
            let err = interp.format_top_level_error(e, "<stdin>", "");
            crate::error::print_escaped_error(&err);
        }
    }
    flush_python_streams(interp);
}

fn run_interactive_loop(interp: &mut Interpreter) -> Result<()> {
    ensure_prompts(interp)?;
    let mut source = LineSource::open()?;
    let mut buf = String::new();

    loop {
        flush_python_streams(interp);
        let prompt = if buf.is_empty() {
            sys_text(interp, "ps1", ">>> ")
        } else {
            sys_text(interp, "ps2", "... ")
        };
        let (line, terminated) = match source.read_line(&prompt, interp) {
            ReadLine::Line { text, terminated } => (text, terminated),
            ReadLine::Eof => {
                // EOF ends the input with a newline on stderr; a block still
                // being typed is then run as if it were complete.
                write_stderr_raw(stderr_newline());
                if buf.is_empty() {
                    break;
                }
                let src = std::mem::take(&mut buf);
                run_interactive_source(interp, &src);
                continue;
            }
        };

        let trimmed = line.trim();

        // Empty line while in a block flushes the buffer
        if !buf.is_empty() && trimmed.is_empty() {
            let src = std::mem::take(&mut buf);
            run_interactive_source(interp, &src);
            continue;
        }

        if trimmed.is_empty() {
            continue;
        }

        source.remember(&line);

        buf.push_str(&line);
        buf.push('\n');

        // Lines ending with ':' always need a body — skip parse attempt.  A
        // last line that stdin ended without a newline always asks for more
        // input; the EOF that follows then runs it.
        if trimmed.ends_with(':') || !terminated {
            continue;
        }

        // Try to parse and execute; stay in continuation if incomplete
        match parse_source(&buf) {
            Ok(program) if program.last().is_some_and(is_compound_stmt) => {
                // A compound statement ends only at an empty line (it may
                // still grow an `else:` / `except:` clause).
            }
            Ok(_) => {
                let src = std::mem::take(&mut buf);
                run_interactive_source(interp, &src);
            }
            Err(e) if is_incomplete(&e) => {
                // Need more input — keep buf and show the ps2 prompt next iteration
            }
            Err(_) => {
                let src = std::mem::take(&mut buf);
                run_interactive_source(interp, &src);
            }
        }
    }
    Ok(())
}

/// The interactive banner `pymain_header` prints to stderr.
fn print_interactive_banner(interp: &mut Interpreter, config: &RuntimeConfig) {
    let version = sys_text(interp, "version", "3.12.3");
    let platform = sys_text(interp, "platform", std::env::consts::OS);
    let mut banner = format!("Python {version} on {platform}\n");
    if config.no_site == 0 {
        banner.push_str(
            "Type \"help\", \"copyright\", \"credits\" or \"license\" for more information.\n",
        );
    }
    write_stderr_raw(&banner);
}

/// `pymain_run_startup`: run the `PYTHONSTARTUP` file in `__main__` before the
/// first prompt.  `-E` and `-I` ignore the variable; an unreadable file is
/// reported and the loop starts anyway.
fn run_pythonstartup(interp: &mut Interpreter, config: &RuntimeConfig) {
    if config.ignore_environment > 0 {
        return;
    }
    let Some(path) = std::env::var("PYTHONSTARTUP")
        .ok()
        .filter(|path| !path.is_empty())
    else {
        return;
    };
    let src = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            let (name, errno, message) = match e.kind() {
                std::io::ErrorKind::NotFound => (
                    "FileNotFoundError",
                    2,
                    "No such file or directory".to_string(),
                ),
                std::io::ErrorKind::PermissionDenied => {
                    ("PermissionError", 13, "Permission denied".to_string())
                }
                _ => (
                    "OSError",
                    e.raw_os_error().unwrap_or(0),
                    e.to_string()
                        .split(" (os error")
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                ),
            };
            crate::error::eprint_line("Could not open PYTHONSTARTUP");
            crate::error::eprint_line(&format!(
                "{name}: [Errno {errno}] {message}: {}",
                crate::value::Value::string(&path).repr_raw()
            ));
            return;
        }
    };
    if let Err(e) = interp.run_startup_file(&path, &src) {
        crate::error::print_escaped_error(&normalize_repl_error(e));
    }
    flush_python_streams(interp);
}

/// An interactive stdin with no script (`pyrust` on a terminal, `pyrust -i`,
/// `pyrust -`): banner, `PYTHONSTARTUP`, then the `>>> ` loop.
fn run_interactive_stdin(
    explicit_dash: bool,
    script_args: &[String],
    config: RuntimeConfig,
) -> Result<()> {
    let script_args = script_args.to_vec();

    run_on_interpreter_thread(move || {
        let mut interp = Interpreter::with_stdin_session(
            if explicit_dash { "-" } else { "" },
            &script_args,
            false,
        );
        interp.set_runtime_config(config.clone());
        interp.initialize_cli_startup()?;
        if config.quiet == 0 {
            print_interactive_banner(&mut interp, &config);
        }
        run_pythonstartup(&mut interp, &config);
        run_interactive_loop(&mut interp)?;
        interp.run_atexit_callbacks();
        interp.run_exit_finalizers();
        pyrust_builtins::file::flush_open_files_at_exit();
        Ok(())
    })
}

fn emit_mir_file(path: &str) -> Result<()> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| PyError::runtime(format!("failed to read '{path}': {e}")))?;
    let rendered = mir::compile_source_to_mir_with_filename(&src, path)?;
    print!("{rendered}");
    Ok(())
}

fn main() {
    // `args_os`: `std::env::args()` panics on a non-UTF-8 argument.
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let prog = args.first().map(String::as_str).unwrap_or("pyrust");
    let parsed = match parse_cli_args(&args) {
        Ok(parsed) => parsed,
        Err(usage_err) => {
            eprintln!("{}", usage_err.message);
            std::process::exit(usage_err.exit_code);
        }
    };
    init_hash_secret(&parsed.config);

    let result = match parsed.action {
        CliAction::PrintVersion { verbose } => {
            println!("{}", format_version(verbose));
            Ok(())
        }
        CliAction::PrintHelp => {
            println!("{}", format_help(prog));
            Ok(())
        }
        CliAction::PrintHelpEnv => {
            println!("{}", format_help_env());
            Ok(())
        }
        CliAction::PrintHelpXOptions => {
            println!("{}", format_help_xoptions());
            Ok(())
        }
        CliAction::PrintHelpAll => {
            println!(
                "{}\n\n{}\n\n{}",
                format_help(prog),
                format_help_env(),
                format_help_xoptions()
            );
            Ok(())
        }
        CliAction::EmitMir { path } => emit_mir_file(&path).map_err(CliRunError::from),
        CliAction::RunFile { path, args } => run_file(&path, &args, prog, parsed.config),
        CliAction::RunCommand { command, args } => {
            run_command(&command, &args, parsed.config).map_err(CliRunError::from)
        }
        CliAction::RunModule { module, args } => {
            run_module(&module, &args, prog, parsed.config).map_err(CliRunError::from)
        }
        CliAction::RunStdin { args } => {
            run_stdin(true, &args, parsed.config).map_err(CliRunError::from)
        }
        CliAction::Repl => run_stdin(false, &[], parsed.config).map_err(CliRunError::from),
    };

    if let Err(e) = result {
        match e {
            CliRunError::Exit { message, exit_code } => {
                crate::error::eprint_line(&message);
                std::process::exit(exit_code);
            }
            CliRunError::Runtime(err) => {
                // PyError::Runtime already carries a fully-formatted message (e.g.
                // "SyntaxError: …" from the interpreter); print it raw so that we
                // don't prepend an extra "Runtime error: " prefix via Display.
                crate::error::print_escaped_error(&err);
                exit_after_uncaught_error();
            }
        }
    }
    builtin_registry::report_stats_if_requested();
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── is_compound_stmt ─────────────────────────────────────────────────────

    fn last_stmt_is_compound(src: &str) -> bool {
        parse_source(src)
            .unwrap()
            .last()
            .is_some_and(is_compound_stmt)
    }

    #[test]
    fn simple_statements_are_not_compound() {
        assert!(!last_stmt_is_compound("x = 1\n"));
        assert!(!last_stmt_is_compound("x = (1,\n 2)\n"));
        assert!(!last_stmt_is_compound("import os\n"));
    }

    #[test]
    fn block_statements_are_compound() {
        assert!(last_stmt_is_compound("for i in range(3):\n    print(i)\n"));
        assert!(last_stmt_is_compound("def f():\n\treturn 1\n"));
        assert!(last_stmt_is_compound("class A:\n    x = 1\n"));
        assert!(last_stmt_is_compound("while 0:\n    pass\n"));
        assert!(last_stmt_is_compound(
            "try:\n    pass\nfinally:\n    pass\n"
        ));
        assert!(last_stmt_is_compound("with a as b:\n    pass\n"));
        assert!(last_stmt_is_compound("if 1: pass\n"));
    }

    #[test]
    fn trailing_simple_statement_ends_the_block() {
        assert!(!last_stmt_is_compound(
            "for i in range(3):\n    print(i)\nresult = 1\n"
        ));
    }
    // ── is_incomplete ────────────────────────────────────────────────────────

    #[test]
    fn eof_parse_error_is_incomplete() {
        assert!(is_incomplete(&PyError::parse(
            "expected X, found Eof".into()
        )));
    }

    #[test]
    fn expected_indent_parse_error_is_incomplete() {
        // produced when a block header line ends with '\n' and the lexer emits
        // an extra Newline token instead of Eof
        assert!(is_incomplete(&PyError::parse(
            "expected an indented block after 'if' statement on line 1".into()
        )));
    }

    #[test]
    fn eof_lex_error_is_incomplete() {
        assert!(is_incomplete(&PyError::lex("found Eof".into())));
    }

    #[test]
    fn unrelated_parse_error_is_not_incomplete() {
        assert!(!is_incomplete(&PyError::parse(
            "unexpected token in expression: Some(Plus)".into()
        )));
    }

    #[test]
    fn unclosed_delimiter_is_incomplete() {
        // CPython keeps prompting with `... ` until the bracket is closed.
        let err = parse_source("x = (1 +\n").unwrap_err();
        assert_eq!(err.to_string(), "Parse error: '(' was never closed");
        assert!(is_incomplete(&err));
        assert!(is_incomplete(&parse_source("x = [1,\n").unwrap_err()));
    }

    #[test]
    fn open_triple_quoted_string_is_incomplete() {
        assert!(is_incomplete(&parse_source("x = '''a\n").unwrap_err()));
    }

    #[test]
    fn trailing_backslash_is_incomplete() {
        assert!(is_incomplete(&parse_source("x = 1 + \\\n").unwrap_err()));
    }

    #[test]
    fn dangling_operator_is_not_incomplete() {
        // CPython reports `invalid syntax` at once instead of prompting.
        assert!(!is_incomplete(&parse_source("x = 1 +\n").unwrap_err()));
    }

    #[test]
    fn runtime_error_is_not_incomplete() {
        assert!(!is_incomplete(&PyError::runtime("name error".into())));
    }

    #[test]
    fn repl_parse_error_is_normalized_for_display() {
        let error = normalize_repl_error(PyError::parse("invalid syntax".into()));
        assert_eq!(error.to_string(), "SyntaxError: invalid syntax");
    }

    #[test]
    fn repl_runtime_error_is_not_reclassified_for_display() {
        let error = normalize_repl_error(PyError::runtime("execution failed".into()));
        assert_eq!(error.to_string(), "Runtime error: execution failed");
    }

    // ── integration: parse_source drives is_incomplete ───────────────────────

    #[test]
    fn block_header_only_is_incomplete() {
        // "for i in range(10):\n" — no body yet
        let err = parse_source("for i in range(10):\n").unwrap_err();
        assert!(is_incomplete(&err));
    }

    #[test]
    fn nested_block_header_is_incomplete() {
        let err = parse_source("for i in range(10):\n    for j in range(20):\n").unwrap_err();
        assert!(is_incomplete(&err));
    }

    #[test]
    fn complete_single_line_is_not_incomplete() {
        assert!(parse_source("x = 1 + 2\n").is_ok());
    }

    #[test]
    fn complete_block_parses_ok_but_waits_for_an_empty_line() {
        // parse succeeds but the block can still grow — REPL waits for an empty line
        assert!(last_stmt_is_compound("for i in range(3):\n    print(i)\n"));
    }

    #[test]
    fn def_with_body_parses_ok_but_waits_for_an_empty_line() {
        assert!(last_stmt_is_compound("def f():\n    return 42\n"));
    }

    // ── parse_cli_args ───────────────────────────────────────────────────────

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn parse_no_env(items: &[&str]) -> std::result::Result<ParsedCli, CliUsageError> {
        parse_cli_args_with_env(&argv(items), |_| None)
    }

    #[test]
    fn cli_no_args_starts_repl() {
        let parsed = parse_no_env(&["pyrust"]).unwrap();
        assert_eq!(parsed.action, CliAction::Repl);
        assert_eq!(parsed.config.interactive, 0);
        assert_eq!(parsed.config.inspect, 0);
        let inspect = parse_no_env(&["pyrust", "-i"]).unwrap();
        assert_eq!(inspect.action, CliAction::Repl);
        assert_eq!(inspect.config.interactive, 1);
        assert_eq!(inspect.config.inspect, 1);
    }

    #[test]
    fn pythoninspect_sets_inspect_but_not_interactive() {
        let parsed = parse_cli_args_with_env(&argv(&["pyrust", "-c", "pass"]), |key| {
            (key == "PYTHONINSPECT").then(|| "1".to_string())
        })
        .unwrap();
        assert_eq!(parsed.config.inspect, 1);
        assert_eq!(parsed.config.interactive, 0);
    }

    #[test]
    fn cli_command_flag_and_attached_form() {
        assert_eq!(
            parse_no_env(&["pyrust", "-c", "print(1)", "-V", "--foo"])
                .unwrap()
                .action,
            CliAction::RunCommand {
                command: "print(1)".into(),
                args: argv(&["-V", "--foo"]),
            }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "-cprint(1)", "arg1"])
                .unwrap()
                .action,
            CliAction::RunCommand {
                command: "print(1)".into(),
                args: argv(&["arg1"]),
            }
        );
    }

    #[test]
    fn cli_module_flag_and_attached_form() {
        assert_eq!(
            parse_no_env(&["pyrust", "-m", "pkg.mod", "--flag", "x"])
                .unwrap()
                .action,
            CliAction::RunModule {
                module: "pkg.mod".into(),
                args: argv(&["--flag", "x"]),
            }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "-mpkg.mod", "x"]).unwrap().action,
            CliAction::RunModule {
                module: "pkg.mod".into(),
                args: argv(&["x"]),
            }
        );
    }

    #[test]
    fn cli_version_flags() {
        assert_eq!(
            parse_no_env(&["pyrust", "-V"]).unwrap().action,
            CliAction::PrintVersion { verbose: false }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "--version"]).unwrap().action,
            CliAction::PrintVersion { verbose: false }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "-VV"]).unwrap().action,
            CliAction::PrintVersion { verbose: true }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "-V", "-V"]).unwrap().action,
            CliAction::PrintVersion { verbose: true }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "-V", "-c", "print(1)"])
                .unwrap()
                .action,
            CliAction::PrintVersion { verbose: false }
        );
    }

    #[test]
    fn cli_double_dash_and_stdin() {
        assert_eq!(
            parse_no_env(&["pyrust", "--", "-weird.py", "--arg"])
                .unwrap()
                .action,
            CliAction::RunFile {
                path: "-weird.py".into(),
                args: argv(&["--arg"]),
            }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "-", "a", "--b"]).unwrap().action,
            CliAction::RunStdin {
                args: argv(&["a", "--b"]),
            }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "--", "-", "a"]).unwrap().action,
            CliAction::RunStdin { args: argv(&["a"]) }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "--"]).unwrap().action,
            CliAction::Repl
        );
    }

    #[test]
    fn cli_script_stops_option_parsing_and_preserves_emit_mir() {
        assert_eq!(
            parse_no_env(&["pyrust", "script.py", "-c", "foo", "-V"])
                .unwrap()
                .action,
            CliAction::RunFile {
                path: "script.py".into(),
                args: argv(&["-c", "foo", "-V"]),
            }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "--emit", "mir", "a.py"])
                .unwrap()
                .action,
            CliAction::EmitMir {
                path: "a.py".into()
            }
        );
        assert_eq!(
            parse_no_env(&["pyrust", "--emit=mir", "a.py"])
                .unwrap()
                .action,
            CliAction::EmitMir {
                path: "a.py".into()
            }
        );
    }

    #[test]
    fn cli_clustered_cpython_flags_and_env_vars() {
        let parsed = parse_no_env(&[
            "pyrust",
            "-OOBuS",
            "-bb",
            "-vv",
            "-P",
            "-q",
            "-d",
            "-x",
            "-Wignore",
            "-W",
            "error::DeprecationWarning",
            "-Xdev",
            "-X",
            "int_max_str_digits=5000",
            "-X",
            "pycache_prefix=/tmp/pyc",
            "-Xutf8=1",
            "--check-hash-based-pycs=always",
            "-c",
            "pass",
        ])
        .unwrap();
        let cfg = &parsed.config;
        assert_eq!(cfg.optimize, 2);
        assert_eq!(cfg.dont_write_bytecode, 1);
        assert!(cfg.unbuffered);
        assert_eq!(cfg.no_site, 1);
        assert_eq!(cfg.bytes_warning, 2);
        assert_eq!(cfg.verbose, 2);
        assert!(cfg.safe_path);
        assert_eq!(cfg.quiet, 1);
        assert_eq!(cfg.debug, 1);
        assert!(cfg.skip_first_line);
        assert!(cfg.dev_mode);
        assert_eq!(cfg.int_max_str_digits, 5000);
        assert_eq!(cfg.pycache_prefix.as_deref(), Some("/tmp/pyc"));
        assert_eq!(cfg.utf8_mode, 1);
        assert_eq!(cfg.check_hash_based_pycs, "always");
        assert_eq!(
            cfg.warnoptions,
            vec![
                "default",
                "ignore",
                "error::DeprecationWarning",
                "error::BytesWarning"
            ]
        );

        // Env vars honored normally, ignored with -E and -I.
        let with_env = parse_cli_args_with_env(&argv(&["pyrust", "-c", "pass"]), |k| match k {
            "PYTHONOPTIMIZE" => Some("2".into()),
            "PYTHONDONTWRITEBYTECODE" => Some("1".into()),
            "PYTHONSAFEPATH" => Some("1".into()),
            "PYTHONWARNINGS" => Some("error,ignore::DeprecationWarning".into()),
            "PYTHONINTMAXSTRDIGITS" => Some("6000".into()),
            "PYTHONHASHSEED" => Some("0".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(with_env.config.optimize, 2);
        assert_eq!(with_env.config.dont_write_bytecode, 1);
        assert!(with_env.config.safe_path);
        assert_eq!(
            with_env.config.warnoptions,
            vec!["error", "ignore::DeprecationWarning"]
        );
        assert_eq!(with_env.config.int_max_str_digits, 6000);
        assert_eq!(with_env.config.hash_randomization, 0);

        let with_e = parse_cli_args_with_env(&argv(&["pyrust", "-E", "-c", "pass"]), |k| match k {
            "PYTHONOPTIMIZE" => Some("2".into()),
            "PYTHONSAFEPATH" => Some("1".into()),
            "PYTHONWARNINGS" => Some("error".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(with_e.config.ignore_environment, 1);
        assert_eq!(with_e.config.optimize, 0);
        assert!(!with_e.config.safe_path);
        assert!(with_e.config.warnoptions.is_empty());

        let with_i = parse_cli_args_with_env(&argv(&["pyrust", "-I", "-c", "pass"]), |k| match k {
            "PYTHONOPTIMIZE" => Some("2".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(with_i.config.isolated, 1);
        assert_eq!(with_i.config.ignore_environment, 1);
        assert_eq!(with_i.config.no_user_site, 1);
        assert!(with_i.config.safe_path);
        assert_eq!(with_i.config.optimize, 0);
    }

    #[test]
    fn cli_help_variants_and_usage_errors() {
        assert_eq!(
            parse_no_env(&["pyrust", "--help-env"]).unwrap().action,
            CliAction::PrintHelpEnv
        );
        assert_eq!(
            parse_no_env(&["pyrust", "--help-xoptions"]).unwrap().action,
            CliAction::PrintHelpXOptions
        );
        assert_eq!(
            parse_no_env(&["pyrust", "--help-all"]).unwrap().action,
            CliAction::PrintHelpAll
        );

        let missing_c = parse_no_env(&["pyrust", "-c"]).unwrap_err();
        assert_eq!(missing_c.exit_code, 2);
        assert!(missing_c.message.contains("-c"));

        let missing_m = parse_no_env(&["pyrust", "-m"]).unwrap_err();
        assert_eq!(missing_m.exit_code, 2);
        assert!(missing_m.message.contains("-m"));

        let missing_w = parse_no_env(&["pyrust", "-W"]).unwrap_err();
        assert_eq!(missing_w.exit_code, 2);
        assert!(missing_w.message.contains("-W"));

        let missing_x = parse_no_env(&["pyrust", "-X"]).unwrap_err();
        assert_eq!(missing_x.exit_code, 2);
        assert!(missing_x.message.contains("-X"));

        let bad_pyc = parse_no_env(&["pyrust", "--check-hash-based-pycs=bogus"]).unwrap_err();
        assert_eq!(bad_pyc.exit_code, 2);

        let unknown_short = parse_no_env(&["pyrust", "-Z"]).unwrap_err();
        assert_eq!(unknown_short.exit_code, 2);
        assert!(unknown_short.message.contains("Unknown option: -Z"));

        let unknown_long = parse_no_env(&["pyrust", "--bogus"]).unwrap_err();
        assert_eq!(unknown_long.exit_code, 2);
        assert!(unknown_long.message.contains("unknown option --bogus"));

        let jython_flag = parse_no_env(&["pyrust", "-J"]).unwrap_err();
        assert_eq!(jython_flag.exit_code, 2);
        assert!(jython_flag.message.contains("-J is reserved for Jython"));

        let bad_pyc_sep =
            parse_no_env(&["pyrust", "--check-hash-based-pycs", "bogus"]).unwrap_err();
        assert_eq!(bad_pyc_sep.exit_code, 2);
        assert!(
            bad_pyc_sep
                .message
                .contains("--check-hash-based-pycs must be one of 'default', 'always', or 'never'")
        );

        let missing_pyc = parse_no_env(&["pyrust", "--check-hash-based-pycs"]).unwrap_err();
        assert_eq!(missing_pyc.exit_code, 2);
        assert!(
            missing_pyc
                .message
                .contains("Argument expected for the --check-hash-based-pycs options")
        );

        assert_eq!(
            parse_no_env(&["pyrust", "-?", "--bogus"]).unwrap().action,
            CliAction::PrintHelp
        );

        let version_then_unknown = parse_no_env(&["pyrust", "-V", "--bogus"]).unwrap_err();
        assert_eq!(version_then_unknown.exit_code, 2);
    }

    #[test]
    fn pythonioencoding_splits_encoding_and_errors_like_cpython() {
        let owned = |pair: (Option<&str>, Option<&str>)| {
            (pair.0.map(str::to_string), pair.1.map(str::to_string))
        };
        let cases = [
            ("latin-1", (Some("latin-1"), Some("strict"))),
            ("latin-1:replace", (Some("latin-1"), Some("replace"))),
            ("latin-1:", (Some("latin-1"), Some("strict"))),
            (":ignore", (None, Some("ignore"))),
            (":", (None, None)),
            ("a:b:c", (Some("a"), Some("b:c"))),
        ];
        for (raw, expected) in cases {
            assert_eq!(parse_pythonioencoding(raw), owned(expected), "{raw}");
        }
    }

    #[test]
    fn perf_profiling_parses_x_option_and_env_var() {
        let with_x = parse_no_env(&["pyrust", "-X", "perf", "-c", "pass"]).unwrap();
        assert!(with_x.config.perf_profiling);

        let with_env = parse_cli_args_with_env(
            &["pyrust".to_string(), "-c".to_string(), "pass".to_string()],
            |k| (k == "PYTHONPERFSUPPORT").then(|| "1".to_string()),
        )
        .unwrap();
        assert!(with_env.config.perf_profiling);

        let with_env_zero = parse_cli_args_with_env(
            &["pyrust".to_string(), "-c".to_string(), "pass".to_string()],
            |k| (k == "PYTHONPERFSUPPORT").then(|| "0".to_string()),
        )
        .unwrap();
        assert!(!with_env_zero.config.perf_profiling);

        let ignored_e = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-E".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONPERFSUPPORT").then(|| "1".to_string()),
        )
        .unwrap();
        assert!(!ignored_e.config.perf_profiling);

        let ignored_i = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-I".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONPERFSUPPORT").then(|| "1".to_string()),
        )
        .unwrap();
        assert!(!ignored_i.config.perf_profiling);
    }

    #[test]
    fn x_flags_env_vars_and_r_flag_parsing() {
        // -R accepted (standalone, combined, and overrides PYTHONHASHSEED=0)
        let r_only = parse_no_env(&["pyrust", "-R", "-c", "pass"]).unwrap();
        assert_eq!(r_only.config.hash_randomization, 1);

        let rb = parse_no_env(&["pyrust", "-Rb", "-c", "pass"]).unwrap();
        assert_eq!(rb.config.hash_randomization, 1);
        assert_eq!(rb.config.bytes_warning, 1);

        let r_vs_env = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-R".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONHASHSEED").then(|| "0".to_string()),
        )
        .unwrap();
        assert_eq!(r_vs_env.config.hash_randomization, 1);

        // -X faulthandler / PYTHONFAULTHANDLER
        let fh_x = parse_no_env(&["pyrust", "-X", "faulthandler", "-c", "pass"]).unwrap();
        assert!(fh_x.config.faulthandler);
        let fh_env = parse_cli_args_with_env(
            &["pyrust".to_string(), "-c".to_string(), "pass".to_string()],
            |k| (k == "PYTHONFAULTHANDLER").then(|| "0".to_string()),
        )
        .unwrap();
        assert!(fh_env.config.faulthandler);
        let fh_empty = parse_cli_args_with_env(
            &["pyrust".to_string(), "-c".to_string(), "pass".to_string()],
            |k| (k == "PYTHONFAULTHANDLER").then(String::new),
        )
        .unwrap();
        assert!(!fh_empty.config.faulthandler);
        let fh_e = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-E".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONFAULTHANDLER").then(|| "1".to_string()),
        )
        .unwrap();
        assert!(!fh_e.config.faulthandler);

        // -X tracemalloc[=N] / PYTHONTRACEMALLOC
        let tm_default = parse_no_env(&["pyrust", "-X", "tracemalloc", "-c", "pass"]).unwrap();
        assert_eq!(tm_default.config.tracemalloc, 1);
        let tm_3 = parse_no_env(&["pyrust", "-X", "tracemalloc=3", "-c", "pass"]).unwrap();
        assert_eq!(tm_3.config.tracemalloc, 3);
        let tm_0 = parse_no_env(&["pyrust", "-X", "tracemalloc=0", "-c", "pass"]).unwrap();
        assert_eq!(tm_0.config.tracemalloc, 0);
        assert_eq!(
            parse_no_env(&["pyrust", "-X", "tracemalloc=-1", "-c", "pass"])
                .unwrap_err()
                .exit_code,
            1
        );
        assert_eq!(
            parse_no_env(&["pyrust", "-X", "tracemalloc=abc", "-c", "pass"])
                .unwrap_err()
                .exit_code,
            1
        );
        let tm_env_override = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-X".to_string(),
                "tracemalloc=0".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONTRACEMALLOC").then(|| "5".to_string()),
        )
        .unwrap();
        assert_eq!(tm_env_override.config.tracemalloc, 0);
        let tm_e_ignores_bad_env = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-E".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONTRACEMALLOC").then(|| "abc".to_string()),
        )
        .unwrap();
        assert_eq!(tm_e_ignores_bad_env.config.tracemalloc, 0);

        // -X importtime / PYTHONPROFILEIMPORTTIME & -X no_debug_ranges / PYTHONNODEBUGRANGES
        let it_x = parse_no_env(&["pyrust", "-X", "importtime", "-c", "pass"]).unwrap();
        assert!(it_x.config.import_time);
        let ndr_x = parse_no_env(&["pyrust", "-X", "no_debug_ranges", "-c", "pass"]).unwrap();
        assert!(ndr_x.config.no_debug_ranges);
        let env_both = parse_cli_args_with_env(
            &["pyrust".to_string(), "-c".to_string(), "pass".to_string()],
            |k| match k {
                "PYTHONPROFILEIMPORTTIME" | "PYTHONNODEBUGRANGES" => Some("1".to_string()),
                _ => None,
            },
        )
        .unwrap();
        assert!(env_both.config.import_time);
        assert!(env_both.config.no_debug_ranges);
        let iso_ignores = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-I".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| match k {
                "PYTHONFAULTHANDLER"
                | "PYTHONTRACEMALLOC"
                | "PYTHONPROFILEIMPORTTIME"
                | "PYTHONNODEBUGRANGES" => Some("1".to_string()),
                _ => None,
            },
        )
        .unwrap();
        assert!(!iso_ignores.config.faulthandler);
        assert_eq!(iso_ignores.config.tracemalloc, 0);
        assert!(!iso_ignores.config.import_time);
        assert!(!iso_ignores.config.no_debug_ranges);
    }

    #[test]
    fn hash_seed_parsing_follows_strtoul() {
        assert_eq!(parse_hash_seed("0"), Some(0));
        assert_eq!(parse_hash_seed("00"), Some(0));
        assert_eq!(parse_hash_seed("-0"), Some(0));
        assert_eq!(parse_hash_seed("123"), Some(123));
        assert_eq!(parse_hash_seed("+7"), Some(7));
        assert_eq!(parse_hash_seed(" \t7"), Some(7));
        assert_eq!(parse_hash_seed("4294967295"), Some(u32::MAX));
        for bad in [
            "",
            " ",
            "+",
            "-",
            "abc",
            "7x",
            "7 ",
            "0x10",
            "1.5",
            "4294967296",
            "99999999999999999999999999999999999999999",
        ] {
            assert_eq!(parse_hash_seed(bad), None, "{bad:?}");
        }
        // `unsigned long` is 32 bits on Windows, so `-1` wraps to 4294967295
        // there and overflows the seed range everywhere else.
        let expected = if cfg!(windows) { Some(u32::MAX) } else { None };
        assert_eq!(parse_hash_seed("-1"), expected);
    }

    #[test]
    fn hash_seed_config_and_randomization_flag() {
        let with = |args: &[&str], seed: Option<&str>| {
            let argv: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
            parse_cli_args_with_env(&argv, |k| {
                (k == "PYTHONHASHSEED")
                    .then(|| seed.map(str::to_string))
                    .flatten()
            })
        };
        let unset = with(&["pyrust", "-c", "pass"], None).unwrap();
        assert_eq!(unset.config.hash_seed, None);
        assert_eq!(unset.config.hash_randomization, 1);
        let random = with(&["pyrust", "-c", "pass"], Some("random")).unwrap();
        assert_eq!(random.config.hash_seed, None);
        assert_eq!(random.config.hash_randomization, 1);
        let zero = with(&["pyrust", "-c", "pass"], Some("0")).unwrap();
        assert_eq!(zero.config.hash_seed, Some(0));
        assert_eq!(zero.config.hash_randomization, 0);
        let fixed = with(&["pyrust", "-c", "pass"], Some("123")).unwrap();
        assert_eq!(fixed.config.hash_seed, Some(123));
        assert_eq!(fixed.config.hash_randomization, 1);
        // `-R`, `-E` and `-I` never read the variable, not even to validate it.
        for flag in ["-R", "-E", "-I"] {
            let parsed = with(&["pyrust", flag, "-c", "pass"], Some("0")).unwrap();
            assert_eq!(parsed.config.hash_seed, None, "{flag}");
            assert_eq!(parsed.config.hash_randomization, 1, "{flag}");
            assert!(with(&["pyrust", flag, "-c", "pass"], Some("abc")).is_ok());
        }
        let err = with(&["pyrust", "-c", "pass"], Some("abc")).err().unwrap();
        assert_eq!(err.exit_code, 1);
        assert!(err.message.starts_with(
            "Fatal Python error: config_init_hash_seed: PYTHONHASHSEED must be \"random\" \
             or an integer in range [0; 4294967295]\nPython runtime state: preinitialized"
        ));
    }

    #[test]
    fn dev_mode_enables_faulthandler_and_bytes_warning_filters_are_last() {
        let dev = parse_no_env(&["pyrust", "-X", "dev", "-c", "pass"]).unwrap();
        assert!(dev.config.dev_mode);
        assert!(dev.config.faulthandler);
        let env_dev = parse_cli_args_with_env(
            &["pyrust".to_string(), "-c".to_string(), "pass".to_string()],
            |k| (k == "PYTHONDEVMODE").then(|| "1".to_string()),
        )
        .unwrap();
        assert!(env_dev.config.faulthandler);
        let ignored = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-E".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONDEVMODE").then(|| "1".to_string()),
        )
        .unwrap();
        assert!(!ignored.config.dev_mode);
        assert!(!ignored.config.faulthandler);
        let plain = parse_no_env(&["pyrust", "-c", "pass"]).unwrap();
        assert!(!plain.config.faulthandler);

        let b = parse_no_env(&["pyrust", "-b", "-c", "pass"]).unwrap();
        assert_eq!(b.config.warnoptions, vec!["default::BytesWarning"]);
        let bb = parse_no_env(&["pyrust", "-bb", "-c", "pass"]).unwrap();
        assert_eq!(bb.config.warnoptions, vec!["error::BytesWarning"]);
        let mixed = parse_cli_args_with_env(
            &[
                "pyrust".to_string(),
                "-b".to_string(),
                "-X".to_string(),
                "dev".to_string(),
                "-W".to_string(),
                "once".to_string(),
                "-c".to_string(),
                "pass".to_string(),
            ],
            |k| (k == "PYTHONWARNINGS").then(|| "ignore".to_string()),
        )
        .unwrap();
        assert_eq!(
            mixed.config.warnoptions,
            vec!["default", "ignore", "once", "default::BytesWarning"]
        );
    }

    #[test]
    fn script_open_error_formats_abspath_and_errno() {
        let err = std::io::Error::from_raw_os_error(2);
        let input = "./sub/../nonexistent_4052.py";
        let msg = format_script_open_error("pyrust", input, &err);
        let expected_abs = if cfg!(windows) {
            abspath_for_cli_error("nonexistent_4052.py")
        } else {
            abspath_for_cli_error(input)
        };
        let expected_repr = crate::value::Value::string(&expected_abs).repr_raw();
        assert_eq!(
            msg,
            format!("pyrust: can't open file {expected_repr}: [Errno 2] No such file or directory")
        );
    }
}

// Source parsing plus module/eval/exec execution lifecycle.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptErrorMode {
    FormatUncaught,
    PropagateImport,
}

/// The location block CPython 3.12's uncaught-exception printer emits for a
/// `SyntaxError` (`print_exception_file_and_line`, #3402):
///
/// ```text
///   File "<string>", line 1
///     1 +
///        ^
/// SyntaxError: invalid syntax
/// ```
struct SyntaxErrorLocation {
    filename: String,
    lineno: i64,
    offset: i64,
    end_lineno: i64,
    end_offset: i64,
    text: Option<String>,
}

impl SyntaxErrorLocation {
    /// Read the location from a `SyntaxError` instance, returning it with the
    /// `msg` the printer shows.  `None` when the instance is not a
    /// `SyntaxError` or its `lineno` / `offset` are not integers, in which
    /// case CPython falls back to printing `str(exc)`.
    fn from_instance(
        inst: &Rc<std::cell::RefCell<crate::value::PyInstance>>,
    ) -> Option<(Self, String)> {
        let inst = inst.borrow();
        let class = &inst.class;
        if !pyrust_core::class_chain_contains_builtin_exception(class, "SyntaxError") {
            return None;
        }
        let attr = |name: &str| inst.attrs.get_cloned_or_slot(name);
        attr("print_file_and_line")?;
        let msg = attr("msg")?.to_py_str();
        let filename = match attr("filename")? {
            v if v.is_none() => "<string>".to_string(),
            v => v.to_py_str(),
        };
        let lineno = attr("lineno")?.as_int()?;
        let int_or = |value: Value, default: i64| {
            if value.is_none() {
                Some(default)
            } else {
                value.as_int()
            }
        };
        let offset = int_or(attr("offset")?, -1)?;
        // Only an exact `SyntaxError` reports an end position; subclasses
        // underline one char.
        let (end_lineno, end_offset) = if class.borrow().name == "SyntaxError" {
            (
                int_or(attr("end_lineno").unwrap_or_else(Value::none), lineno)?,
                int_or(attr("end_offset").unwrap_or_else(Value::none), -1)?,
            )
        } else {
            (lineno, -1)
        };
        let text = attr("text").filter(|v| !v.is_none()).map(|v| v.to_py_str());
        Some((
            Self {
                filename,
                lineno,
                offset,
                end_lineno,
                end_offset,
                text,
            },
            msg,
        ))
    }

    /// Prefix `line` (the `Class: msg` line) with the `File` header and the
    /// echoed source line plus caret (CPython's `print_error_text`).
    fn render_before(&self, line: &str) -> String {
        let mut out = format!("  File \"{}\", line {}\n", self.filename, self.lineno);
        if let Some(text) = &self.text {
            let line_size = text.chars().count() as i64;
            let mut end_offset = self.end_offset;
            if self.end_lineno > self.lineno {
                end_offset = line_size;
            }
            end_offset = end_offset.min(line_size + 1);
            let carets = if end_offset > 0 && end_offset > self.offset {
                end_offset - self.offset
            } else {
                1
            };
            // 0-based caret column within the text with its leading
            // whitespace stripped, clipped to the text's length.
            let mut rest = text.trim_start_matches([' ', '\t', '\x0c']);
            let stripped = (text.chars().count() - rest.chars().count()) as i64;
            let len = rest.chars().count() as i64 - i64::from(rest.ends_with('\n'));
            let mut offset = (self.offset - 1 - stripped).min(len);
            // Skip past newlines embedded in the text before the caret.
            while let Some(nl) = rest.find('\n') {
                let inl = rest[..nl].chars().count() as i64;
                if inl >= offset {
                    break;
                }
                rest = &rest[nl + 1..];
                offset -= inl + 1;
            }
            out.push_str("    ");
            out.push_str(rest.trim_end_matches('\n'));
            out.push('\n');
            if offset >= 0 {
                out.push_str("    ");
                out.push_str(&" ".repeat(offset as usize));
                out.push_str(&"^".repeat(carets.max(1) as usize));
                out.push('\n');
            }
        }
        out.push_str(line);
        out
    }
}

enum ModuleNamespaceStorage {
    /// Ordinary scripts keep their bounded set of module names in registers.
    FastLocals(Rc<HashMap<String, crate::bytecode::Reg>>),
    /// A source-backed module registered before execution must remain
    /// externally mutable while a circular import suspends its body.
    SharedGlobals,
}

/// Whether a module body contains any module-scope annotated assignment
/// (mirroring CPython's `SETUP_ANNOTATIONS` emission rule — does not descend
/// into nested `def` or `class` bodies).
fn stmts_have_module_annotations(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match stmt {
        Stmt::AnnAssign { .. } => true,
        Stmt::If {
            branches,
            else_branch,
            ..
        } => {
            branches
                .iter()
                .any(|(_, body)| stmts_have_module_annotations(body))
                || else_branch
                    .as_deref()
                    .is_some_and(stmts_have_module_annotations)
        }
        Stmt::While {
            body, else_branch, ..
        }
        | Stmt::For {
            body, else_branch, ..
        } => {
            stmts_have_module_annotations(body)
                || else_branch
                    .as_deref()
                    .is_some_and(stmts_have_module_annotations)
        }
        Stmt::Try {
            body,
            handlers,
            else_branch,
            finally_branch,
            ..
        } => {
            stmts_have_module_annotations(body)
                || handlers
                    .iter()
                    .any(|handler| stmts_have_module_annotations(&handler.body))
                || else_branch
                    .as_deref()
                    .is_some_and(stmts_have_module_annotations)
                || finally_branch
                    .as_deref()
                    .is_some_and(stmts_have_module_annotations)
        }
        Stmt::With { body, .. } => stmts_have_module_annotations(body),
        Stmt::Match { arms, .. } => arms
            .iter()
            .any(|arm| stmts_have_module_annotations(&arm.body)),
        _ => false,
    })
}

/// Resolve `path` to an absolute path while lexically normalizing `.` / `..`
/// components and preserving an explicit trailing separator (matching CPython
/// 3.12's `_Py_abspath` on directory / zipapp execution targets).
fn abspath_preserving_trailing_sep(path: &str) -> std::path::PathBuf {
    let trailing_sep = path.ends_with('/') || (cfg!(windows) && path.ends_with('\\'));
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
    if trailing_sep {
        let mut s = normalized.to_string_lossy().into_owned();
        if !s.ends_with(std::path::MAIN_SEPARATOR) {
            s.push(std::path::MAIN_SEPARATOR);
        }
        return std::path::PathBuf::from(s);
    }
    normalized
}

impl Interpreter {
    /// Create an interpreter for a directory or ZIP/zipapp (`.zip` / `.pyz`)
    /// execution target (`pyrust <dir_or_archive> [args...]`).
    ///
    /// Matches CPython 3.12: `sys.argv = [path, args...]`, `sys.path[0]` is
    /// unconditionally set to `abspath(path)` (even under `-P` / `-I`), and
    /// [`Self::run_importer_as_main`] executes `__main__.py` via
    /// `runpy._run_module_as_main("__main__", False)`.
    pub fn with_importer_path_and_args(path: &str, args: &[String]) -> Self {
        let abs_path = abspath_preserving_trailing_sep(path);
        let mut script_argv = Vec::with_capacity(args.len() + 1);
        script_argv.push(path.to_string());
        script_argv.extend(args.iter().cloned());
        let mut interp = Self::default();
        interp.cold.script_dir = Some(abs_path);
        interp.cold.script_force_sys_path = true;
        interp.cold.script_filename = Some(std::sync::Arc::from(path));
        interp.cold.script_define_file_dunder = false;
        interp.cold.script_package = None;
        interp.cold.script_argv = script_argv;
        interp
    }

    /// Create an interpreter for a named script plus the arguments supplied
    /// after that script on the command line. The resulting context backs
    /// `__file__` and `sys.argv`.
    ///
    /// Matches CPython 3.12: `sys.argv[0]` keeps `path` as typed, while
    /// `__file__`, tracebacks and `sys.path[0]` (the script directory) use the
    /// absolute path, so a later `os.chdir` cannot break imports.
    pub fn with_script_path_and_args(path: &str, args: &[String]) -> Self {
        let abs_path = crate::abspath_for_cli_error(path);
        // POSIX CPython derives `sys.path[0]` from `realpath(script)`.
        let located = if cfg!(windows) {
            std::path::PathBuf::from(&abs_path)
        } else {
            std::fs::canonicalize(&abs_path).unwrap_or_else(|_| abs_path.clone().into())
        };
        let dir = located
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let mut script_argv = Vec::with_capacity(args.len() + 1);
        script_argv.push(path.to_string());
        script_argv.extend(args.iter().cloned());
        let mut interp = Self::default();
        interp.cold.script_dir = Some(dir);
        interp.cold.script_filename = Some(std::sync::Arc::from(abs_path));
        interp.cold.script_define_file_dunder = true;
        interp.cold.script_package = None;
        interp.cold.script_argv = script_argv;
        interp
    }

    /// Create an interpreter for `-c <command> [args...]`.
    ///
    /// Matches CPython 3.12: `sys.argv = ['-c', args...]`, `sys.path[0] == ""`
    /// (current working directory), code objects and tracebacks use filename
    /// `"<string>"`, and `__file__` is not defined in `__main__`.
    pub fn with_command_args(args: &[String]) -> Self {
        let mut script_argv = Vec::with_capacity(args.len() + 1);
        script_argv.push("-c".to_string());
        script_argv.extend(args.iter().cloned());
        let mut interp = Self::default();
        interp.cold.script_dir = Some(std::path::PathBuf::from(""));
        interp.cold.script_filename = Some(std::sync::Arc::from("<string>"));
        interp.cold.script_define_file_dunder = false;
        interp.cold.script_package = None;
        interp.cold.script_argv = script_argv;
        interp
    }

    /// Create an interpreter for `-` (stdin execution) with `[args...]`.
    ///
    /// Matches CPython 3.12: `sys.argv = ['-', args...]`, code objects and
    /// tracebacks use `"<stdin>"`, and `__file__ = '<stdin>'`
    /// (`PyRun_SimpleFile`).  `sys.path[0]` is `""` on POSIX but the absolute
    /// cwd on Windows, where CPython takes the directory of the absolute `-`.
    pub fn with_stdin_args(args: &[String]) -> Self {
        let mut script_argv = Vec::with_capacity(args.len() + 1);
        script_argv.push("-".to_string());
        script_argv.extend(args.iter().cloned());
        let mut interp = Self::default();
        interp.cold.script_dir = Some(if cfg!(windows) {
            std::env::current_dir().unwrap_or_default()
        } else {
            std::path::PathBuf::new()
        });
        interp.cold.script_filename = Some(std::sync::Arc::from("<stdin>"));
        interp.cold.script_define_file_dunder = true;
        interp.cold.script_package = None;
        interp.cold.script_argv = script_argv;
        interp
    }

    /// Create an interpreter for a stdin session that has no script name on
    /// the command line: `pyrust < file`, `echo code | pyrust`, bare `pyrust`
    /// and `pyrust -i`.
    ///
    /// Matches CPython 3.12: `sys.argv == ['']`, `sys.path[0] == ''`, and code
    /// objects and tracebacks use `"<stdin>"`.  A non-interactive run goes
    /// through `PyRun_SimpleFile`, which defines `__file__ = '<stdin>'`
    /// (`define_file_dunder`); an interactive loop does not.  `argv0` is `""`
    /// for the implicit forms and `"-"` when `-` was given explicitly.
    pub fn with_stdin_session(argv0: &str, args: &[String], define_file_dunder: bool) -> Self {
        let mut script_argv = Vec::with_capacity(args.len() + 1);
        script_argv.push(argv0.to_string());
        script_argv.extend(args.iter().cloned());
        let mut interp = Self::default();
        interp.cold.script_dir = Some(std::path::PathBuf::from(""));
        interp.cold.script_filename = Some(std::sync::Arc::from("<stdin>"));
        interp.cold.script_define_file_dunder = define_file_dunder;
        interp.cold.script_package = None;
        interp.cold.script_argv = script_argv;
        interp
    }

    /// Switch the running session to the interactive stdin loop that follows
    /// a script, `-c` command or module under `-i`: tracebacks now name
    /// `"<stdin>"` and `__file__` is no longer (re)seeded.
    pub fn enter_interactive_stdin(&mut self) {
        self.cold.script_filename = Some(std::sync::Arc::from("<stdin>"));
        self.cold.script_define_file_dunder = false;
        self.cold.defer_system_exit = false;
    }

    /// While `defer` is set an uncaught `SystemExit` is reported like any
    /// other error instead of ending the process (`-i`: the interactive loop
    /// still follows).
    pub fn set_defer_system_exit(&mut self, defer: bool) {
        self.cold.defer_system_exit = defer;
    }

    /// Run the `PYTHONSTARTUP` file `path` (source `src`) in `__main__`.
    ///
    /// Mirrors `PyRun_SimpleFileExFlags`: `__file__` is the startup path while
    /// the file runs and is removed again afterwards, expression statements
    /// are not echoed, and `atexit` handlers registered by the file stay
    /// registered.  An uncaught `SystemExit` ends the process.
    pub fn run_startup_file(&mut self, path: &str, src: &str) -> Result<()> {
        let saved_filename = self.cold.script_filename.clone();
        let saved_define = self.cold.script_define_file_dunder;
        self.cold.script_filename = Some(std::sync::Arc::from(path));
        self.cold.script_define_file_dunder = true;
        let result = self.run_startup_source(path, src);
        self.cold.script_filename = saved_filename;
        self.cold.script_define_file_dunder = saved_define;
        if let Ok(main) = self.load_module("__main__") {
            let _ = self.delete_attr(main, "__file__");
        }
        result
    }

    fn run_startup_source(&mut self, path: &str, src: &str) -> Result<()> {
        let (program, linenos) = match self.parse_source_to_stmts_with_warnings(src, path) {
            Ok(parsed) => parsed,
            Err(err) => return Err(self.format_top_level_error(err, path, src)),
        };
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        let result = self
            .try_exec_vm_script_with_src(
                &program,
                &linenos,
                src,
                false,
                ScriptErrorMode::FormatUncaught,
            )
            .unwrap_or_else(|| Err(PyError::runtime("compilation failed".to_string())));
        if let Err(err) = &result {
            self.exit_if_system_exit(err);
        }
        result
    }

    /// Create an interpreter configured for `-m <module> [args...]`.
    ///
    /// Prepends the current working directory to `sys.path` and starts with
    /// `sys.argv = ['-m', args...]` while importing parent packages; once the
    /// target file is resolved, [`Self::run_module_as_main`] updates
    /// `sys.argv[0]`, `__file__`, and `__package__` before running the body.
    pub fn with_module_args(args: &[String]) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(""));
        let mut script_argv = Vec::with_capacity(args.len() + 1);
        script_argv.push("-m".to_string());
        script_argv.extend(args.iter().cloned());
        let mut interp = Self::default();
        interp.cold.script_dir = Some(cwd);
        interp.cold.script_filename = None;
        interp.cold.script_define_file_dunder = true;
        interp.cold.script_package = None;
        interp.cold.script_argv = script_argv;
        interp
    }

    /// Attach parsed CLI & `PYTHON*` environment configuration to this
    /// interpreter before startup initialization runs.
    pub fn set_runtime_config(&mut self, config: crate::interpreter::RuntimeConfig) {
        if config.int_max_str_digits >= 0 {
            self.int_max_str_digits = config.int_max_str_digits as usize;
        }
        self.cold.runtime_config = Rc::new(config);
    }

    /// Effective compiler optimization level (`0`, `1`, or `2`) derived from
    /// `-O`/`-OO`/`PYTHONOPTIMIZE`.
    #[inline]
    pub(crate) fn compile_optimize_level(&self) -> u8 {
        self.cold.runtime_config.optimize.clamp(0, 2) as u8
    }

    /// Perform CPython 3.12-order CLI startup initialization:
    /// 1. Configure `builtins.__debug__` (`False` when `-O`/`-OO` active).
    /// 2. Load `sys` (populating `sys.flags`, `sys.warnoptions`, `sys._xoptions`,
    ///    `sys.dont_write_bytecode`, `sys.pycache_prefix`, `sys.orig_argv`,
    ///    `sys.argv`, and `PYTHONPATH`).
    /// 3. Apply startup `-W` / `PYTHONWARNINGS` / `-X dev` / `-b` filters.
    /// 4. Import `site` unless `-S` was supplied.
    /// 5. Prepend the script directory / `""` / cwd to `sys.path[0]` unless
    ///    `-P` or `-I` (`safe_path`) was supplied.
    pub fn initialize_cli_startup(&mut self) -> Result<()> {
        if self.cold.cli_startup_initialized {
            return Ok(());
        }
        self.cold.cli_startup_initialized = true;
        self.cold.cli_startup_managed = true;

        let limit = self.cold.runtime_config.int_max_str_digits;
        if limit >= 0 {
            self.int_max_str_digits = limit as usize;
        }

        let builtins_val = cached_builtins_module();
        if let ValueKind::PyModule(bm) = builtins_val.kind() {
            bm.borrow_mut().insert_attr(
                "__debug__".to_string(),
                Value::bool_(self.cold.runtime_config.optimize == 0),
            );
        }
        // Register the canonical builtins module in both caches before `site`
        // (or any startup hook) imports `builtins`, so `site.setquit()` /
        // `setcopyright()` / `sethelper()` mutate the exact `builtins` object
        // bound to `__builtins__` and `sys.modules["builtins"]`.
        self.cold
            .module_cache
            .borrow_mut()
            .entry("builtins".to_string())
            .or_insert_with(|| builtins_val.clone());
        let _ = self.insert_import_registry("builtins", builtins_val);

        let _ = self.load_module("sys")?;
        #[cfg(target_os = "linux")]
        if self.cold.runtime_config.perf_profiling {
            self.features().sys_mut().stack_trampoline_active = true;
        }
        self.initialize_std_stream_encodings();
        self.initialize_script_argv()?;

        if self.cold.runtime_config.faulthandler {
            let _ = self.load_module("faulthandler")?;
            crate::interpreter::enable_faulthandler_at_startup(self);
        }
        if self.cold.runtime_config.tracemalloc > 0 {
            crate::interpreter::start_tracemalloc_at_startup(
                self,
                i64::from(self.cold.runtime_config.tracemalloc),
            )?;
        }

        if !self.cold.runtime_config.warnoptions.is_empty() {
            let _ = self.load_module("warnings")?;
        }

        if self.cold.runtime_config.no_site == 0 {
            let _ = self.load_module("site")?;
        }

        if !self.cold.runtime_config.safe_path || self.cold.script_force_sys_path {
            let entry = self
                .cold
                .script_dir
                .as_ref()
                .map(|dir| Value::string(dir.to_string_lossy()))
                .unwrap_or_else(|| Value::string(""));
            let sys = self.load_module("sys")?;
            if let ValueKind::PyModule(sys_mod) = sys.kind()
                && let Some(path_val) = sys_mod.borrow().get_attr_value("path")
            {
                path_val.list_with_mut(|items| {
                    items.insert(0, entry);
                });
            }
        }

        Ok(())
    }

    /// Run all registered `atexit` callbacks in LIFO order, catching and
    /// reporting any exceptions to `sys.stderr` without aborting subsequent
    /// callbacks, and clearing the callback table afterward (matching CPython
    /// 3.12's `atexit_callfuncs`).
    pub fn run_atexit_callbacks(&mut self) {
        // Zero-allocation fast path: no `atexit.register` ever ran (#3296).
        let mut index = self.features().atexit_len();
        if index == 0 {
            return;
        }
        while index > 0 {
            index -= 1;
            let maybe_cb = self.features().atexit_take(index);
            if let Some(cb) = maybe_cb
                && let Err(err) = self.call_function_expanded(cb.func.clone(), &cb.args)
            {
                let _ = pyrust_core::take_captured_error_frames();
                let func_repr = crate::interpreter::render_value_repr(self, &cb.func)
                    .unwrap_or_else(|_| cb.func.repr_raw());
                let err_line = self.format_error_line(&err);
                let msg =
                    format!("Exception ignored in atexit callback: {func_repr}\n{err_line}\n");
                let wrote = if let Ok(sys_mod) = self.load_module("sys")
                    && let Ok(stream) = self.get_attr(&sys_mod, "stderr")
                    && !stream.is_none()
                    && let Ok(write_fn) = self.get_attr(&stream, "write")
                {
                    self.call_function_expanded(
                        write_fn,
                        &[crate::interpreter::ExpandedCallArg {
                            name: None,
                            value: Value::string(msg.as_str()),
                        }],
                    )
                    .is_ok()
                } else {
                    false
                };
                if !wrote {
                    eprint!("{msg}");
                }
            }
        }
        self.features().atexit_clear();
    }

    /// Exit the current process if `err` is an uncaught `SystemExit` instance,
    /// matching CPython's exit-code extraction rules and running `atexit`
    /// callbacks before termination.
    fn exit_if_system_exit(&mut self, err: &PyError) {
        if self.cold.defer_system_exit {
            return;
        }
        if let pyrust_core::PyErrorKind::Raised(exc) = err.kind()
            && let ValueKind::PyInstance(inst) = exc.kind()
        {
            let class = Rc::clone(&inst.borrow().class);
            if pyrust_core::class_chain_contains_builtin_exception(&class, "SystemExit") {
                // CPython's `handle_system_exit`: an integer code is the exit
                // status, `None` is 0, and any other single argument is
                // printed (`str(code)`) to stderr with status 1.
                let mut message = None;
                let code = match inst.borrow().attrs.get_slot("args") {
                    Some(args_val) => match args_val.kind() {
                        ValueKind::Tuple(args) if !args.is_empty() => {
                            match
                            // `PyLong_Check` accepts int subclasses (`IntEnum`, ...).
                            crate::interpreter::coerce_subclass_backing(&args[0], &[])
                                .as_ref()
                                .unwrap_or(&args[0])
                                .kind()
                        {
                            ValueKind::Int(n) => n as i32,
                            ValueKind::Bool(b) => b as i32,
                            ValueKind::None => 0,
                            _ => {
                                if args.len() == 1 {
                                    message = Some(args[0].clone());
                                }
                                1
                            }
                        }
                        }
                        _ => 0,
                    },
                    None => 0,
                };
                if let Some(value) = message {
                    let text = self
                        .render_value_as_str(&value)
                        .unwrap_or_else(|_| value.repr_raw());
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                    crate::error::eprint_line(&text);
                }
                // As in CPython's `Py_FinalizeEx`: `threading._shutdown()`
                // waits for the non-daemon threads before atexit callbacks.
                self.join_non_daemon_threads();
                self.run_atexit_callbacks();
                self.join_non_daemon_threads();
                self.run_exit_finalizers();
                pyrust_builtins::file::flush_open_files_at_exit();
                let _ = std::io::Write::flush(&mut std::io::stdout());
                let _ = std::io::Write::flush(&mut std::io::stderr());
                std::process::exit(code);
            }
        }
    }

    /// Resolve and execute `module_name` as `__main__` (`pyrust -m <module>`).
    pub fn run_module_as_main(&mut self, module_name: &str, prog: &str) -> Result<()> {
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        self.ensure_main_module_registered();
        self.initialize_script_argv()?;

        let target = match self.resolve_module_for_main(module_name) {
            Ok(target) => target,
            Err(crate::interpreter::namespaces::MainModuleResolveError::Message(msg)) => {
                return Err(PyError::runtime(format!("{prog}: {msg}")));
            }
            Err(crate::interpreter::namespaces::MainModuleResolveError::ImportException(
                err,
                mut frames,
            )) => {
                self.exit_if_system_exit(&err);
                for fi in &mut frames {
                    if fi.source_line.is_none() {
                        fi.source_line = resolve_frame_source_line(&fi.filename, fi.lineno, "", "");
                    }
                }
                let error_line = self.format_error_line_with_suggestions(&err, Some(&frames));
                let formatted = if frames.is_empty() {
                    error_line
                } else {
                    pyrust_core::format_traceback_with_carets(
                        &frames,
                        &error_line,
                        !self.cold.runtime_config.no_debug_ranges,
                    )
                };
                return Err(PyError::runtime(formatted));
            }
        };

        if matches!(
            target,
            crate::interpreter::namespaces::MainModuleTarget::Runpy
        ) {
            self.seed_module_dunders(false, false);
            return self.run_runpy_main(module_name, true);
        }

        // `runpy._run_module_as_main` gives `__main__` the running module's
        // spec, its loader, `spec.cached` and `spec.parent` (issue #3851).
        let main_spec = self.main_module_spec(module_name, &target);
        let (src, resolved_path, package_name, define_file_dunder, argv0) = match target {
            crate::interpreter::namespaces::MainModuleTarget::File {
                file_path,
                package_name,
            } => {
                let raw = std::fs::read(&file_path).map_err(|e| {
                    PyError::runtime(format!("failed to read '{}': {e}", file_path.display()))
                })?;
                let resolved_path = file_path.to_string_lossy().into_owned();
                let src = crate::decode_source_file_bytes(self, &raw, Some(&resolved_path))?;
                let argv0 = resolved_path.clone();
                (src, resolved_path, package_name, true, argv0)
            }
            crate::interpreter::namespaces::MainModuleTarget::Runpy => unreachable!(),
            crate::interpreter::namespaces::MainModuleTarget::Builtin {
                virtual_path,
                source,
                argv0,
            } => {
                let argv0 = argv0.unwrap_or_else(|| virtual_path.clone());
                (
                    source.to_string(),
                    virtual_path,
                    String::new(),
                    false,
                    argv0,
                )
            }
        };
        let (program, linenos) =
            match self.parse_source_to_stmts_with_warnings(&src, &resolved_path) {
                Ok(parsed) => parsed,
                Err(err) => return Err(self.format_top_level_error(err, &resolved_path, &src)),
            };

        self.cold.script_filename = Some(std::sync::Arc::from(resolved_path.as_str()));
        self.cold.script_define_file_dunder = define_file_dunder;
        let package_name = main_spec
            .as_ref()
            .map_or(package_name, |spec| spec.package.clone());
        self.cold.script_package = Some(package_name);
        self.cold.script_main_spec = main_spec;
        if let Some(arg0) = self.cold.script_argv.first_mut() {
            *arg0 = argv0.clone();
        } else {
            self.cold.script_argv.push(argv0.clone());
        }
        self.update_sys_argv0(&argv0)?;

        self.exec_program_with_linenos(&program, &linenos, &src, false)
    }

    /// Execute `__main__` from a directory or ZIP/zipapp archive already
    /// prepended to `sys.path[0]` (`pyrust <dir_or_archive> [args...]`),
    /// matching CPython 3.12's `runpy._run_module_as_main("__main__", False)`.
    pub fn run_importer_as_main(&mut self) -> Result<()> {
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        self.ensure_main_module_registered();
        self.seed_module_dunders(false, false);
        self.initialize_script_argv()?;
        self.run_runpy_main("__main__", false)
    }

    /// Execute `module_name` through `runpy._run_module_as_main(module_name,
    /// alter_argv)`, which resolves it with `importlib` (so through
    /// `sys.path_hooks`, e.g. inside a `.zip` archive on `sys.path`).
    fn run_runpy_main(&mut self, module_name: &str, alter_argv: bool) -> Result<()> {
        pyrust_core::reset_captured_error_frames();
        let outcome = (|| -> Result<Value> {
            let runpy = self.load_module("runpy")?;
            let run_fn = self.get_attr(&runpy, "_run_module_as_main")?;
            self.call_function_expanded(
                run_fn,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: Value::string(module_name),
                    },
                    ExpandedCallArg {
                        name: None,
                        value: Value::bool_(alter_argv),
                    },
                ],
            )
        })();

        match outcome {
            Ok(_) => {
                self.join_non_daemon_threads();
                self.run_atexit_callbacks();
                self.join_non_daemon_threads();
                Ok(())
            }
            Err(err) => {
                self.exit_if_system_exit(&err);
                let mut frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
                for fi in &mut frames {
                    if fi.source_line.is_none() {
                        fi.source_line = resolve_frame_source_line(&fi.filename, fi.lineno, "", "");
                    }
                }
                let filename = self
                    .cold
                    .script_filename
                    .clone()
                    .unwrap_or_else(|| std::sync::Arc::from("<string>"));
                let text = self.render_uncaught_text(&err, &frames, &filename, "", true);
                Err(self.dispatch_uncaught_exception(&err, frames, text, &filename, ""))
            }
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn exec_program(&mut self, program: &[Stmt], repl_mode: bool) -> Result<()> {
        self.exec_program_with_linenos(program, &[], "", repl_mode)
    }

    /// Like `exec_program` but with per-statement line numbers and the
    /// verbatim source text.  Used by the file-execution path to enable
    /// traceback source echoing and underlines.
    ///
    /// `linenos` is a parallel slice of 1-based source line numbers for each
    /// statement in `program` (empty = no line info).  `src` is the full
    /// source text of the script file (empty = no source echo in tracebacks).
    pub fn exec_program_with_linenos(
        &mut self,
        program: &[Stmt],
        linenos: &[u32],
        src: &str,
        repl_mode: bool,
    ) -> Result<()> {
        // The core formatting/parsing layer is Interpreter-agnostic, so expose
        // this interpreter's digit policy only for its dynamic execution
        // extent. Nested entries on the same interpreter reuse the scope.
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        let result = if let Some(r) = self.try_exec_vm_script_with_src(
            program,
            linenos,
            src,
            repl_mode,
            ScriptErrorMode::FormatUncaught,
        ) {
            r
        } else {
            Err(PyError::runtime("compilation failed".to_string()))
        };
        // Intercept SystemExit so finally/with handlers run before the process exits.
        if let Err(err) = &result {
            self.exit_if_system_exit(err);
        } else if !repl_mode {
            self.join_non_daemon_threads();
            self.run_atexit_callbacks();
            self.join_non_daemon_threads();
        }
        result
    }

    /// Execute a filesystem module body while preserving the typed exception
    /// and captured frame metadata for the importing VM.
    ///
    /// Top-level script execution formats an uncaught error for stderr. An
    /// import is instead nested Python execution: its caller may catch and
    /// inspect the original exception, so formatting here would collapse a
    /// `PyError::Raised` into a new RuntimeError string and discard traceback
    /// identity.
    pub(crate) fn exec_import_program_with_linenos(
        &mut self,
        program: &[Stmt],
        linenos: &[u32],
        src: &str,
    ) -> Result<()> {
        let _int_max_str_digits_guard = IntMaxStrDigitsExecutionGuard::enter(self);
        self.try_exec_vm_script_with_index(
            program,
            linenos,
            src,
            false,
            ScriptErrorMode::PropagateImport,
            ModuleNamespaceStorage::SharedGlobals,
        )
        .unwrap_or_else(|| Err(PyError::runtime("compilation failed".to_string())))
    }

    fn try_exec_vm_script_with_src(
        &mut self,
        program: &[Stmt],
        linenos: &[u32],
        src: &str,
        repl_mode: bool,
        error_mode: ScriptErrorMode,
    ) -> Option<Result<()>> {
        // Issue #820: restore fastlocal registers for module scope.
        //
        // Prior to PR #810, module-scope names were allocated fastlocal registers
        // (O(1) array access).  PR #810 switched to all-env mode (empty local_index)
        // to fix globals() live-dict semantics (issue #706), but that caused a 3.5x
        // slowdown because every module-scope load/store goes through lookup_name /
        // assign_name (multiple Rc<RefCell<>> borrows + HashSet + HashMap per access).
        //
        // The fix: restore register allocation for module scope and add a new
        // SyncModuleGlobal instruction that keeps the root-owned globals backing
        // live after globals() has exposed it. Before exposure the instruction
        // skips the dict write (the common case).
        //
        // Filesystem modules do not use this path: because their partial module
        // object escapes during circular import, they select SharedGlobals in
        // exec_import_program_with_linenos. Thus the fastlocal cost exception is
        // limited to externally reachable module initialization, not ordinary
        // scripts or exec().
        use std::collections::HashSet;
        let empty: HashSet<String> = HashSet::new();
        let global_names = crate::interpreter::collect_global_names(program);
        let local_names =
            crate::interpreter::collect_local_names(&[], program, &global_names, &empty);
        // Cap at 200 locals to keep register allocation bounded for giant scripts.
        // Anything above this threshold falls back to all-env mode for that name.
        const MAX_SCRIPT_LOCALS: usize = 200;
        let local_index: Rc<HashMap<String, crate::bytecode::Reg>> =
            if local_names.len() <= MAX_SCRIPT_LOCALS {
                Rc::new(
                    (0u32..)
                        .zip(local_names.iter())
                        .map(|(i, n)| (n.clone(), i))
                        .collect(),
                )
            } else {
                // Fall back to all-env mode when there are too many module-level
                // names.  This is an unlikely edge case (scripts with > 200
                // top-level names) so the old regression is acceptable there.
                Rc::new(HashMap::new())
            };
        self.try_exec_vm_script_with_index(
            program,
            linenos,
            src,
            repl_mode,
            error_mode,
            ModuleNamespaceStorage::FastLocals(local_index),
        )
    }

    /// Seed the module-level global namespace with the standard dunder keys
    /// that CPython 3.12 populates before executing a module body (issues
    /// #675, #2903, #2919).
    ///
    /// Inserts only keys that are not already present, so a REPL second-pass
    /// or the filesystem-import path that pre-seeded `__name__`/`__doc__`/
    /// `__package__` does not clobber any existing value.  User assignments
    /// made during script execution override the pre-seeded values naturally
    /// via `assign_name`, which keeps both `env.values` and the root globals
    /// backing in sync.
    fn seed_module_dunders(&mut self, is_imported_module: bool, has_module_annotations: bool) {
        // `__builtins__` is the builtins module object in `__main__`.
        // Clone from the thread-local cache (O(1)) instead of rebuilding the
        // builtins module's ~136-entry HashMap on every script invocation.
        let builtins_val = cached_builtins_module();
        // `-m` gives `__main__` a spec; a script, `-c`, `-` and the REPL do not.
        let (main_loader, main_spec, main_cached) = match self.cold.script_main_spec.as_ref() {
            Some(spec) if !is_imported_module => {
                (spec.loader.clone(), spec.spec.clone(), spec.cached.clone())
            }
            _ => (Value::none(), Value::none(), Value::none()),
        };
        // Warm module_cache so `import builtins` is a free cache hit.
        self.cold
            .module_cache
            .borrow_mut()
            .entry("builtins".to_string())
            .or_insert_with(|| builtins_val.clone());
        // Mirror into this interpreter's `sys.modules` dict (issue #2727) so that
        // `builtins` shows up in the import cache as it does in CPython, even
        // before any explicit `import builtins`.
        let _ = self.insert_import_registry("builtins", builtins_val.clone());

        let me_ref = module_env(&self.env);
        let mut me = me_ref.borrow_mut();
        let module_globals = me.namespace_globals();
        // Insert each dunder only if absent — do not overwrite an existing binding.
        macro_rules! seed_env {
            ($name:literal, $val:expr) => {{
                me.record_namespace_env_binding($name);
                me.namespace_values_mut().get_or_insert_with($name, || $val)
            }};
        }
        // Seeding order is Python-visible (`list(globals())` / `list(vars(mod))`,
        // issues #2903, #2919, #2971):
        // - Top-level `__main__` script: `__name__`, `__doc__`, `__package__`,
        //   `__loader__`, `__spec__`, `__annotations__`, `__builtins__`,
        //   [`__file__`], `__cached__`.
        // - Imported filesystem module: `__name__`, `__doc__`, `__package__`,
        //   `__loader__`, `__spec__`, [`__file__`], `__cached__`, `__builtins__`,
        //   and lazily `__annotations__` ONLY when the module body contains
        //   module-scope annotations (`SETUP_ANNOTATIONS`).
        seed_env!("__name__", intern_string("__main__"));
        seed_env!("__doc__", Value::none());
        let package_val = self
            .cold
            .script_package
            .as_deref()
            .map(Value::string)
            .unwrap_or_else(Value::none);
        seed_env!("__package__", package_val);
        seed_env!("__loader__", main_loader);
        seed_env!("__spec__", main_spec);
        let script_file = if self.cold.script_define_file_dunder {
            self.cold.script_filename.as_deref().map(Value::string)
        } else {
            None
        };
        let mut dunders: Vec<&'static str> = Vec::with_capacity(9);
        dunders.extend_from_slice(&[
            "__name__",
            "__doc__",
            "__package__",
            "__loader__",
            "__spec__",
        ]);
        if is_imported_module {
            if let Some(file) = script_file {
                seed_env!("__file__", file);
                dunders.push("__file__");
            }
            seed_env!("__cached__", Value::none());
            dunders.push("__cached__");
            seed_env!("__builtins__", builtins_val);
            dunders.push("__builtins__");
            if has_module_annotations {
                seed_env!("__annotations__", Value::dict(PyDict::default()));
                dunders.push("__annotations__");
            }
        } else {
            seed_env!("__annotations__", Value::dict(PyDict::default()));
            dunders.push("__annotations__");
            seed_env!("__builtins__", builtins_val);
            dunders.push("__builtins__");
            if let Some(file) = script_file {
                seed_env!("__file__", file);
                dunders.push("__file__");
            }
            seed_env!("__cached__", main_cached);
            dunders.push("__cached__");
        }
        // Mirror env values into the root-owned globals backing (issue #706)
        // in the same order.
        // Only insert keys not already present in the dict (REPL re-run safety).
        for name in dunders {
            // StrKey probe (issue #506): read check is zero-alloc; owned key
            // is constructed only when an entry is actually missing and must be
            // inserted (the rare path on first execution of a module).
            let has_key = module_globals
                .dict_with(|d| d.contains_key(&StrKey(name)))
                .unwrap_or(false);
            if !has_key && let Some(v) = me.namespace_values().get(name).cloned() {
                let key = PyKey::str_from(name);
                let _ = module_globals.dict_insert(key, v);
            }
        }
    }

    /// Ensure the running top-level `__main__` module is registered in
    /// `module_cache` and `sys.modules` backed by this interpreter's live
    /// root globals dictionary (issue #2957).
    ///
    /// Reuses an existing `__main__` registration across REPL statements so
    /// module identity remains stable, and is never called for imported
    /// filesystem modules (`ScriptErrorMode::PropagateImport`).
    fn ensure_main_module_registered(&mut self) {
        if self.cold.module_cache.borrow().contains_key("__main__") {
            return;
        }
        let me_ref = module_env(&self.env);
        let module_rc = Rc::new(std::cell::RefCell::new(crate::value::PyModule::new(
            "__main__".to_string(),
            crate::value::ModuleAttrs::default(),
        )));
        module_rc.borrow_mut().attach_main_namespace(&me_ref);
        let main_module = Value::py_module(module_rc);
        self.cold
            .module_cache
            .borrow_mut()
            .insert("__main__".to_string(), main_module.clone());
        let _ = self.insert_import_registry("__main__", main_module);
    }

    /// Make the script invocation context observable before the first user
    /// instruction. Loading `sys` here also ensures imported modules share the
    /// top-level script's argument vector, even when they import `sys` first.
    fn initialize_script_argv(&mut self) -> Result<()> {
        if self.cold.script_argv_initialized
            || (self.cold.script_filename.is_none() && self.cold.script_argv.is_empty())
        {
            return Ok(());
        }
        let sys = self.load_module("sys")?;
        let ValueKind::PyModule(module) = sys.kind() else {
            return Err(PyError::runtime("sys is not a module".to_string()));
        };
        module.borrow_mut().insert_attr(
            "argv".to_string(),
            Value::list(self.cold.script_argv.iter().map(Value::string).collect()),
        );
        self.cold.script_argv_initialized = true;
        Ok(())
    }

    /// Update `sys.argv[0]` in-place after resolving the `-m` target path.
    fn update_sys_argv0(&mut self, argv0: &str) -> Result<()> {
        let sys = self.load_module("sys")?;
        let ValueKind::PyModule(module) = sys.kind() else {
            return Err(PyError::runtime("sys is not a module".to_string()));
        };
        if let Some(argv_val) = module.borrow().get_attr_value("argv")
            && argv_val
                .list_with_mut(|items| {
                    if let Some(first) = items.first_mut() {
                        *first = Value::string(argv0);
                    } else {
                        items.push(Value::string(argv0));
                    }
                })
                .is_some()
        {
            return Ok(());
        }
        module.borrow_mut().insert_attr(
            "argv".to_string(),
            Value::list(self.cold.script_argv.iter().map(Value::string).collect()),
        );
        Ok(())
    }

    /// Format an uncaught top-level parse or compile error (e.g. `SyntaxError`,
    /// `IndentationError`, `TabError`) with CPython 3.12's `File "...", line N`,
    /// source line, and caret display, routing through `sys.excepthook` (#4046).
    pub fn format_top_level_error(&mut self, err: PyError, filename: &str, src: &str) -> PyError {
        let err = match err.into_kind() {
            pyrust_core::PyErrorKind::Lex(s) | pyrust_core::PyErrorKind::Parse(s) => {
                lex_parse_to_exc(PyError::parse(s))
            }
            other => PyError::new(other),
        };
        let filename_arc: std::sync::Arc<str> = std::sync::Arc::from(filename);
        let text = self.render_uncaught_text(&err, &[], &filename_arc, src, true);
        self.dispatch_uncaught_exception(&err, Vec::new(), text, &filename_arc, src)
    }

    /// Format the final exception summary line (e.g. `ValueError: boom`) for
    /// uncaught tracebacks.
    pub(crate) fn format_error_line(&mut self, e: &PyError) -> String {
        self.format_error_line_with_suggestions(e, None)
    }

    /// Format the final exception summary line, appending CPython 3.12
    /// `"Did you mean"` / `"Did you forget to import"` hints when available.
    pub(crate) fn format_error_line_with_suggestions(
        &mut self,
        e: &PyError,
        frames: Option<&[pyrust_core::FrameInfo]>,
    ) -> String {
        match e.kind() {
            pyrust_core::PyErrorKind::Lex(s) => format!("Lex error: {s}"),
            pyrust_core::PyErrorKind::Parse(s) => format!("Parse error: {s}"),
            pyrust_core::PyErrorKind::Runtime(s) => format!("RuntimeError: {s}"),
            // CPython omits the `: msg` suffix when the exception's
            // message is empty (e.g. internal `StopIteration` from an
            // exhausted iterator displays as `StopIteration`, not
            // `StopIteration: `).
            pyrust_core::PyErrorKind::Named(cls, s) if s.is_empty() => cls.to_string(),
            pyrust_core::PyErrorKind::Named(cls, s) => format!("{cls}: {s}"),
            pyrust_core::PyErrorKind::Class(cls, s) if s.is_empty() => cls.borrow().name.clone(),
            pyrust_core::PyErrorKind::Class(cls, s) => format!("{}: {s}", cls.borrow().name),
            pyrust_core::PyErrorKind::KeyError(key) => {
                // The raw-key fast-path variant: dispatch the key's
                // __repr__ like CPython's traceback printer (issue
                // #2390 review); a raising dunder falls back to the
                // data-only repr.
                let key_repr = if matches!(key.kind(), ValueKind::PyInstance(_)) {
                    let key_cloned = key.clone();
                    render_instance_repr(self, &key_cloned).unwrap_or_else(|_| key.repr_raw())
                } else {
                    key.repr_raw()
                };
                format!("KeyError: {key_repr}")
            }
            pyrust_core::PyErrorKind::NameError {
                class_name,
                message,
                name,
            } => {
                let mut line = format!("{class_name}: {message}");
                if *class_name == "NameError"
                    && let Some(wrong_name) = name.as_deref()
                    && let Some(suffix) = self.name_suggestion_suffix(wrong_name, frames, None)
                {
                    line.push_str(&suffix);
                }
                line
            }
            pyrust_core::PyErrorKind::AttributeError { message, name, obj } => {
                let mut line = format!("AttributeError: {message}");
                if let Some(wrong_name) = name.as_deref() {
                    let obj_val = obj.clone().unwrap_or_else(Value::none);
                    if let Some(suffix) = self.attribute_suggestion_suffix(wrong_name, &obj_val) {
                        line.push_str(&suffix);
                    }
                }
                line
            }
            pyrust_core::PyErrorKind::ImportError {
                class_name,
                message,
                module_name,
                name_from,
                ..
            } => {
                let mut line = format!("{class_name}: {message}");
                if *class_name == "ImportError"
                    && let (Some(mod_name), Some(wrong_name)) =
                        (module_name.as_deref(), name_from.as_deref())
                    && let Some(suffix) = self.import_suggestion_suffix(mod_name, wrong_name)
                {
                    line.push_str(&suffix);
                }
                line
            }
            pyrust_core::PyErrorKind::OsError {
                class_name,
                errno,
                strerror,
                filename,
                filename2,
                winerror,
            } => {
                let prefix = match winerror {
                    Some(we) if cfg!(windows) => format!("[WinError {we}]"),
                    _ => format!("[Errno {errno}]"),
                };
                match (filename, filename2) {
                    (Some(fname), Some(fname2)) => {
                        format!("{class_name}: {prefix} {strerror}: '{fname}' -> '{fname2}'")
                    }
                    (Some(fname), None) => {
                        format!("{class_name}: {prefix} {strerror}: '{fname}'")
                    }
                    (None, _) => format!("{class_name}: {prefix} {strerror}"),
                }
            }
            pyrust_core::PyErrorKind::UnicodeDecodeError {
                encoding,
                object,
                start,
                end,
                reason,
            } => {
                let msg =
                    pyrust_core::format_unicode_decode_str(encoding, object, *start, *end, reason);
                format!("UnicodeDecodeError: {msg}")
            }
            pyrust_core::PyErrorKind::UnicodeEncodeError {
                encoding,
                object,
                start,
                end,
                reason,
            } => {
                let msg =
                    pyrust_core::format_unicode_encode_str(encoding, object, *start, *end, reason);
                format!("UnicodeEncodeError: {msg}")
            }
            pyrust_core::PyErrorKind::Syntax(info) => {
                let mut info = info.clone();
                resolve_compile_stage(&mut info, None, None);
                let is_exact_syntax_error = info.class_name == "SyntaxError";
                let location = info.lineno.map(|lineno| SyntaxErrorLocation {
                    filename: info.filename.clone().unwrap_or_else(|| "<string>".into()),
                    lineno,
                    offset: info.offset.unwrap_or(-1),
                    end_lineno: if is_exact_syntax_error {
                        info.end_lineno.unwrap_or(lineno)
                    } else {
                        lineno
                    },
                    end_offset: if is_exact_syntax_error {
                        info.end_offset.unwrap_or(-1)
                    } else {
                        -1
                    },
                    text: info.text.clone(),
                });
                let line = format!("{}: {}", info.class_name, info.msg);
                match location {
                    Some(location) => location.render_before(&line),
                    None => line,
                }
            }
            pyrust_core::PyErrorKind::Raised(value) => match value.kind() {
                ValueKind::PyInstance(inst) => {
                    let class_name = inst.borrow().class.borrow().name.clone();
                    let inst_rc = Rc::clone(inst);
                    let cls = Rc::clone(&inst_rc.borrow().class);
                    // CPython prints a located SyntaxError as a `File …, line N`
                    // block plus the bare `msg` instead of `str(exc)` (#3402).
                    let syntax_location = SyntaxErrorLocation::from_instance(&inst_rc);
                    // exception_str_with_dispatch handles KeyError (repr of
                    // single arg) and multi-arg exceptions (tuple notation),
                    // dispatching arg __repr__/__str__ overrides like CPython's
                    // traceback printer; a raising dunder falls back to the
                    // data-only core renderer.
                    let msg = match &syntax_location {
                        Some((_, msg)) => msg.clone(),
                        None => exception_str_with_dispatch(self, value, &inst_rc, &cls)
                            .unwrap_or_else(|_| value.to_py_str()),
                    };
                    let mut line = if msg.is_empty() {
                        class_name
                    } else {
                        format!("{class_name}: {msg}")
                    };
                    if let Some((location, _)) = &syntax_location {
                        line = location.render_before(&line);
                    } else if let Some(suffix) = self.suggestion_suffix_for_exc_value(value, frames)
                    {
                        line.push_str(&suffix);
                    }
                    // PEP 678: append each note from `__notes__` after the
                    // error message, matching CPython's traceback printer
                    // (`add_note` / `__set_name__` notes). CPython iterates
                    // `str()` of each item only when `__notes__` is a list or
                    // tuple; any other object is printed once as `repr()`.
                    let notes = inst_rc.borrow().attrs.get_cloned("__notes__");
                    if let Some(notes) = notes.as_ref() {
                        let items = if let Some(tuple) = notes.as_tuple() {
                            Some(tuple.to_vec())
                        } else {
                            notes.as_list().map(|list| list.to_vec())
                        };
                        if let Some(items) = items {
                            for note in &items {
                                line.push('\n');
                                line.push_str(&note.to_py_str());
                            }
                        } else {
                            line.push('\n');
                            line.push_str(&notes.repr_raw());
                        }
                    }
                    line
                }
                _ => format!("Uncaught exception: {}", value.repr_raw()),
            },
        }
    }

    fn try_exec_vm_script_with_index(
        &mut self,
        program: &[Stmt],
        linenos: &[u32],
        src: &str,
        repl_mode: bool,
        error_mode: ScriptErrorMode,
        namespace_storage: ModuleNamespaceStorage,
    ) -> Option<Result<()>> {
        // Reset any captured frames from a previous run (REPL re-invocation).
        pyrust_core::reset_captured_error_frames();
        pyrust_core::reset_current_vm_line();
        // Tag every code object with this script's path so traceback frames and
        // `__code__.co_filename` report the file the code came from, even when an
        // imported module's function is called from a different script (#2438).
        let script_path = self.cold.script_filename.as_deref().unwrap_or("<unknown>");
        let is_imported_module = matches!(namespace_storage, ModuleNamespaceStorage::SharedGlobals);
        let compile_opts = crate::compiler::CompileOptions {
            optimize: self.compile_optimize_level(),
            allow_top_level_await: false,
        };
        let (local_index, compiled) = match namespace_storage {
            ModuleNamespaceStorage::FastLocals(local_index) => {
                let compiled = crate::compiler::compile_script_with_options(
                    program,
                    Rc::clone(&local_index),
                    repl_mode,
                    linenos,
                    script_path,
                    compile_opts,
                );
                (local_index, compiled)
            }
            ModuleNamespaceStorage::SharedGlobals => (
                Rc::new(HashMap::new()),
                crate::compiler::compile_shared_namespace_module_with_linenos(
                    program,
                    linenos,
                    script_path,
                    compile_opts,
                ),
            ),
        };
        let code = match compiled {
            Ok(c) => Rc::new(crate::optimizer::optimize(c)),
            Err(e) => {
                let err = resolve_compile_error(e, src);
                if error_mode == ScriptErrorMode::FormatUncaught
                    && let Some(filename) = self.cold.script_filename.clone()
                {
                    return Some(Err(self.format_top_level_error(err, &filename, src)));
                }
                return Some(Err(err));
            }
        };
        // Seed standard module-level dunders (issue #675), including __doc__
        // (issue #711).  Must happen after compilation (so `local_index` is
        // finalized) and before the script frame is pushed and `run_bytecode`
        // fires, so that the keys are visible in `module_env.values` from the
        // very first instruction.  User assignments override them naturally
        // (they either update the fastlocal register which shadows the env
        // entry, or call `assign_name` which overwrites the env entry directly).
        self.seed_module_dunders(is_imported_module, stmts_have_module_annotations(program));
        if error_mode == ScriptErrorMode::FormatUncaught {
            self.ensure_main_module_registered();
        }
        if let Err(err) = self.initialize_script_argv() {
            return Some(Err(err));
        }
        let num_regs = code.num_regs as usize;
        let mut regs: RegsBuf = smallvec![Value::unset(); num_regs];
        let _depth_guard = CallDepthGuard::enter();
        // Issue #389: publish a view of the active script frame so
        // `globals()` / `locals()` can surface module-level fastlocal
        // names mid-execution (otherwise the regs only spill to
        // `env.values` AFTER this fn returns).  `vars()` doesn't yet
        // consult `vm_frame_views` — calling it at module scope only
        // sees `env.values`; unifying it with `snapshot_current_locals`
        // is a separate cleanup.  Push before `run_bytecode`, pop
        // afterwards so the raw pointer never outlives the local `regs`.
        // Capture the raw pointer and length BEFORE constructing RegSlice so
        // both the VmFrameView and the dispatch loop share the same raw pointer
        // with no &mut [Value] alive.  This eliminates two related aliasing UB
        // classes: the suspended-frame case (issue #547, PR #646) and the
        // active-script-frame case (issue #648): when locals()/globals() reads
        // VmFrameView::regs_ptr while the dispatch loop is executing, both
        // accesses go through raw pointers with no noalias assertion in scope.
        let regs_ptr = unsafe { std::ptr::NonNull::new_unchecked(regs.as_mut_ptr()) };
        let regs_len = regs.len();
        // SAFETY: SmallVec's inline storage / Vec allocation is always
        // non-null.  The pointer is valid for the lifetime of `regs` on
        // this stack frame; it is popped before `regs` is dropped.
        // Retain the root so globals operations inside an imported
        // function cannot accidentally use the caller's script registers.
        self.vm_frame_views.push(VmFrameView::script_frame(
            regs_ptr,
            regs_len,
            Rc::clone(&local_index),
            Rc::clone(&self.env),
            Rc::clone(&code),
        ));
        // SAFETY: regs_ptr is valid for regs_len Values for the lifetime of
        // `regs` (a local RegsBuf that outlives this call).  No &mut [Value]
        // referencing `regs` is held while the dispatch loop runs; RegSlice
        // (raw pointer + len) carries no noalias attribute (issues #547, #648).
        let regs_slice = unsafe { RegSlice::from_raw(regs_ptr.as_ptr(), regs_len) };
        // Once globals/locals escapes, storage-level mutations (including
        // through another Interpreter or instance.__dict__) refresh this view.
        let namespace_mirror_guard =
            self.register_script_namespace_mirror(regs_ptr, regs_len, &local_index);
        let vm_result = self.run_bytecode(&code, regs_slice);
        if error_mode == ScriptErrorMode::PropagateImport && vm_result.is_err() {
            // Imports are nested execution. Preserve their module frame in the
            // same lazy snapshot that already contains any inner function
            // frames, then return the original typed PyError to the importing
            // opcode. `record_traceback_frame` prepends, yielding
            // module -> outer function -> inner function ordering.
            let lineno = match pyrust_core::get_current_vm_line() {
                0 => None,
                line => Some(line),
            };
            let source_line = if let (Some(line), false) = (lineno, src.is_empty()) {
                src.lines()
                    .nth((line as usize).saturating_sub(1))
                    .map(|line| std::sync::Arc::from(line.trim_end()))
            } else {
                None
            };
            let col_span = source_line
                .as_ref()
                .and_then(|_| pyrust_core::get_current_vm_col_span());
            pyrust_core::record_traceback_frame(pyrust_core::FrameInfo {
                filename: code.filename.clone(),
                lineno,
                first_lineno: if code.first_lineno != 0 {
                    code.first_lineno
                } else {
                    1
                },
                source_line,
                funcname: std::sync::Arc::from("<module>"),
                globals: Some(pyrust_core::FrameGlobals::for_environment(&self.env)),
                col_span,
                locals: None,
                frame: None,
            });
        }
        // Snapshot the traceback frame stack before the inner function frames
        // are cleared.  The `<module>` frame is prepended by us since it is
        // owned by this level; inner function frames were pushed/popped by
        // `call_user_function_expanded` and are no longer on the stack here
        // (they were popped before returning the error).  The call-site frames
        // were captured into the CAPTURED_ERROR_FRAMES thread-local by calls.rs.
        let maybe_report: Option<(String, Vec<pyrust_core::FrameInfo>)> = if error_mode
            == ScriptErrorMode::FormatUncaught
        {
            if let (Err(e), Some(filename)) = (&vm_result, &self.cold.script_filename) {
                // CPython does not emit a traceback for SystemExit (the process
                // exits cleanly).  Skip traceback formatting when the error is a
                // SystemExit so that `exec_program`'s SystemExit handler still
                // receives the original `PyError::Raised(SystemExit)` variant
                // (not a pre-formatted `PyError::Runtime` string).
                // Under `-i` the interactive loop follows, so the SystemExit
                // is reported with a traceback like any other error instead.
                let is_system_exit = e.class_name_is("SystemExit") && !self.cold.defer_system_exit;
                // Take the captured frames regardless; cleans the thread-local
                // for the next invocation.
                let inner_frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
                if is_system_exit {
                    // Suppress traceback; let exec_program handle SystemExit normally.
                    None
                } else {
                    // `filename` borrows `self.script_filename`; clone it to an
                    // owned `Arc` up front so the chained-traceback formatter (which
                    // takes `&mut self`) can run without conflicting with that
                    // immutable borrow.  Cheap refcount bump on the cold print path.
                    let owned_filename = filename.clone();
                    // Build the full frame list: <module> at the bottom (outermost),
                    // then the function frames in innermost-last order.
                    //
                    // The `<module>` frame's line number comes from the VM's
                    // current-line tracker (updated per instruction by the dispatch
                    // loop via `set_current_vm_line`).  When no line info is
                    // available (lineno_table all-zero), `get_current_vm_line()`
                    // returns 0, which we map to `None`.
                    let module_lineno = {
                        let n = pyrust_core::get_current_vm_line();
                        if n != 0 { Some(n) } else { None }
                    };
                    // If we have the source text, look up the line's text.
                    let module_source_line: Option<std::sync::Arc<str>> =
                        if let (Some(n), false) = (module_lineno, src.is_empty()) {
                            src.lines()
                                .nth((n as usize).saturating_sub(1))
                                .map(|l| std::sync::Arc::from(l.trim_end()))
                        } else {
                            None
                        };
                    // PEP 657 caret anchor (#2426): the VM published the raising
                    // instruction's column span on the error path.  Only meaningful
                    // when we have a source line to underline; cleared otherwise so a
                    // stale span never paints a caret onto an unrelated line.
                    let module_col_span = if module_source_line.is_some() {
                        pyrust_core::get_current_vm_col_span()
                    } else {
                        None
                    };
                    let mut frames = vec![pyrust_core::FrameInfo {
                        filename: owned_filename.clone(),
                        lineno: module_lineno,
                        first_lineno: 1,
                        source_line: module_source_line,
                        funcname: std::sync::Arc::from("<module>"),
                        // This frame is consumed only by the stderr formatter;
                        // Python-visible traceback nodes capture globals when
                        // the exception is caught.
                        globals: None,
                        col_span: module_col_span,
                        locals: None,
                        frame: None,
                    }];
                    // Issue #2404: a re-raised exception's `__traceback__` chain is
                    // the authoritative, Python-visible frame list — after #2367 the
                    // captured-frame snapshot was reset at the re-raise site and so
                    // diverges (it drops the re-raising/prepended frames).  When the
                    // raised value carries such a chain, derive the inner frames from
                    // it; otherwise fall back to the captured snapshot (raw `PyError`
                    // variants and never-caught exceptions keep the snapshot path).
                    let tb_inner = if let pyrust_core::PyErrorKind::Raised(exc_val) = e.kind() {
                        // `reraise_is_bare` survives to here only when the last
                        // re-raise was bare and no `except` consumed it (i.e. the
                        // exception is genuinely uncaught) — it then tells the
                        // formatter to drop the bare re-raise frame's own node.
                        self.uncaught_inner_frames_from_tb(
                            exc_val,
                            &owned_filename,
                            src,
                            &inner_frames,
                            self.reraise_is_bare,
                        )
                    } else {
                        None
                    };
                    match tb_inner {
                        Some(tb_frames) => {
                            // A *bare* re-raise (#2405) — including the PEP 654
                            // `except*` residual re-raise, which re-raises the
                            // leftover group like a bare `raise` (#2755) — adds no
                            // node for the re-raising frame itself.  When that
                            // re-raise sits at module scope the carried frame list
                            // already begins with the `<module>` frame, so the
                            // synthetic `<module>` frame built above (the current VM
                            // line) duplicates it.  Drop the synthetic frame in that
                            // case.  A bare re-raise inside a *function* keeps the
                            // synthetic `<module>` frame: there the carried list
                            // begins with the enclosing function, and `<module>` is a
                            // genuine outer caller.
                            if self.reraise_is_bare
                                && inner_frames.is_empty()
                                && tb_frames
                                    .first()
                                    .is_some_and(|f| f.funcname.as_ref() == "<module>")
                            {
                                frames.clear();
                            }
                            frames.extend(tb_frames);
                        }
                        None => {
                            // PEP 654 (#2993): an `except*`-synthesised
                            // ExceptionGroup (bare re-raise of a wrapped plain
                            // exception or combined group) carries no traceback
                            // node for the `except*` frame itself — at module
                            // scope (`inner_frames.is_empty()`) drop the
                            // synthetic `<module>` frame; across a function
                            // call drop the innermost (re-raising) frame while
                            // keeping outer caller frames.
                            let mut inner_frames = inner_frames;
                            if self.reraise_is_bare
                                && matches!(e.kind(), pyrust_core::PyErrorKind::Raised(v) if is_exception_group_value(v))
                            {
                                if inner_frames.is_empty() {
                                    frames.clear();
                                } else {
                                    inner_frames.pop();
                                }
                            }
                            // Issue #2428: the captured snapshot records each call
                            // frame's `(filename, lineno)` but leaves `source_line`
                            // as `None` — resolving the text at capture time would
                            // put a per-frame line scan on the unwind path.  CPython
                            // echoes the (dedented) source line under *every* frame,
                            // so fill it in here on the cold print path before the
                            // formatter runs.  Same-file frames resolve from the
                            // script `src` we already hold; other files fall back to
                            // a linecache-style disk read (skipped for `<…>` pseudo
                            // filenames such as `<stdin>` / `<unknown>`).
                            for mut fi in inner_frames {
                                if fi.source_line.is_none() {
                                    fi.source_line = resolve_frame_source_line(
                                        &fi.filename,
                                        fi.lineno,
                                        owned_filename.as_ref(),
                                        src,
                                    );
                                }
                                frames.push(fi);
                            }
                        }
                    }
                    let text = self.render_uncaught_text(e, &frames, &owned_filename, src, false);
                    Some((text, frames))
                }
            } else {
                None
            }
        } else {
            None
        };
        drop(namespace_mirror_guard);
        self.pop_vm_frame_view();
        // Write fastlocal registers back to the module env so that imported
        // modules and post-run inspection can find all names.
        // StoreGlobal from nested scopes already updated the register via
        // the script-frame view (#520), so the write-back naturally carries
        // the correct value.
        self.write_back_script_locals(&local_index, &mut regs);
        // If a traceback was formatted, hand it to the `sys.excepthook`
        // dispatch (CPython's `PyErr_PrintEx`).  With the default hook it comes
        // back as a pre-formatted Runtime error: the `run_file` thread boundary
        // extracts the raw message from `PyError::Runtime` (without the
        // "Runtime error: " prefix) so the formatted traceback reaches `main`'s
        // `eprintln!` unchanged.  A replaced hook reports the exception itself,
        // so the returned error only carries the already-reported marker.
        if let Some((text, frames)) = maybe_report {
            let uncaught_filename = self.cold.script_filename.clone();
            return Some(Err(match (&vm_result, uncaught_filename) {
                (Err(e), Some(filename)) => {
                    self.dispatch_uncaught_exception(e, frames, text, &filename, src)
                }
                _ => PyError::runtime(text),
            }));
        }
        Some(vm_result.map(|_| ()))
    }
}

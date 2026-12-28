//! The `ProfileBrowser(cmd.Cmd)` of `python -m pstats`: CPython defines it
//! inside the `if __name__ == '__main__':` block of `Lib/pstats.py`, so it
//! lives in the private `_pyrust_cli` module (linked to `cmd.Cmd` there) and
//! does not add a name to `pstats`.

use crate::builtin_modules::bz2::support::{call, method};
use crate::builtin_modules::cli_support::{print_file, sys_attr, text};
use crate::builtin_modules::threading::support::try_catch;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

/// The positional arguments of `def method(self, ...)`, exactly `n` of them.
pub(crate) fn positional(name: &str, args: &[ExpandedCallArg], n: usize) -> Result<Vec<Value>> {
    if args.len() != n || args.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            format!(
                "ProfileBrowser.{name}() takes {n} positional argument{} but {} {} given",
                if n == 1 { "" } else { "s" },
                args.len(),
                if args.len() == 1 { "was" } else { "were" }
            ),
        ));
    }
    Ok(args.iter().map(|a| a.value.clone()).collect())
}

fn say(interp: &mut Interpreter, this: &Value, values: &[Value]) -> Result<()> {
    let stream = interp.get_attr(this, "stream")?;
    print_file(interp, values, stream)?;
    Ok(())
}

fn says(interp: &mut Interpreter, this: &Value, message: &str) -> Result<()> {
    say(interp, this, &[text(message)])
}

fn stats_class(interp: &mut Interpreter) -> Result<Value> {
    let pstats = interp.load_module("pstats")?;
    interp.get_attr(&pstats, "Stats")
}

/// `if self.stats:`, printing the "not loaded" notice when it is falsy.
fn loaded_stats(interp: &mut Interpreter, this: &Value) -> Result<Option<Value>> {
    let stats = interp.get_attr(this, "stats")?;
    if interp.truthy_value(&stats)? {
        return Ok(Some(stats));
    }
    says(interp, this, "No statistics object is loaded.")?;
    Ok(None)
}

/// `ProfileBrowser.__init__(self, profile=None)`.
pub(crate) fn init(interp: &mut Interpreter, this: &Value, profile: Value) -> Result<Value> {
    let cmd = interp.load_module("cmd")?;
    let cmd_class = interp.get_attr(&cmd, "Cmd")?;
    let cmd_init = interp.get_attr(&cmd_class, "__init__")?;
    call(interp, cmd_init, std::slice::from_ref(this))?;
    interp.assign_attr(this.clone(), "prompt", text("% "))?;
    interp.assign_attr(this.clone(), "stats", Value::none())?;
    let stdout = sys_attr(interp, "stdout")?;
    interp.assign_attr(this.clone(), "stream", stdout)?;
    if !profile.is_none() {
        method(interp, this, "do_read", &[profile])?;
    }
    Ok(Value::none())
}

/// `generic(self, fn, line)`.
pub(crate) fn generic(
    interp: &mut Interpreter,
    this: &Value,
    func: &Value,
    line: &Value,
) -> Result<Value> {
    let terms = method(interp, line, "split", &[])?;
    let mut processed = Vec::new();
    for term in interp.collect_iterable(&terms)? {
        let as_int = try_catch(interp, |i| {
            call(
                i,
                Value::builtin_function("int"),
                std::slice::from_ref(&term),
            )
        })?;
        match as_int {
            Ok(n) => {
                processed.push(n);
                continue;
            }
            Err(caught) if caught.is("ValueError") => caught.handle(interp, |_, _| Ok(()))?,
            Err(caught) => return Err(caught.reraise()),
        }
        let as_float = try_catch(interp, |i| {
            call(
                i,
                Value::builtin_function("float"),
                std::slice::from_ref(&term),
            )
        })?;
        match as_float {
            Ok(frac) => {
                let zero = Value::int(0);
                let one = Value::int(1);
                let out_of_range = {
                    let gt = interp.eval_binary(frac.clone(), crate::ast::BinaryOp::Gt, one)?;
                    let lt = interp.eval_binary(frac.clone(), crate::ast::BinaryOp::Lt, zero)?;
                    interp.truthy_value(&gt)? || interp.truthy_value(&lt)?
                };
                if out_of_range {
                    says(interp, this, "Fraction argument must be in [0, 1]")?;
                } else {
                    processed.push(frac);
                }
                continue;
            }
            Err(caught) if caught.is("ValueError") => caught.handle(interp, |_, _| Ok(()))?,
            Err(caught) => return Err(caught.reraise()),
        }
        processed.push(term);
    }
    let stats = interp.get_attr(this, "stats")?;
    if interp.truthy_value(&stats)? {
        let name = interp.render_value_as_str(func)?;
        let callee = interp.get_attr(&stats, &name)?;
        call(interp, callee, &processed)?;
    } else {
        says(interp, this, "No statistics object is loaded.")?;
    }
    Ok(Value::int(0))
}

/// `help_<topic>(self)`: print `lines`, then the shared argument help when
/// `with_generic` is set.
pub(crate) fn help(
    interp: &mut Interpreter,
    name: &str,
    args: &[ExpandedCallArg],
    lines: &[&str],
    with_generic: bool,
) -> Result<Value> {
    let this = positional(name, args, 1)?.swap_remove(0);
    for line in lines {
        says(interp, &this, line)?;
    }
    if with_generic {
        generic_help(interp, &this)?;
    }
    Ok(Value::none())
}

/// `generic_help(self)`.
pub(crate) fn generic_help(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    for line in [
        "Arguments may be:",
        "* An integer maximum number of entries to print.",
        "* A decimal fractional number between 0 and 1, controlling",
        "  what fraction of selected entries to print.",
        "* A regular expression; only entries with function names",
        "  that match it are printed.",
    ] {
        says(interp, this, line)?;
    }
    Ok(Value::none())
}

/// `do_add(self, line)`.
pub(crate) fn do_add(interp: &mut Interpreter, this: &Value, line: &Value) -> Result<Value> {
    let stats = interp.get_attr(this, "stats")?;
    if !interp.truthy_value(&stats)? {
        says(interp, this, "No statistics object is loaded.")?;
        return Ok(Value::int(0));
    }
    let added = try_catch(interp, |i| {
        method(i, &stats, "add", std::slice::from_ref(line))
    })?;
    match added {
        Ok(_) => {}
        Err(caught) if caught.is("OSError") => caught.handle(interp, |i, e| {
            let line = i.render_value_as_str(line)?;
            let error = i.render_value_as_str(e)?;
            says(
                i,
                this,
                &format!("Failed to load statistics for {line}: {error}"),
            )
        })?,
        Err(caught) => return Err(caught.reraise()),
    }
    Ok(Value::int(0))
}

/// `do_EOF(self, line)`.
pub(crate) fn do_eof(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    says(interp, this, "")?;
    Ok(Value::int(1))
}

/// `do_read(self, line)`.
pub(crate) fn do_read(interp: &mut Interpreter, this: &Value, line: &Value) -> Result<Value> {
    if interp.truthy_value(line)? {
        let class = stats_class(interp)?;
        let loaded = try_catch(interp, |i| call(i, class, std::slice::from_ref(line)))?;
        match loaded {
            Ok(stats) => {
                interp.assign_attr(this.clone(), "stats", stats)?;
                let prompt = format!("{}% ", interp.render_value_as_str(line)?);
                interp.assign_attr(this.clone(), "prompt", Value::string(prompt))?;
            }
            Err(caught) if caught.is("OSError") => {
                caught.handle(interp, |i, e| {
                    let args = i.get_attr(e, "args")?;
                    let reason =
                        crate::builtin_modules::operator::getitem_value(i, args, Value::int(1))?;
                    say(i, this, &[reason])
                })?;
                return Ok(Value::none());
            }
            Err(caught) if caught.is("Exception") => {
                caught.handle(interp, |i, e| {
                    let class = i.get_attr(e, "__class__")?;
                    let name = i.get_attr(&class, "__name__")?;
                    let name = format!("{}:", i.render_value_as_str(&name)?);
                    say(i, this, &[Value::string(name), e.clone()])
                })?;
                return Ok(Value::none());
            }
            Err(caught) => return Err(caught.reraise()),
        }
        return Ok(Value::int(0));
    }
    let prompt = interp.get_attr(this, "prompt")?;
    let prompt = interp.render_value_as_str(&prompt)?;
    let mut chars = prompt.chars();
    if prompt.chars().count() > 2 {
        chars.next_back();
        chars.next_back();
        method(interp, this, "do_read", &[Value::string(chars.as_str())])?;
    } else {
        says(
            interp,
            this,
            "No statistics object is current -- cannot reload.",
        )?;
    }
    Ok(Value::int(0))
}

/// `do_reverse(self, line)` and `do_strip(self, line)`: call `stats.<name>()`.
pub(crate) fn stats_action(
    interp: &mut Interpreter,
    this: &Value,
    name: &str,
    result: Value,
) -> Result<Value> {
    if let Some(stats) = loaded_stats(interp, this)? {
        method(interp, &stats, name, &[])?;
    }
    Ok(result)
}

/// `do_sort(self, line)`.
pub(crate) fn do_sort(interp: &mut Interpreter, this: &Value, line: &Value) -> Result<Value> {
    let Some(stats) = loaded_stats(interp, this)? else {
        return Ok(Value::none());
    };
    let abbrevs = method(interp, &stats, "get_sort_arg_defs", &[])?;
    let keys = method(interp, line, "split", &[])?;
    let keys = interp.collect_iterable(&keys)?;
    let mut all_known = interp.truthy_value(line)?;
    for key in &keys {
        if all_known {
            let found = method(interp, &abbrevs, "__contains__", std::slice::from_ref(key))?;
            all_known = interp.truthy_value(&found)?;
        }
    }
    if all_known {
        method(interp, &stats, "sort_stats", &keys)?;
    } else {
        says(
            interp,
            this,
            "Valid sort keys (unique prefixes are accepted):",
        )?;
        let class = stats_class(interp)?;
        let table = interp.get_attr(&class, "sort_arg_dict_default")?;
        let items = method(interp, &table, "items", &[])?;
        for item in interp.collect_iterable(&items)? {
            let pair = interp.collect_iterable(&item)?;
            let doc = crate::builtin_modules::operator::getitem_value(
                interp,
                pair[1].clone(),
                Value::int(1),
            )?;
            let key = interp.render_value_as_str(&pair[0])?;
            let doc = interp.render_value_as_str(&doc)?;
            says(interp, this, &format!("{key} -- {doc}"))?;
        }
    }
    Ok(Value::int(0))
}

/// `complete_sort(self, text, *args)`.
pub(crate) fn complete_sort(interp: &mut Interpreter, prefix: &Value) -> Result<Value> {
    let class = stats_class(interp)?;
    let table = interp.get_attr(&class, "sort_arg_dict_default")?;
    let mut matches = Vec::new();
    for key in interp.collect_iterable(&table)? {
        let hit = method(interp, &key, "startswith", std::slice::from_ref(prefix))?;
        if interp.truthy_value(&hit)? {
            matches.push(key);
        }
    }
    Ok(Value::list(matches))
}

/// `postcmd(self, stop, line)`.
pub(crate) fn postcmd(interp: &mut Interpreter, stop: Value) -> Result<Value> {
    Ok(if interp.truthy_value(&stop)? {
        stop
    } else {
        Value::none()
    })
}

/// The `__main__` block after the class definition.
pub(crate) fn run(interp: &mut Interpreter, browser_class: Value) -> Result<Value> {
    let argv = sys_attr(interp, "argv")?;
    let argv = interp.collect_iterable(&argv)?;
    let profile = argv.get(1).cloned().unwrap_or_else(Value::none);
    let attempt = try_catch(interp, |i| {
        let browser = call(i, browser_class, &[profile])?;
        for extra in argv.iter().skip(2) {
            method(i, &browser, "do_add", std::slice::from_ref(extra))?;
        }
        let stream = i.get_attr(&browser, "stream")?;
        print_file(
            i,
            &[text("Welcome to the profile statistics browser.")],
            stream.clone(),
        )?;
        method(i, &browser, "cmdloop", &[])?;
        print_file(i, &[text("Goodbye.")], stream)?;
        Ok(Value::none())
    })?;
    match attempt {
        Ok(value) => Ok(value),
        Err(caught) if caught.is("KeyboardInterrupt") => {
            caught.handle(interp, |_, _| Ok(Value::none()))
        }
        Err(caught) => Err(caught.reraise()),
    }
}

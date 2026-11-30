//! Rust unit tests for the native `threading` port: the `acquire()` timeout
//! rules, the `def` argument binder, and end-to-end behaviour through an
//! interpreter (real OS threads included).

use super::args::{bind, sig, sig_kwonly, sig_posonly};
use super::lock::acquire_mode;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

fn pos(values: &[Value]) -> Vec<ExpandedCallArg> {
    values
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect()
}

fn message(err: crate::error::PyError) -> String {
    err.to_string()
}

#[test]
fn acquire_mode_follows_lock_acquire_parse_args() {
    const UNSET: i64 = -1_000_000_000;
    assert_eq!(acquire_mode(true, UNSET).unwrap(), (true, None));
    assert_eq!(acquire_mode(false, UNSET).unwrap(), (false, Some(0.0)));
    assert_eq!(acquire_mode(true, 0).unwrap(), (true, Some(0.0)));
    assert_eq!(acquire_mode(true, 250_000_000).unwrap(), (true, Some(0.25)));
    let err = message(acquire_mode(false, 1_000_000_000).unwrap_err());
    assert!(
        err.contains("can't specify a timeout for a non-blocking call"),
        "{err}"
    );
    let err = message(acquire_mode(true, -2_000_000_000).unwrap_err());
    assert!(err.contains("timeout value must be positive"), "{err}");
    let err = message(acquire_mode(true, i64::MAX).unwrap_err());
    assert!(err.contains("timeout value is too large"), "{err}");
}

#[test]
fn binder_uses_cpython_def_wording() {
    let join = sig("Thread.join", &["self", "timeout"], 1);
    let err = message(
        bind(&join, &pos(&[Value::none(), Value::int(1), Value::int(2)]))
            .err()
            .unwrap(),
    );
    assert!(
        err.contains("Thread.join() takes from 1 to 2 positional arguments but 3 were given"),
        "{err}"
    );
    let init = sig_kwonly("Thread.__init__", &["self", "group"], 1, &["daemon"]);
    let mut args = pos(&[Value::none()]);
    args.push(ExpandedCallArg {
        name: Some("bogus".to_string()),
        value: Value::int(1),
    });
    let err = message(bind(&init, &args).err().unwrap());
    assert!(
        err.contains("Thread.__init__() got an unexpected keyword argument 'bogus'"),
        "{err}"
    );
    let hook = sig_posonly("excepthook", &["args"], 0);
    let err = message(bind(&hook, &[]).err().unwrap());
    assert!(
        err.contains("excepthook() missing 1 required positional argument: 'args'"),
        "{err}"
    );
}

/// Run `src` and return `repr(<name>)`.
fn global_text(interp: &mut Interpreter, src: &str, name: &str) -> String {
    if let Err(err) = interp.exec_source(src, None, None) {
        panic!("threading unit test failed: {err:?}\n{src}");
    }
    let src = format!("_result_text = repr({name})\n");
    if let Err(err) = interp.exec_source(&src, None, None) {
        panic!("threading unit test failed: {err:?}\n{src}");
    }
    match interp.lookup_name("_result_text").unwrap() {
        Some(value) => value.as_str().unwrap_or_default().to_string(),
        None => panic!("_result_text is not defined"),
    }
}

#[test]
fn threads_rendezvous_and_join_without_deadlock() {
    let mut interp = Interpreter::default();
    let text = global_text(
        &mut interp,
        "import threading\n\
         lock = threading.Lock()\n\
         cond = threading.Condition()\n\
         box = []\n\
         def worker(i):\n\
         \x20   with lock:\n\
         \x20       box.append(i)\n\
         \x20   with cond:\n\
         \x20       cond.notify_all()\n\
         ts = [threading.Thread(target=worker, args=(i,)) for i in range(4)]\n\
         for t in ts: t.start()\n\
         for t in ts: t.join(10.0)\n\
         result = (sorted(box), [t.is_alive() for t in ts], threading.active_count())\n",
        "result",
    );
    assert_eq!(text, "([0, 1, 2, 3], [False, False, False, False], 1)");
}

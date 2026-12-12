//! Snapshot the program's environment once. Neither a child nor changes
//! made by the embedding application can change an unordered result.
use std::collections::BTreeMap;
use std::env;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{Bindings, Int, Value};

pub(super) fn nanos(time: SystemTime) -> Int {
    let elapsed = time.duration_since(UNIX_EPOCH);
    let before_epoch = elapsed.is_err();
    let magnitude = elapsed.unwrap_or_else(|error| error.duration()).as_nanos();
    let n = i64::try_from(magnitude).map(Int::from).unwrap_or_else(|_| {
        Int::from_digits(&magnitude.to_string(), 10).expect("a system timestamp fits an Int")
    });
    if before_epoch { n.neg() } else { n }
}

pub(super) fn bind_time(bindings: &mut Bindings) {
    bindings.function("time:nowNanos", || nanos(SystemTime::now()));
    bindings.function("time:sleepNanos", |amount: i64| {
        if let Ok(nanos) = u64::try_from(amount) {
            std::thread::sleep(Duration::from_nanos(nanos));
        }
    });
}

pub(super) fn bind(bindings: &mut Bindings, arguments: Vec<String>) {
    let variables = env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect::<BTreeMap<_, _>>();
    let variables = Arc::new(variables);
    let lookup = variables.clone();
    bindings.function("env:get", move |key: String| lookup.get(&key).cloned());
    bindings.function("env:all", move || (*variables).clone());
    bindings.function("env:args", move || arguments.clone());
    bindings.function("env:platform", || {
        Value::object([
            ("os", Value::String(env::consts::OS.into())),
            ("arch", Value::String(env::consts::ARCH.into())),
        ])
    });
}

//! Snapshot the program's environment once. Neither a child nor changes
//! made by the embedding application can change an unordered result.
use std::collections::BTreeMap;
use std::env;
use std::sync::Arc;

use crate::{Bindings, Value};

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

//! The program that the page "Read the results" in docs/learn shows, one region at a time.

use std::sync::Arc;

use gcsl2::{
    Bindings, Callable, Failure, FromGcsl, Handle, Load, MemoryHost, Options, Program, Sequential,
    Stop, Value, View, Want,
};

// region: finish
fn finish(program: &Program, want: Want) -> Result<Handle, Failure> {
    match program.request(want).run() {
        Stop::Finished(result) => result,
        Stop::Waiting(_) => unreachable!("nothing here is answered later"),
    }
}
// endregion

// region: field
fn field(program: &Program, object: &Handle, name: &str) -> Result<Option<Handle>, Failure> {
    let object = finish(program, Want::Look(object.clone()))?;
    let Some(View::Object(fields)) = object.view() else {
        return Ok(None);
    };
    let found = fields.into_iter().find(|(key, _)| key.is(name));
    Ok(found.map(|(_, value)| value))
}
// endregion

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::standard(),
        },
        "settings.gcsls",
        include_str!("settings.gcsls"),
    );
    let program = loaded.program.expect("the script is right");
    let root = program.root();
    let failed = |failure: Failure| failure.diagnostic.message.clone();

    // region: one-field
    let photos = field(&program, &root, "photos").map_err(failed)?.unwrap();
    let days = field(&program, &photos, "days").map_err(failed)?.unwrap();
    let days = finish(&program, Want::Look(days)).map_err(failed)?;
    assert!(matches!(days.view(), Some(View::Int(days)) if days.to_i64() == Some(30)));
    // endregion

    // region: convert
    let days = i64::from_gcsl(&days)?;
    assert_eq!(days, 30);
    // endregion

    // region: call
    let skip = field(&program, &root, "skip").map_err(failed)?.unwrap();
    let skip = finish(&program, Want::Look(skip)).map_err(failed)?;
    let skip = Callable::from_gcsl(&skip)?;

    let name = program.handle(Value::from(".thumbnails"))?;
    let answer = finish(
        &program,
        Want::Call {
            callable: skip,
            args: vec![name],
        },
    )
    .map_err(failed)?;
    assert!(bool::from_gcsl(&answer)?);
    // endregion

    // region: identity
    let before = photos.identity();
    let photos = finish(&program, Want::Complete(photos)).map_err(failed)?;
    assert_eq!(photos.identity(), before);
    assert!(before.is_portable());
    // endregion

    assert!(finish(&program, Want::Complete(root)).is_err());
    Ok(())
}

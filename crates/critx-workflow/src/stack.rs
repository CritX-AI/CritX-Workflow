use std::process::ExitCode;

/// Unoptimized parsing and dispatch can exceed the 1 MiB Windows main stack.
/// Keep both on the worker, including when a command starts a stdio server.
pub(super) fn on_workflow_stack(work: impl FnOnce() -> ExitCode + Send) -> ExitCode {
    let name = env!("CARGO_BIN_NAME");
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name(name.into())
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, work);
        match worker {
            Ok(worker) => match worker.join() {
                Ok(code) => code,
                Err(panic) => std::panic::resume_unwind(panic),
            },
            Err(error) => {
                critx_workflow::terminal::diagnostic(format_args!(
                    "{name}: cannot start command thread: {error}"
                ));
                ExitCode::from(2)
            }
        }
    })
}

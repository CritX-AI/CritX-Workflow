#[path = "../stack.rs"]
mod stack;

fn main() -> std::process::ExitCode {
    stack::on_workflow_stack(run)
}

#[inline(never)]
fn run() -> std::process::ExitCode {
    std::process::ExitCode::from(critx_workflow::mcp::run(std::env::args_os()))
}

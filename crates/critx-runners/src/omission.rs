//! The fixed categories the runner writes into a kept record's omissions. The detail behind
//! each (a reader's message, a rejected fragment, a local file name) goes to the stage's
//! `local-reason` file and to the command's own output, which are not kept.

/// The tool did not produce the output the definition names.
pub(crate) fn missing(role: &str) -> String {
    format!("output {role}: not produced")
}
/// The output's reduction did not recognise its content, so nothing of it was kept.
pub(crate) fn unreadable(role: &str) -> String {
    format!("output {role}: unreadable")
}
/// The report names a path of this machine that could not be made portable.
pub(crate) fn not_portable(role: &str) -> String {
    format!("output {role}: not portable")
}

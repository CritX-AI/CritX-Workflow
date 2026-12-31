// libFuzzer owns a readable buffer for the duration of each call. Linking its
// installed compiler runtime keeps the harness out of the shipped crate graph.
#[macro_export]
macro_rules! target {
    ($body:expr) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn LLVMFuzzerTestOneInput(data: *const u8, size: usize) -> i32 {
            // SAFETY: buffer and lifetime are guaranteed by the libFuzzer ABI.
            let bytes = unsafe { std::slice::from_raw_parts(data, size) };
            ($body)(bytes);
            0
        }
    };
}

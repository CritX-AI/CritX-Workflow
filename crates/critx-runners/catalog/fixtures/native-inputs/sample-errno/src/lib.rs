pub fn invalid_argument() -> i32 {
    rustix::io::Errno::INVAL.raw_os_error()
}

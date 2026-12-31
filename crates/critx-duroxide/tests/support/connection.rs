pub fn fixture_url() -> String {
    if let Ok(path) = std::env::var("CRITX_DUROXIDE_TEST_PG_URL_FILE") {
        return std::fs::read_to_string(path)
            .expect("isolated fixture connection file")
            .trim()
            .to_owned();
    }
    std::env::var("CRITX_DUROXIDE_TEST_PG_URL").expect("explicit isolated fixture URL")
}

pub fn require() -> Result<(), String> {
    if std::env::var("YCODING_TEST_ISOLATED_MACOS").as_deref() != Ok("1") {
        return Err("Native fixtures require an isolated Mac test session, even offscreen".into());
    }
    Ok(())
}

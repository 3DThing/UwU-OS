fn main() -> std::process::ExitCode {
    let result = if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--record-stream")
    {
        uwu_screenshot::video::receive_stream()
    } else {
        uwu_screenshot::launcher::open()
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("UwU Screenshot: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
fn attach_parent_console_if_needed() {
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF; // (DWORD)-1
    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> isize;
        fn AttachConsole(dwProcessId: u32) -> i32;
    }
    unsafe {
        let out_handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if out_handle == 0 || out_handle == -1 {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has_cli_flag = args.iter().skip(1).any(|a| {
        matches!(
            a.as_str(),
            "-h" | "--help" | "-V" | "--version" | "--smoke-test" | "--sim" | "--check"
        )
    });
    if has_cli_flag {
        #[cfg(windows)]
        attach_parent_console_if_needed();
        if let Some(code) = schoolrun_killer_lib::cli::handle_cli_args(&args) {
            std::process::exit(code);
        }
    }
    schoolrun_killer_lib::run();
}

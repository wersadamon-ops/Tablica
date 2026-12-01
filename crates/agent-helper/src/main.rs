#![cfg_attr(not(test), windows_subsystem = "windows")]

fn main() {
    std::process::exit(tablica_agent_helper::run_helper_main());
}

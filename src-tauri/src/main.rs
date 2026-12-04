// No console window behind Volt in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    volt_lib::run()
}

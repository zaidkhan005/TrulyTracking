fn main() {
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_DESKTOP_SHELL");
    // Only release shells and platform checks generate the Tauri context.
    // Headless CLI builds (default features) do not need the frontend bundle.
    if std::env::var_os("CARGO_FEATURE_DESKTOP_SHELL").is_some() {
        tauri_build::build();
    }
}

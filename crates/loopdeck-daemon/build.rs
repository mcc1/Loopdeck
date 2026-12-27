//! Adds the name, description and version Windows shows for the programs.

fn main() {
    println!("cargo:rerun-if-changed=Cargo.toml");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    for (name, description) in [
        ("Loopdeck", "Loopdeck (starts the main program without a window)"),
        ("loopdeck-core", "Loopdeck main program: Live S connection, screen, keys and tray icon"),
    ] {
        winresource::WindowsResource::new()
            .set("ProductName", "Loopdeck")
            .set("FileDescription", description)
            .set("OriginalFilename", &format!("{name}.exe"))
            .compile_for(name)
            .unwrap();
    }
}

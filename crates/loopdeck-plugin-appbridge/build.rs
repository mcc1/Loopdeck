//! Adds the name, description and version Windows shows for the program.

fn main() {
    println!("cargo:rerun-if-changed=Cargo.toml");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new().compile().unwrap();
    }
}

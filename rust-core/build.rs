fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/Mumble.proto");
    println!("cargo:rerun-if-changed=proto/MumbleUDP.proto");
    prost_build::compile_protos(
        &["proto/Mumble.proto", "proto/MumbleUDP.proto"],
        &["proto/"],
    )?;
    println!("cargo:rerun-if-changed=native/MumblePlugin.h");
    println!("cargo:rerun-if-changed=native/legacy_plugin.cpp");
    println!("cargo:rerun-if-changed=native/mumble_legacy_plugin.h");
    // Plugins are macOS-only (the legacy shim needs libproc, which iOS lacks).
    // `cfg!` here reflects the host, so read the target.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("ios") {
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .file("native/legacy_plugin.cpp")
            .compile("swimble_plugins");
    }
    Ok(())
}

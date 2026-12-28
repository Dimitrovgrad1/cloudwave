fn main() {
    // Cargo runs build.rs on the host even when building a Windows target on Linux.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/icons/cloudwave.ico");
        winresource::WindowsResource::new()
            .set_icon("assets/icons/cloudwave.ico")
            .set("ProductName", "CloudWave")
            .set("FileDescription", "CloudWave")
            .compile()
            .expect("CloudWave icon resource");
    }
}

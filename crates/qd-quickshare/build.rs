// Compiles the Quick Share .proto files with protox (pure Rust), so no `protoc`
// installation is needed.

const PROTOS: [&str; 4] = [
    "proto/securemessage.proto",
    "proto/securegcm.proto",
    "proto/offline_wire_formats.proto",
    "proto/wire_format.proto",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for proto in PROTOS {
        println!("cargo:rerun-if-changed={proto}");
    }
    let descriptors = protox::compile(PROTOS, ["proto"])?;
    prost_build::Config::new().compile_fds(descriptors)?;
    Ok(())
}

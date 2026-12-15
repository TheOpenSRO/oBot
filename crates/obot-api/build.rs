//! Compiles the `obot.v1` schema into Rust.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let schema = protox::compile(
        ["proto/obot/v1/bot.proto", "proto/obot/v1/plugin.proto"],
        ["proto"],
    )?;
    // The service is generated only with the `rpc` feature: without it the
    // generated code is messages alone and needs no gRPC library.
    let rpc = std::env::var_os("CARGO_FEATURE_RPC").is_some();
    tonic_build::configure()
        .build_client(rpc)
        .build_server(rpc)
        .compile_fds(schema)?;
    Ok(())
}

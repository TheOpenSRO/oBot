//! Compiles the `obot.v1` schema into Rust.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let schema = protox::compile(["proto/obot/v1/bot.proto"], ["proto"])?;
    tonic_build::configure().compile_fds(schema)?;
    Ok(())
}

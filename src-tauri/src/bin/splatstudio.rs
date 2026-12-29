// Both historical and current executable names are thin desktop clients.
#[tokio::main(flavor = "current_thread")]
async fn main() {
    #[cfg(feature = "e2e")]
    std::hint::black_box(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/bundled-inference-manifest.json"
    )));
    ooo_splat::desktop::run_cli().await
}

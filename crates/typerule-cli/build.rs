// The target the binary is built for (`aarch64-apple-darwin`, …): `typerule upgrade` downloads the
// binary of the same target.
fn main() {
    println!(
        "cargo:rustc-env=TYPERULE_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}

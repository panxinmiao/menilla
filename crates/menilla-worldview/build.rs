//! Stamps the commit this binary was built from.

fn main() {
    benilla_buildstamp::emit();
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}

//! Generates Kotlin bindings from the compiled library:
//! `cargo run --features cli --bin uniffi-bindgen -- generate --library ...`.

fn main() {
    uniffi::uniffi_bindgen_main();
}

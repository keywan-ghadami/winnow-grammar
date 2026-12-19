// The built-in table of the macro crate (`WinnowBackend` in its `lib.rs`),
// cut out of that file so the oracle and the macro cannot disagree on it.
fn main() {
    let lib = "../../../winnow-grammar-macros/src/lib.rs";
    println!("cargo:rerun-if-changed={lib}");
    let text = std::fs::read_to_string(lib).unwrap();
    let start = text.find("struct WinnowBackend;").unwrap();
    let end = text.find("#[proc_macro]").unwrap();
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("backend.rs");
    std::fs::write(out, &text[start..end]).unwrap();
}

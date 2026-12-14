fn main() {
    let src_dir = std::path::Path::new("src");

    let mut c_config = cc::Build::new();
    // MSVC's cl takes no GCC-style -W flag.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        c_config.flag("/wd4100");
    } else {
        c_config.flag("-Wno-unused-parameter");
    }
    c_config.std("c11").include(src_dir);

    for file in ["parser.c", "scanner.c"] {
        let path = src_dir.join(file);
        c_config.file(&path);
        println!("cargo:rerun-if-changed={}", path.display());
    }

    c_config.compile("tree-sitter-jig");
}

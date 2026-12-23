use std::{env, fs, path::PathBuf};
use xdgen::{App, Context, FluentString};

fn main() {
    #[cfg(feature = "ghostty-graphics")]
    {
        println!("cargo:rerun-if-env-changed=GHOSTTY_VT_PREFIX");
        let prefix = env::var_os("GHOSTTY_VT_PREFIX")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target/ghostty"));
        let lib = prefix.join("lib");
        if !prefix.join("include/ghostty/vt.h").is_file() || !lib.join("libghostty-vt.a").is_file()
        {
            panic!(
                "Set GHOSTTY_VT_PREFIX to a Ghostty zig-out directory with the static VT library (see README.md)"
            );
        }
        println!("cargo:rerun-if-changed=src/ghostty.c");
        println!(
            "cargo:rerun-if-changed={}",
            prefix.join("include").display()
        );
        println!(
            "cargo:rerun-if-changed={}",
            lib.join("libghostty-vt.a").display()
        );
        println!("cargo:rerun-if-changed=i18n");
        println!("cargo:rerun-if-changed=res");
        cc::Build::new()
            .include(prefix.join("include"))
            .define("GHOSTTY_STATIC", None)
            .file("src/ghostty.c")
            .compile("cosmic_ghostty");
        println!("cargo:rustc-link-search=native={}", lib.display());
        println!("cargo:rustc-link-lib=static=ghostty-vt");
        println!("cargo:rustc-link-lib=png");
    }
    let id = "com.system76.CosmicTerm";
    let ctx = Context::new("i18n", env::var("CARGO_PKG_NAME").unwrap()).unwrap();
    let app = App::new(FluentString("cosmic-terminal"))
        .comment(FluentString("comment"))
        .keywords(FluentString("keywords"));
    let output = PathBuf::from("target/xdgen");
    fs::create_dir_all(&output).unwrap();
    fs::write(
        output.join(format!("{}.desktop", id)),
        app.expand_desktop(format!("res/{}.desktop", id), &ctx)
            .unwrap(),
    )
    .unwrap();
    fs::write(
        output.join(format!("{}.metainfo.xml", id)),
        app.expand_metainfo(format!("res/{}.metainfo.xml", id), &ctx)
            .unwrap(),
    )
    .unwrap();
}

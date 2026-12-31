use std::process::Command;

fn main() {
    // -O3, NO -march=native/FMA by default: must match the C++ default build
    // (compile_jpws.sh uses -O3 with JPWS_NATIVE unset) so stb resize output is
    // byte-identical. Opting into JPWS_NATIVE=1 enables host SIMD identically.
    let mut build = cc::Build::new();
    build
        .file("src/cshim/warning_check.c")
        .file("src/cshim/stb_resize.c");
    if std::env::var("JPWS_OPT_SIZE").as_deref() == Ok("1") {
        build.opt_level_str("s");
    } else {
        build.opt_level(3);
    }
    build
        .flag_if_supported("-ffunction-sections")
        .flag_if_supported("-fdata-sections")
        .flag_if_supported("-fstack-protector-strong")
        .flag_if_supported("-fstack-clash-protection")
        .flag_if_supported("-fno-plt")
        .flag_if_supported("-ftrivial-auto-var-init=zero");

    println!("cargo:rustc-check-cfg=cfg(jpws_stbir_fma)");
    if std::env::var("JPWS_NATIVE").as_deref() == Ok("1") {
        build.flag_if_supported("-march=native");
        let compiler = build.get_compiler();
        if let Ok(out) = Command::new(compiler.path())
            .args(["-march=native", "-dM", "-E", "-x", "c", "/dev/null"])
            .output()
        {
            if out.status.success()
                && String::from_utf8_lossy(&out.stdout).contains("#define __FMA__")
            {
                build.define("STBIR_USE_FMA", None);
                println!("cargo:rustc-cfg=jpws_stbir_fma");
            }
        }
    }

    build.compile("jpws_cshim");
    println!("cargo:rustc-link-lib=jpeg");
    println!("cargo:rerun-if-env-changed=JPWS_NATIVE");
    println!("cargo:rerun-if-env-changed=JPWS_OPT_SIZE");
    println!("cargo:rerun-if-changed=src/cshim/warning_check.c");
    println!("cargo:rerun-if-changed=src/cshim/stb_resize.c");
    println!("cargo:rerun-if-changed=src/stb_image/include/stb_image_resize2.h");
}

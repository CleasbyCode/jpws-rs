fn main() {
    // -O3, NO -march=native/FMA: must match the C++ default build
    // (compile_jpws.sh uses -O3 with JPWS_NATIVE unset) so stb resize output is
    // byte-identical. (Previously -O2, which diverged from C++'s -O3 on covers
    // that actually reach the resize ladder.)
    cc::Build::new()
        .file("src/cshim/warning_check.c")
        .file("src/cshim/stb_resize.c")
        .opt_level(3)
        .compile("jpws_cshim");
    println!("cargo:rustc-link-lib=jpeg");
    println!("cargo:rerun-if-changed=src/cshim/warning_check.c");
    println!("cargo:rerun-if-changed=src/cshim/stb_resize.c");
    println!("cargo:rerun-if-changed=../src/stb_image/include/stb_image_resize2.h");
}

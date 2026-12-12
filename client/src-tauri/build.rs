fn main() {
    println!("cargo:rerun-if-changed=binaries");
    println!("cargo:rerun-if-changed=../dist/index.html");
    tauri_build::build()
}

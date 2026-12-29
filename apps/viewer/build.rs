use std::{env, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-changed=native");
    println!("cargo:rerun-if-env-changed=UWU_MESH_PREFIX");
    println!("cargo:rerun-if-env-changed=UWU_VIEWER_EXTERNAL_MODULE");
    if env::var_os("UWU_VIEWER_EXTERNAL_MODULE").is_some() {
        return;
    }
    let prefix = env::var_os("UWU_MESH_PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let system = PathBuf::from("/usr");
            if system.join("include/opencascade").is_dir() {
                system
            } else {
                PathBuf::from(env::var_os("HOME").unwrap()).join(".local/opt/uwu-mesh")
            }
        });
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("libuwu-viewer-mesh.so");
    let status = std::process::Command::new("make")
        .arg("-C")
        .arg("native")
        .env("PREFIX", prefix)
        .env("OUTPUT", &output)
        .status()
        .expect("make");
    assert!(status.success());
    println!("cargo:rustc-env=VIEWER_BUILD_MODULE={}", output.display());
}

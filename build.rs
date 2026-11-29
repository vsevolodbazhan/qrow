//! Embeds the icon and version resources of the Windows executable.
//!
//! Git commit and release metadata live in the `qrow-build-info` workspace
//! crate so commits and branch switches do not invalidate the main `qrow` crate.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=QROW_RELEASE_VERSION");

    // Build scripts run on the host. Select by the target, so that a cross
    // build from Linux and a native Windows build both embed the resources.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let release_version = std::env::var("QROW_RELEASE_VERSION")
            .ok()
            .filter(|version| !version.trim().is_empty())
            .or_else(|| std::env::var("CARGO_PKG_VERSION").ok())
            .unwrap_or_default();
        embed_windows_resources(release_version.trim());
    }
}

/// Embeds the icon as resource 1, which GPUI loads for the window class, and
/// a version resource for File Properties.
fn embed_windows_resources(version: &str) {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon = root.join("assets/app-icons/windows/qrow.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let [major, minor, patch] = windows_version(version);
    let icon = icon.to_string_lossy().replace('\\', "\\\\");
    let version = version.replace('"', "");
    let script = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Qrow\0"
      VALUE "FileDescription", "Qrow\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "InternalName", "qrow\0"
      VALUE "LegalCopyright", "MIT License\0"
      VALUE "OriginalFilename", "qrow.exe\0"
      VALUE "ProductName", "Qrow\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("qrow.rc");
    std::fs::write(&path, script).expect("write the Windows resource script");
    embed_resource::compile_for(&path, ["qrow"], embed_resource::NONE)
        .manifest_required()
        .expect("compile the Windows resources");
}

/// The numeric part of a version such as `0.4.0-nightly.20261110.12`, for the
/// fixed fields of a Windows version resource. Each field holds 16 bits.
fn windows_version(version: &str) -> [u16; 3] {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut fields = core
        .split('.')
        .map(|field| field.parse::<u16>().unwrap_or(0));
    [(); 3].map(|()| fields.next().unwrap_or(0))
}

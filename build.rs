// Embeds the app icon and version info into gridspace.exe (Explorer, taskbar,
// Start menu). Uses windres from the GNU toolchain via embed-resource.
fn main() {
    println!("cargo:rerun-if-changed=assets/gridspace.rc");
    println!("cargo:rerun-if-changed=assets/gridspace.ico");
    embed_resource::compile("assets/gridspace.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embedding the icon failed (is windres on PATH?)");
}

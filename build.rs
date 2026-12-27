use std::path::Path;

fn main() {
    // Embeds the app icon and version info into gridspace.exe (Explorer, taskbar,
    // Start menu). Uses windres from the GNU toolchain via embed-resource.
    println!("cargo:rerun-if-changed=assets/gridspace.rc");
    println!("cargo:rerun-if-changed=assets/gridspace.ico");
    embed_resource::compile("assets/gridspace.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embedding the icon failed (is windres on PATH?)");

    // The console host the panes use (VENDORED.md, vendor/conpty) is loaded from
    // the folder gridspace.exe is in: OUT_DIR is <that folder>/build/<package>/out.
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let exe_dir = Path::new(&out).ancestors().nth(3).expect("OUT_DIR is inside the target folder");
    for name in ["conpty.dll", "OpenConsole.exe"] {
        let from = Path::new("vendor/conpty").join(name);
        println!("cargo:rerun-if-changed={}", from.display());
        let to = exe_dir.join(name);
        // Copies it again when somebody deleted it.
        println!("cargo:rerun-if-changed={}", to.display());
        let new = std::fs::read(&from).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
        // A running build keeps its copy open, so only a different one is replaced.
        if std::fs::read(&to).ok() != Some(new) {
            std::fs::copy(&from, &to).unwrap_or_else(|e| panic!("{} -> {}: {e}", from.display(), to.display()));
        }
    }
}

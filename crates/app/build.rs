//! Compiles the resource script (manifest, icon, version) with the system's llvm-rc and links it
//! into the exe, and picks up the taskbar DLL, which the exe carries inside it.

use std::{env, fs, path::Path, process::Command};

use deskgrid_core::{
    colour::Rgb,
    icon::{self, IconColours},
};

fn main() {
    println!("cargo:rerun-if-changed=res");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    embed_dll(out);

    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let script = fs::read_to_string("res/deskgrid.rc")
        .unwrap()
        .replace("@NUMBERS@", &(version.replace('.', ",") + ",0"))
        .replace("@VERSION@", &version);
    fs::write(out.join("deskgrid.rc"), script).unwrap();
    fs::write(out.join("deskgrid.ico"), icon()).unwrap();
    fs::copy("res/deskgrid.manifest", out.join("deskgrid.manifest")).unwrap();
    let res = out.join("deskgrid.res");
    let status = Command::new("llvm-rc")
        .args(["/no-preprocess", "/fo"])
        .arg(&res)
        .arg("deskgrid.rc")
        .current_dir(out)
        .status()
        .expect("llvm-rc not found (part of the system's llvm package)");
    assert!(status.success(), "llvm-rc failed");
    println!("cargo:rustc-link-arg-bins={}", res.display());
    // DLLs come from System32 only, not from the folder of the exe: that may be the downloads, and
    // the installer runs with administrator rights.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
}

/// The tray icon's grid as an .ico file, in colours that suit light and dark.
fn icon() -> Vec<u8> {
    const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
    let colours = IconColours {
        cell: Rgb(0x8a, 0x8a, 0x8a),
        current: Rgb(0x00, 0x78, 0xd4),
    };
    let mut file = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    let mut pictures = Vec::new();
    for size in SIZES {
        // A bitmap with twice the height: the colours, then a mask that alpha makes irrelevant.
        let mut picture = Vec::new();
        let header = [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0];
        picture.extend(header.iter().flat_map(|n| n.to_le_bytes()));
        let pixels = icon::draw(size, colours);
        for row in pixels.chunks(size as usize).rev() {
            for pixel in row {
                picture.extend(pixel.map_or([0; 4], |Rgb(r, g, b)| [b, g, r, 0xff]));
            }
        }
        picture.resize(picture.len() + (size.div_ceil(32) * 4 * size) as usize, 0);

        let at = 6 + 16 * SIZES.len() + pictures.len();
        file.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]); // 256 is written as 0
        file.extend((picture.len() as u32).to_le_bytes());
        file.extend((at as u32).to_le_bytes());
        pictures.extend(picture);
    }
    file.extend(pictures);
    file
}

/// Cargo can't make the exe depend on the DLL, so `just build` builds that first. Without it (as in
/// `just check`) the exe works but has no minimap.
fn embed_dll(out: &Path) {
    // OUT_DIR is PROFILE/build/deskgrid-app-HASH/out.
    let dll = out.ancestors().nth(3).unwrap().join("deskgrid_tap.dll");
    println!("cargo:rerun-if-changed={}", dll.display());
    let bytes = fs::read(&dll).unwrap_or_else(|_| {
        println!("cargo:warning=no taskbar DLL at {}", dll.display());
        Vec::new()
    });
    fs::write(out.join("deskgrid_tap.dll"), bytes).unwrap();
}

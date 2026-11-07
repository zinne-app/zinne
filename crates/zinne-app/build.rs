//! Embeds the app icon in zinne.exe; nothing to do on other targets.

fn main() {
    println!("cargo:rerun-if-changed=zinne.rc");
    println!("cargo:rerun-if-changed=../../assets/icon/zinne.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("zinne.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to embed the Windows resources");
    }
}
